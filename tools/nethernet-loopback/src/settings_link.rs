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
//!   as a `ChannelFault`; nothing is queued and later reported as success. Every close attempt's
//!   actual outcome is kept (`last_close`) so a run can report `Closed` vs `CloseFailed` from
//!   what the channel really did.
//! * [`ExchangeClock`] - a monotonic millisecond clock derived from `Instant`.
//!
//! The event loop holds a [`LinkHandle`] over the same reassembly state, so frames received
//! between polls reach the driver's receive side. It also reports channel closes observed on
//! the client through [`LinkHandle::note_peer_close`]: the driver's own channel closing on the
//! peer side while the driver waits for its reply is the one early close that becomes
//! `ChannelFault::Closed`, and it reaches the driver at its next `recv` instead of surfacing as
//! a deadline. A close of any other channel, or one seen outside `State::AwaitingReply`, is
//! recorded as a close but not as a fault.

use std::cell::RefCell;
use std::collections::VecDeque;
use std::rc::Rc;
use std::time::Instant;

use anyhow::Result;
use rtc::data_channel::RTCDataChannelId;
use rtc::peer_connection::RTCPeerConnection;

use crate::bedrock::settings_driver::{Channel as DriverChannel, ChannelFault, Monotonic, State};
use crate::nethernet_fragment::{Channel as FragmentChannel, Reassembler};
use crate::{Frame, new_reassembler, send_frame_message};

/// State the driver's channel and the event loop both touch.
struct Shared {
    /// The handle of the one data channel the driver owns. A close of any other channel is
    /// not the driver's channel closing.
    channel: RTCDataChannelId,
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
    /// Create the receive side of a driver channel bound to the channel handle `channel`.
    pub(crate) fn new(channel: RTCDataChannelId) -> Result<Self> {
        Ok(Self {
            shared: Rc::new(RefCell::new(Shared {
                channel,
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

    /// Record a close the client observed for data channel `id` while the driver was in
    /// `state`, and say whether it became the recorded channel fault.
    ///
    /// Only the driver's own channel, closed while the driver was in [`State::AwaitingReply`],
    /// is a fault: the reply can no longer arrive, and reporting `ChannelFault::Closed` at the
    /// next `recv` is what the driver's contract has for a failed channel. Nothing is invented
    /// here - the close really was observed on the live channel. A close of another channel, a
    /// close before the request was sent or after the transaction ended, or a close arriving
    /// after a fault is already recorded is counted by the caller but not treated as this
    /// fault, and the first recorded fault is never overwritten.
    pub(crate) fn note_peer_close(&self, id: RTCDataChannelId, state: State) -> bool {
        let mut shared = self.shared.borrow_mut();
        if id != shared.channel || state != State::AwaitingReply || shared.fault.is_some() {
            return false;
        }
        shared.fault = Some(ChannelFault::Closed);
        shared.detail =
            Some("the peer closed the data channel while awaiting the reply".to_owned());
        true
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
    /// What the last close attempt actually reported, so a report can say `Closed` or
    /// `CloseFailed` from the channel's answer rather than from the driver's trace alone.
    last_close: Option<std::result::Result<(), ChannelFault>>,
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
            last_close: None,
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

    /// What the last close attempt reported, or `None` if the driver never asked to close.
    pub(crate) fn last_close(&self) -> Option<std::result::Result<(), ChannelFault>> {
        self.last_close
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
        let outcome = match pc.data_channel(self.id) {
            None => Err(self.fail(
                ChannelFault::Closed,
                "the data channel is no longer registered".to_owned(),
            )),
            Some(mut channel) => match channel.close() {
                Ok(()) => Ok(()),
                Err(error) => Err(self.fail(
                    ChannelFault::Unavailable,
                    format!("data channel close refused: {error}"),
                )),
            },
        };
        self.last_close = Some(outcome);
        outcome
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
    use crate::bedrock::settings_driver::{Config, Driver, Error as DriverError, Poll, TraceEvent};
    use crate::nethernet_fragment::fragments;

    /// The driver's channel with no socket behind it: the receive side is the real
    /// [`Shared`] state, and `close` reports whatever the test says an unregistered channel
    /// reports, exactly as the live channel does when the peer has already closed it.
    struct TestChannel {
        shared: Rc<RefCell<Shared>>,
        sent: Vec<Vec<u8>>,
        close_calls: usize,
        close_fault: Option<ChannelFault>,
    }

    impl TestChannel {
        fn over(handle: &LinkHandle) -> Self {
            Self {
                shared: Rc::clone(&handle.shared),
                sent: Vec::new(),
                close_calls: 0,
                close_fault: Some(ChannelFault::Closed),
            }
        }
    }

    impl DriverChannel for TestChannel {
        fn send(&mut self, message: &[u8]) -> std::result::Result<(), ChannelFault> {
            self.sent.push(message.to_vec());
            Ok(())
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
            match self.close_fault {
                Some(fault) => Err(fault),
                None => Ok(()),
            }
        }
    }

    /// A clock that never advances, so the only deadline in these tests stays far away.
    struct FixedClock;

    impl Monotonic for FixedClock {
        fn now_millis(&self) -> u64 {
            0
        }
    }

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
        let handle = LinkHandle::new(0).unwrap();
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
        let handle = LinkHandle::new(0).unwrap();
        // A non-descending sequence is refused by the project's reassembler; the channel
        // records the fault for the driver instead of failing on its own.
        handle.push_frame(&[2, 0xaa]);
        handle.push_frame(&[0, 0xbb]);
        assert!(handle.completed().is_empty());
        assert!(handle.fault_detail().is_some());

        // An empty data-channel message is refused before the reassembler sees it.
        let handle = LinkHandle::new(0).unwrap();
        handle.push_frame(&[]);
        assert!(handle.received().is_empty());
        assert_eq!(
            handle.fault_detail().as_deref(),
            Some("empty data-channel message")
        );
    }

    #[test]
    fn a_peer_close_while_awaiting_the_reply_reaches_the_next_poll() {
        const RELIABLE: RTCDataChannelId = 0;
        const UNRELIABLE: RTCDataChannelId = 7;

        let handle = LinkHandle::new(RELIABLE).unwrap();
        let mut channel = TestChannel::over(&handle);
        let clock = FixedClock;
        let mut driver = Driver::new(&mut channel, &clock, Config::fixture());

        // The first poll is the driver's single send: it enters AwaitingReply.
        assert_eq!(driver.poll(), Ok(Poll::Pending));
        assert_eq!(driver.state(), State::AwaitingReply);

        // A close of the wrong channel is not this channel closing.
        assert!(!handle.note_peer_close(UNRELIABLE, driver.state()));
        assert_eq!(driver.poll(), Ok(Poll::Pending));
        assert_eq!(handle.fault_detail(), None);

        // The driver's own channel closing on the peer side is a fault, and the next poll
        // sees it without waiting for the deadline.
        assert!(handle.note_peer_close(RELIABLE, driver.state()));
        assert_eq!(
            driver.poll(),
            Err(DriverError::Channel(ChannelFault::Closed))
        );
        assert_eq!(driver.state(), State::Failed);
        assert_eq!(
            driver.trace(),
            [
                TraceEvent::RequestSent {
                    packet_id: crate::settings::PACKET_ID_REQUEST_NETWORK_SETTINGS,
                    message_len: crate::fixture::request_network_settings().len(),
                },
                // The in-memory channel reports the close as failed, the way the live channel
                // does once the peer's close has removed the channel. Nothing claims success.
                TraceEvent::CloseFailed,
            ],
            "no reply and no retry may appear in the trace"
        );

        // Failed is terminal: no second send, no second close, no success claim.
        assert_eq!(
            driver.poll(),
            Err(DriverError::WrongState {
                state: State::Failed
            })
        );
        assert_eq!(
            driver.finish(),
            Err(DriverError::WrongState {
                state: State::Failed
            })
        );

        // What the channel really saw: one request, one cleanup close attempt.
        drop(driver);
        assert_eq!(
            channel.sent,
            vec![crate::fixture::request_network_settings()]
        );
        assert_eq!(channel.close_calls, 1, "exactly one cleanup close attempt");
    }

    #[test]
    fn a_peer_close_outside_awaiting_reply_is_not_a_fault() {
        const RELIABLE: RTCDataChannelId = 0;

        // Before the request is sent: no reply is owed yet, so nothing is recorded and the
        // transaction still runs normally.
        let handle = LinkHandle::new(RELIABLE).unwrap();
        assert!(!handle.note_peer_close(RELIABLE, State::Start));
        let mut channel = TestChannel::over(&handle);
        channel.close_fault = None;
        let clock = FixedClock;
        let mut driver = Driver::new(&mut channel, &clock, Config::fixture());
        assert_eq!(driver.poll(), Ok(Poll::Pending));

        // The normal reply arrives; the driver closes the channel itself.
        handle.push_frame(&crate::fixture::expected_reply_frame());
        assert_eq!(
            driver.poll(),
            Ok(Poll::Reply(crate::fixture::network_settings()))
        );
        assert_eq!(driver.state(), State::Closed);
        assert_eq!(
            driver.trace(),
            [
                TraceEvent::RequestSent {
                    packet_id: crate::settings::PACKET_ID_REQUEST_NETWORK_SETTINGS,
                    message_len: crate::fixture::request_network_settings().len(),
                },
                TraceEvent::ReplyReceived {
                    packet_id: crate::settings::PACKET_ID_NETWORK_SETTINGS,
                    message_len: crate::fixture::network_settings_packet().len(),
                },
                TraceEvent::Closed,
            ]
        );

        // The close observed afterwards is the driver's own close, and a later fault is not
        // allowed to rewrite the record of a completed exchange.
        assert!(!handle.note_peer_close(RELIABLE, driver.state()));
        assert!(!handle.note_peer_close(RELIABLE, State::Failed));
        assert_eq!(handle.fault_detail(), None);
        drop(driver);
        assert_eq!(channel.close_calls, 1, "the driver's own single close");

        // A close observed while a fault is already recorded leaves that first fault alone.
        let handle = LinkHandle::new(RELIABLE).unwrap();
        assert!(handle.note_peer_close(RELIABLE, State::AwaitingReply));
        assert!(!handle.note_peer_close(RELIABLE, State::AwaitingReply));
        assert_eq!(
            handle.fault_detail().as_deref(),
            Some("the peer closed the data channel while awaiting the reply")
        );
    }
}
