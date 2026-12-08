//! NetherNet data-channel fragment codec.
//!
//! Wire rules: `Mojang/bedrock-protocol-docs` `v1.26.66` *NetherNet HTTP
//! Signaling -- Partner Onboarding Guide*, sections 6 and 6.1. Guide evidence:
//! one header byte per message; `0` = complete/final; `N > 0` = `N` fragments
//! follow, descending to `0`; only reliable fragments; unreliable sends `0` only
//! and drops oversized messages.
//!
//! Not evidence: no stock peer exchanged these bytes. Chunking, empty payloads,
//! recovery and >256 fragments are unspecified; choices below. A bad reliable
//! sequence poisons until `reset`; a bad unreliable datagram is refused alone.
//! Standalone test: `rustc --edition 2024 --test src/bedrock/nethernet_fragment.rs`

/// Header `255` starts a message of 256 fragments; 257 cannot be encoded.
pub const MAX_FRAGMENTS: usize = 256;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Channel {
    Reliable,
    Unreliable,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Error {
    EmptyFrame,         // no header byte
    InvalidMessageSize, // no room for the header
    TooLarge,           // exceeds the SCTP message size
    TooManyFragments,   // more than 256 fragments
    BoundExceeded,      // exceeds the caller's message cap
    FragmentOnUnreliable { header: u8 },
    OutOfOrder { expected: u8, found: u8 },
    Poisoned, // reliable receiver needs reset
}

/// A message that fits one SCTP message is header `0` plus payload. A larger
/// reliable message is split into `max_size - 1` byte chunks, descending to `0`;
/// an oversized unreliable message yields [`Error::TooLarge`] (the guide's drop).
pub fn fragments<'a>(
    payload: &'a [u8],
    channel: Channel,
    max_size: usize,
) -> Result<impl Iterator<Item = (u8, &'a [u8])> + 'a, Error> {
    if max_size < 2 {
        return Err(Error::InvalidMessageSize);
    }
    let chunk = max_size - 1;
    let count = if payload.len() <= chunk {
        1
    } else if channel == Channel::Unreliable {
        return Err(Error::TooLarge);
    } else {
        payload.len().div_ceil(chunk)
    };
    if count > MAX_FRAGMENTS {
        return Err(Error::TooManyFragments);
    }
    Ok((0..count).map(move |index| {
        let start = index.saturating_mul(chunk);
        let end = start.saturating_add(chunk).min(payload.len());
        ((count - 1 - index) as u8, &payload[start..end])
    }))
}

/// Reassembles frames from one data channel. The caller supplies both the
/// negotiated SCTP message size and its own total-message bound. A malformed
/// reliable sequence poisons the receiver until [`Reassembler::reset`]; an
/// unreliable datagram is rejected individually because it has no sequence state.
pub struct Reassembler {
    channel: Channel,
    chunk: usize,
    max_message_len: usize,
    buf: Vec<u8>,
    remaining: usize,
    poisoned: bool,
}

impl Reassembler {
    pub fn new(channel: Channel, max_size: usize, max_len: usize) -> Result<Self, Error> {
        if max_size < 2 {
            return Err(Error::InvalidMessageSize);
        }
        Ok(Self {
            channel,
            chunk: max_size - 1,
            max_message_len: max_len,
            buf: Vec::new(),
            remaining: 0,
            poisoned: false,
        })
    }

    pub fn reset(&mut self) {
        self.buf.clear();
        self.remaining = 0;
        self.poisoned = false;
    }

    /// Returns `Some(message)` only when a complete message is delivered.
    pub fn push(&mut self, frame: &[u8]) -> Result<Option<&[u8]>, Error> {
        if self.poisoned {
            return Err(Error::Poisoned);
        }
        match self.push_inner(frame) {
            Ok(true) => Ok(Some(&self.buf)),
            Ok(false) => Ok(None),
            Err(error) => {
                self.reset();
                self.poisoned = self.channel == Channel::Reliable;
                Err(error)
            }
        }
    }

    fn push_inner(&mut self, frame: &[u8]) -> Result<bool, Error> {
        let (&header, payload) = frame.split_first().ok_or(Error::EmptyFrame)?;
        if payload.len() > self.chunk {
            return Err(Error::TooLarge);
        }
        if self.channel == Channel::Unreliable {
            if header != 0 {
                return Err(Error::FragmentOnUnreliable { header });
            }
            self.buf.clear();
            if self.buf.len().saturating_add(payload.len()) > self.max_message_len {
                return Err(Error::BoundExceeded);
            }
            self.buf.extend_from_slice(payload);
            return Ok(true);
        }

        if self.remaining > 0 {
            let expected = (self.remaining - 1) as u8;
            if header != expected {
                return Err(Error::OutOfOrder {
                    expected,
                    found: header,
                });
            }
        } else {
            self.buf.clear();
        }
        if self.buf.len().saturating_add(payload.len()) > self.max_message_len {
            return Err(Error::BoundExceeded);
        }
        self.buf.extend_from_slice(payload);
        self.remaining = header as usize;
        Ok(header == 0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unfragmented_exact_bytes() {
        let frames: Vec<_> = fragments(b"abc", Channel::Reliable, 64).unwrap().collect();
        assert_eq!(frames, [(0, &b"abc"[..])]);
        let mut r = Reassembler::new(Channel::Reliable, 64, 64).unwrap();
        assert_eq!(r.push(&[0, b'a', b'b', b'c']).unwrap(), Some(&b"abc"[..]));
    }

    #[test]
    fn fragmented_exact_bytes_and_reassembly() {
        let frames: Vec<_> = fragments(b"abcde", Channel::Reliable, 3).unwrap().collect();
        assert_eq!(frames, [(2, &b"ab"[..]), (1, &b"cd"[..]), (0, &b"e"[..])]);
        let mut r = Reassembler::new(Channel::Reliable, 3, 5).unwrap();
        assert_eq!(r.push(&[2, b'a', b'b']).unwrap(), None);
        assert_eq!(r.push(&[1, b'c', b'd']).unwrap(), None);
        assert_eq!(r.push(&[0, b'e']).unwrap(), Some(&b"abcde"[..]));
    }

    #[test]
    fn unreliable_never_fragments() {
        let frames = fragments(b"ab", Channel::Unreliable, 3)
            .unwrap()
            .collect::<Vec<_>>();
        assert_eq!(frames, [(0, &b"ab"[..])]);
        assert_eq!(
            fragments(b"abc", Channel::Unreliable, 3).err(),
            Some(Error::TooLarge)
        );
        let mut r = Reassembler::new(Channel::Unreliable, 3, 8).unwrap();
        let err = r.push(&[1, b'a']).err();
        assert_eq!(err, Some(Error::FragmentOnUnreliable { header: 1 }));
        assert_eq!(r.push(&[0, b'a']).unwrap(), Some(&b"a"[..]));
    }

    #[test]
    fn unreliable_respects_message_bound() {
        // The 5-byte payload fits the 10-byte SCTP frame but exceeds the 4-byte cap.
        let mut r = Reassembler::new(Channel::Unreliable, 10, 4).unwrap();
        let too_big = r.push(&[0, 1, 2, 3, 4, 5]).err();
        assert_eq!(too_big, Some(Error::BoundExceeded));
        assert_eq!(r.push(&[0, 1, 2, 3, 4]).unwrap(), Some(&[1, 2, 3, 4][..]));
    }

    #[test]
    fn maximum_fragment_count() {
        let payload = vec![7u8; MAX_FRAGMENTS];
        let frames: Vec<_> = fragments(&payload, Channel::Reliable, 2).unwrap().collect();
        assert_eq!(frames.len(), MAX_FRAGMENTS);
        assert_eq!(frames.first(), Some(&(255, &payload[..1])));
        assert_eq!(frames.last(), Some(&(0, &payload[255..])));
        let mut r = Reassembler::new(Channel::Reliable, 2, MAX_FRAGMENTS).unwrap();
        let mut done = None;
        for (header, chunk) in frames {
            let mut frame = vec![header];
            frame.extend_from_slice(chunk);
            done = r.push(&frame).unwrap().map(<[u8]>::to_vec);
        }
        assert_eq!(done.as_deref(), Some(&payload[..]));
        let long = vec![0u8; MAX_FRAGMENTS + 1];
        let too_many = Some(Error::TooManyFragments);
        assert_eq!(fragments(&long, Channel::Reliable, 2).err(), too_many);
    }

    #[test]
    fn malformed_sequences_are_refused() {
        let mut r = Reassembler::new(Channel::Reliable, 3, 5).unwrap();
        assert_eq!(r.push(&[2, b'a', b'b']).unwrap(), None);
        let out_of_order = r.push(&[0, b'c']).err();
        assert_eq!(
            out_of_order,
            Some(Error::OutOfOrder {
                expected: 1,
                found: 0
            })
        );
        assert_eq!(r.push(&[0, b'x']).err(), Some(Error::Poisoned));
        r.reset();
        assert_eq!(r.push(&[]).err(), Some(Error::EmptyFrame));
        assert_eq!(r.push(&[0, b'x']).err(), Some(Error::Poisoned));
    }

    #[test]
    fn sizes_and_bounds_are_enforced() {
        let bad = Some(Error::InvalidMessageSize);
        assert_eq!(fragments(b"", Channel::Reliable, 1).err(), bad);
        assert_eq!(Reassembler::new(Channel::Reliable, 1, 1).err(), bad);
        let mut r = Reassembler::new(Channel::Reliable, 10, 5).unwrap();
        assert_eq!(r.push(&[1, b'a', b'b', b'c', b'd']).unwrap(), None);
        assert_eq!(r.push(&[0, b'e', b'f']).err(), Some(Error::BoundExceeded));
        r.reset();
        let too_large = Some(Error::TooLarge);
        assert_eq!(r.push(&[0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10]).err(), too_large);
    }
}
