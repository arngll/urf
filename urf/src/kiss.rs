// SPDX-License-Identifier: ISC

/// A decoder for frames separated by one delimiter byte, each decoded by
/// `decode`.  An empty or malformed frame is skipped.  Bytes after the last
/// delimiter are kept until the rest of their frame arrives.
pub struct Delimited<E> {
    delimiter: u8,
    longest: usize,
    decode: fn(&[u8]) -> Result<Vec<u8>, E>,
}

impl<E> Delimited<E> {
    pub fn new(delimiter: u8, longest: usize, decode: fn(&[u8]) -> Result<Vec<u8>, E>) -> Self {
        Self { delimiter, longest, decode }
    }
}

impl<E> tokio_util::codec::Decoder for Delimited<E> {
    type Item = Vec<u8>;
    type Error = std::io::Error;

    fn decode(&mut self, src: &mut bytes::BytesMut) -> Result<Option<Vec<u8>>, std::io::Error> {
        use bytes::Buf;
        loop {
            let Some(start) = src.iter().position(|&b| b != self.delimiter) else {
                src.clear();
                return Ok(None);
            };
            src.advance(start);
            let end = src.iter().position(|&b| b == self.delimiter);
            if end.unwrap_or(src.len()) > self.longest {
                let why = format!("a frame is longer than {} octets", self.longest);
                return Err(std::io::Error::new(std::io::ErrorKind::InvalidData, why));
            }
            let Some(end) = end else { return Ok(None) };
            let raw = src.split_to(end);
            src.advance(1);
            if let Ok(frame) = (self.decode)(&raw)
                && !frame.is_empty()
            {
                return Ok(Some(frame));
            }
        }
    }
}

/// KISS's frame end byte, its escape byte, and the byte that follows the
/// escape for each of them.
pub const FEND: u8 = 0xC0;
const FESC: u8 = 0xDB;
const TFEND: u8 = 0xDC;
const TFESC: u8 = 0xDD;

/// `bytes` with FEND and FESC escaped as KISS escapes them.
pub fn escaped(bytes: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(bytes.len() + 2);
    for &b in bytes {
        match b {
            FEND => out.extend([FESC, TFEND]),
            FESC => out.extend([FESC, TFESC]),
            b => out.push(b),
        }
    }
    out
}

pub const fn longest_escaped(octets: usize) -> usize {
    2 * octets
}

/// Reverse [`escaped`].  An escape followed by any other byte yields that
/// byte, as in LinBPQ.
pub fn unescaped(bytes: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(bytes.len());
    let mut bytes = bytes.iter();
    while let Some(&b) = bytes.next() {
        out.push(match b {
            FESC => match bytes.next() {
                Some(&TFEND) => FEND,
                Some(&TFESC) => FESC,
                Some(&other) => other,
                None => break,
            },
            b => b,
        });
    }
    out
}

/// `body` KISS-escaped and enclosed in FENDs, ready to send on a stream.
pub fn fended(body: &[u8]) -> Vec<u8> {
    let mut out = vec![FEND];
    out.extend(escaped(body));
    out.push(FEND);
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    #[test]
    fn fend_and_fesc_are_escaped_on_a_stream_and_read_back_as_themselves() {
        assert_eq!(escaped(&[0xC0, 0x41, 0xDB]), vec![0xDB, 0xDC, 0x41, 0xDB, 0xDD]);
        assert_eq!(unescaped(&[0xDB, 0xDC, 0x41, 0xDB, 0xDD]), vec![0xC0, 0x41, 0xDB]);
        assert_eq!(fended(b"a\xc0b"), b"\xc0a\xdb\xdcb\xc0".to_vec());
    }

    #[test]
    fn a_bad_escape_stands_for_the_byte_after_it_and_a_last_one_for_nothing() {
        assert_eq!(unescaped(&[0x01, FESC, 0x42]), vec![0x01, 0x42]);
        assert_eq!(unescaped(&[0x01, FESC]), vec![0x01]);
    }

    proptest! {
        #![proptest_config(ProptestConfig::with_cases(1024))]

        #[test]
        fn a_payload_reads_back_from_between_its_fends(
            payload in prop::collection::vec(any::<u8>(), 0..4096),
        ) {
            let framed = fended(&payload);
            let inner = &framed[1..framed.len() - 1];
            prop_assert_eq!(framed.first(), Some(&FEND));
            prop_assert_eq!(framed.last(), Some(&FEND));
            prop_assert!(!inner.contains(&FEND));
            prop_assert_eq!(unescaped(inner), payload);
        }

        #[test]
        fn any_bytes_unescape(input in prop::collection::vec(any::<u8>(), 0..4096)) {
            prop_assert!(unescaped(&input).len() <= input.len());
        }
    }

    #[test]
    fn a_delimited_frame_is_given_up_whole_and_a_bad_one_is_passed_over() {
        use tokio_util::codec::Decoder;
        let upper = |raw: &[u8]| -> Result<Vec<u8>, ()> {
            if raw.contains(&b'!') { Err(()) } else { Ok(raw.to_ascii_uppercase()) }
        };
        let mut frames = Delimited::new(b'|', 4, upper);
        let mut held = bytes::BytesMut::from(&b"||ab|bad!|cd|e"[..]);
        assert_eq!(frames.decode(&mut held).unwrap(), Some(b"AB".to_vec()));
        assert_eq!(
            frames.decode(&mut held).unwrap(),
            Some(b"CD".to_vec()),
            "the bad frame is passed over"
        );
        assert_eq!(frames.decode(&mut held).unwrap(), None, "the rest waits for its delimiter");
        assert_eq!(&held[..], b"e");
        held.extend_from_slice(b"f|");
        assert_eq!(frames.decode(&mut held).unwrap(), Some(b"EF".to_vec()));
        assert_eq!(frames.decode(&mut held).unwrap(), None);
        assert!(held.is_empty());
    }

    #[test]
    fn a_frame_longer_than_the_longest_is_an_error_whether_or_not_it_has_ended() {
        use tokio_util::codec::Decoder;
        let decoded = |held: &[u8]| {
            let as_it_is = |raw: &[u8]| -> Result<Vec<u8>, ()> { Ok(raw.to_vec()) };
            let mut held = bytes::BytesMut::from(held);
            Delimited::new(b'|', 8, as_it_is).decode(&mut held).map_err(|e| e.to_string())
        };
        assert_eq!(decoded(b"|12345678|"), Ok(Some(b"12345678".to_vec())));
        assert_eq!(decoded(b"|12345678"), Ok(None));
        assert_eq!(decoded(b"|123456789"), Err("a frame is longer than 8 octets".to_owned()));
        assert_eq!(decoded(b"|123456789|"), Err("a frame is longer than 8 octets".to_owned()));
    }

    #[test]
    fn a_frame_of_nothing_but_fend_and_fesc_is_the_longest_when_escaped() {
        assert_eq!(escaped(&[FEND, FESC, FEND]).len(), 6);
        assert_eq!(longest_escaped(3), 6);
    }

    mod properties {
        use super::*;
        use proptest::collection::vec;
        use tokio_util::codec::Decoder;

        fn kiss(raw: &[u8]) -> Result<Vec<u8>, ()> {
            match raw.split_first() {
                Some((0, rest)) => Ok(rest.to_vec()),
                _ => Err(()),
            }
        }

        proptest! {
            #![proptest_config(ProptestConfig::with_cases(1024))]

            #[test]
            fn delimited_frames_come_back_whatever_the_chunks(
                frames in vec(vec(any::<u8>().prop_filter("not FEND", |b| *b != 0xC0), 0..40), 0..8),
                cuts in vec(any::<prop::sample::Index>(), 0..8),
            ) {
                let mut wire = vec![0xC0];
                for frame in &frames {
                    wire.push(0);
                    wire.extend_from_slice(frame);
                    wire.push(0xC0);
                }
                let mut at: Vec<usize> = cuts.iter().map(|c| c.index(wire.len() + 1)).collect();
                at.push(0);
                at.push(wire.len());
                at.sort_unstable();
                let mut codec = Delimited::new(0xC0, 40, kiss);
                let mut buffer = bytes::BytesMut::new();
                let mut decoded = Vec::new();
                for pair in at.windows(2) {
                    buffer.extend_from_slice(&wire[pair[0]..pair[1]]);
                    while let Some(frame) = codec.decode(&mut buffer).unwrap() {
                        decoded.push(frame);
                    }
                }
                let expected: Vec<Vec<u8>> = frames.into_iter().filter(|f| !f.is_empty()).collect();
                prop_assert_eq!(decoded, expected);
            }

            #[test]
            fn any_bytes_are_frames_or_are_passed_over(
                chunks in vec(vec(any::<u8>(), 0..64), 0..8),
                delimiter in any::<u8>(),
            ) {
                let mut codec = Delimited::new(delimiter, 512, kiss);
                let mut buffer = bytes::BytesMut::new();
                for chunk in chunks {
                    buffer.extend_from_slice(&chunk);
                    while let Some(frame) = codec.decode(&mut buffer).unwrap() {
                        prop_assert!(!frame.is_empty());
                        prop_assert!(!frame.contains(&delimiter));
                    }
                }
            }
        }
    }
}
