//! The integrated fixture-only settings driver, wired onto one live data channel.
//!
//! The transaction itself is `src/bedrock/settings_driver.rs`, included by path: this crate
//! has exactly one settings state machine and this module adds none. What it supplies is the
//! two things that driver injects:
//!
//! * [`LiveChannel`] - the driver's `Channel` over one real `rtc` data channel. `send`
//!   fragments with the project's fragment codec through the same `send_frame_message`
//!   helper the scripted fragment exercise uses, `recv` yields one fully reassembled message,
//!   and `close` closes the real channel. A refused send, receive or close reaches the driver
//!   as a `ChannelFault`; nothing is queued and later reported as success.
//! * [`ExchangeClock`] - a monotonic millisecond clock derived from `Instant`.
//!
//! The event loop holds a [`LinkHandle`] over the same reassembly state, so frames received
//! between polls reach the driver's receive side.

use std::cell::RefCell;
use std::collections::VecDeque;
use std::rc::Rc;
use std::time::Instant;

use anyhow::Result;
use rtc::data_channel::RTCDataChannelId;
use rtc::peer_connection::RTCPeerConnection;

use crate::bedrock::settings_driver::{Channel as DriverChannel, ChannelFault, Monotonic};
use crate::nethernet_fragment::{Channel as FragmentChannel, Reassembler};
use crate::{Frame, new_reassembler, send_frame_message};

/// State the driver's channel and the event loop both touch.
struct Shared {
    reassembler: Reassembler,
    /// Complete messages waiting for the driver's next `recv`.
    pending: VecDeque<Vec<u8>>,
    /// Every complete message reassembled so far, for the run's exact-byte evidence.
    completed: Vec<Vec<u8>>,
    /// Every data-channel message received, fragment header included.
    received: Vec<Frame>,
    /// Set when a frame is refused, so the driver's next poll fails instead of the harness
    /// failing behind the driver's back.
    fault: Option<ChannelFault>,
    detail: Option<String>,
}

/// The event loop's half of a [`LiveChannel`].
pub(crate) struct LinkHandle {
    shared: Rc<RefCell<Shared>>,
}

impl LinkHandle {
    /// Create the receive side of a driver channel.
    pub(crate) fn new() -> Result<Self> {
        Ok(Self {
            shared: Rc::new(RefCell::new(Shared {
                reassembler: new_reassembler(FragmentChannel::Reliable, "settings driver channel")?,
                pending: VecDeque::new(),
                completed: Vec::new(),
                received: Vec::new(),
                fault: None,
                detail: None,
            })),
        })
    }

    /// Hand one received data-channel message (fragment header included) to the driver's
    /// receive side. A refused frame is recorded as a channel fault, so the driver's next
    /// poll fails and takes its own close path.
    pub(crate) fn push_frame(&self, data: &[u8]) {
        let mut shared = self.shared.borrow_mut();
        let Some(frame) = Frame::from_message(data) else {
            shared.fault = Some(ChannelFault::Unavailable);
            shared.detail = Some("empty data-channel message".to_owned());
            return;
        };
        shared.received.push(frame);
        // Copy the complete message out first: the slice borrows the reassembler.
        let complete = match shared.reassembler.push(data) {
            Ok(complete) => complete.map(<[u8]>::to_vec),
            Err(error) => {
                shared.fault = Some(ChannelFault::Unavailable);
                shared.detail = Some(format!("fragment reassembly refused a frame: {error:?}"));
                return;
            }
        };
        if let Some(message) = complete {
            shared.completed.push(message.clone());
            shared.pending.push_back(message);
        }
    }

    /// The data-channel messages the driver's channel received, in order.
    pub(crate) fn received(&self) -> Vec<Frame> {
        self.shared.borrow().received.clone()
    }

    /// The complete messages reassembled for the driver, in order.
    pub(crate) fn completed(&self) -> Vec<Vec<u8>> {
        self.shared.borrow().completed.clone()
    }

    /// Why the driver's channel last failed, if it did.
    pub(crate) fn fault_detail(&self) -> Option<String> {
        self.shared.borrow().detail.clone()
    }
}

/// The driver's transport: one live `rtc` data channel plus the reassembly side the event
/// loop feeds through a [`LinkHandle`].
pub(crate) struct LiveChannel {
    pc: Rc<RefCell<RTCPeerConnection>>,
    id: RTCDataChannelId,
    shared: Rc<RefCell<Shared>>,
    sent: Vec<Frame>,
    close_calls: usize,
}

impl LiveChannel {
    /// Wrap an open data channel for the driver.
    pub(crate) fn new(
        pc: Rc<RefCell<RTCPeerConnection>>,
        id: RTCDataChannelId,
        handle: &LinkHandle,
    ) -> Self {
        Self {
            pc,
            id,
            shared: Rc::clone(&handle.shared),
            sent: Vec::new(),
            close_calls: 0,
        }
    }

    /// The fragment-framed messages the driver asked this channel to send, in order.
    pub(crate) fn sent(&self) -> Vec<Frame> {
        self.sent.clone()
    }

    /// How many times the driver asked for the one close its contract allows.
    pub(crate) fn close_calls(&self) -> usize {
        self.close_calls
    }

    /// Record a transport failure for the driver and the report, and report it to the driver.
    fn fail(&self, fault: ChannelFault, detail: String) -> ChannelFault {
        let mut shared = self.shared.borrow_mut();
        if shared.fault.is_none() {
            shared.fault = Some(fault);
            shared.detail = Some(detail);
        }
        fault
    }
}

impl DriverChannel for LiveChannel {
    fn send(&mut self, message: &[u8]) -> std::result::Result<(), ChannelFault> {
        // Same fragmenter and same send path as the scripted exercise: one framing
        // implementation, not a second copy for the driver.
        let frames = send_frame_message(
            &self.pc,
            self.id,
            message,
            FragmentChannel::Reliable,
            "settings driver send",
        );
        match frames {
            Ok(frames) => {
                self.sent.extend(frames);
                Ok(())
            }
            Err(error) => Err(self.fail(ChannelFault::Unavailable, format!("{error:#}"))),
        }
    }

    fn recv(&mut self) -> std::result::Result<Option<Vec<u8>>, ChannelFault> {
        let mut shared = self.shared.borrow_mut();
        if let Some(fault) = shared.fault {
            return Err(fault);
        }
        Ok(shared.pending.pop_front())
    }

    fn close(&mut self) -> std::result::Result<(), ChannelFault> {
        self.close_calls += 1;
        let mut pc = self.pc.borrow_mut();
        let Some(mut channel) = pc.data_channel(self.id) else {
            return Err(self.fail(
                ChannelFault::Closed,
                "the data channel is no longer registered".to_owned(),
            ));
        };
        match channel.close() {
            Ok(()) => Ok(()),
            Err(error) => Err(self.fail(
                ChannelFault::Unavailable,
                format!("data channel close refused: {error}"),
            )),
        }
    }
}

/// The injected monotonic clock: milliseconds since the exchange started.
pub(crate) struct ExchangeClock {
    start: Instant,
}

impl ExchangeClock {
    pub(crate) fn new(start: Instant) -> Self {
        Self { start }
    }

    /// The wall-clock time left until `deadline` on this clock, in milliseconds.
    pub(crate) fn remaining_millis(&self, deadline: Instant) -> u64 {
        u64::try_from(deadline.saturating_duration_since(self.start).as_millis())
            .unwrap_or(u64::MAX)
            .saturating_sub(self.now_millis())
    }
}

impl Monotonic for ExchangeClock {
    fn now_millis(&self) -> u64 {
        u64::try_from(self.start.elapsed().as_millis()).unwrap_or(u64::MAX)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::nethernet_fragment::fragments;

    /// Frame a message the way the data channel does: one header byte, then the chunk.
    fn framed(body: &[u8]) -> Vec<Vec<u8>> {
        fragments(body, FragmentChannel::Reliable, crate::FRAME_MAX_BYTES)
            .expect("fixture message should fragment")
            .map(|(header, chunk)| {
                let mut out = vec![header];
                out.extend_from_slice(chunk);
                out
            })
            .collect()
    }

    #[test]
    fn received_frames_reassemble_into_one_message() {
        let handle = LinkHandle::new().unwrap();
        let message = crate::fixture::oversized_probe(3_000);
        let frames = framed(&message);
        assert_eq!(frames.len(), 3);
        for frame in &frames {
            handle.push_frame(frame);
        }
        assert_eq!(handle.completed(), vec![message]);
        let received = handle.received();
        assert_eq!(received.len(), 3);
        assert_eq!(
            received
                .iter()
                .map(|frame| frame.header)
                .collect::<Vec<_>>(),
            vec![2, 1, 0]
        );
        assert_eq!(handle.fault_detail(), None);
    }

    #[test]
    fn a_refused_frame_becomes_a_channel_fault() {
        let handle = LinkHandle::new().unwrap();
        // A non-descending sequence is refused by the project's reassembler; the channel
        // records the fault for the driver instead of failing on its own.
        handle.push_frame(&[2, 0xaa]);
        handle.push_frame(&[0, 0xbb]);
        assert!(handle.completed().is_empty());
        assert!(handle.fault_detail().is_some());

        // An empty data-channel message is refused before the reassembler sees it.
        let handle = LinkHandle::new().unwrap();
        handle.push_frame(&[]);
        assert!(handle.received().is_empty());
        assert_eq!(
            handle.fault_detail().as_deref(),
            Some("empty data-channel message")
        );
    }
}
