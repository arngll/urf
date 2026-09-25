// SPDX-License-Identifier: MIT

use retrocompressor::lzss_huff;

const N: usize = 2048;
const F: usize = 60;
const THRESHOLD: usize = 2;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Framing {
    B0,
    B1,
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum Error {
    #[error("the compressed body ends before its length")]
    Truncated,
    #[error("the compressed body's CRC is {got:#06x}, not {expected:#06x}")]
    Crc { expected: u16, got: u16 },
    #[error("the body would be {0} bytes, more than is allowed")]
    TooLarge(u32),
    #[error("expanded body has {actual} bytes, header declares {expected}")]
    ExpandedSize { expected: u32, actual: usize },
    #[error("the compressed body does not decompress: {0}")]
    Corrupt(String),
    #[error("the body does not compress: {0}")]
    Compress(String),
}

fn options(limit: usize) -> lzss_huff::Options {
    lzss_huff::Options {
        window_size: N,
        lookahead: F,
        threshold: THRESHOLD,
        precursor: b' ',
        max_file_size: limit as u64,
        ..lzss_huff::STD_OPTIONS
    }
}

pub fn compress(data: &[u8], framing: Framing) -> Result<Vec<u8>, Error> {
    let out = if data.is_empty() {
        u32::to_le_bytes(0).to_vec()
    } else {
        lzss_huff::compress_slice(data, &options(u32::MAX as usize))
            .map_err(|e| Error::Compress(e.to_string()))?
    };
    Ok(frame(out, framing))
}

pub(crate) fn decompress(data: &[u8], framing: Framing, limit: usize) -> Result<Vec<u8>, Error> {
    let body = match framing {
        Framing::B0 => data,
        Framing::B1 => {
            let [lo, hi, rest @ ..] = data else { return Err(Error::Truncated) };
            let expected = u16::from_le_bytes([*lo, *hi]);
            let got = crc16(rest);
            if got != expected {
                return Err(Error::Crc { expected, got });
            }
            rest
        }
    };
    let [a, b, c, d, ..] = body else { return Err(Error::Truncated) };
    let size = u32::from_le_bytes([*a, *b, *c, *d]);
    if usize::try_from(size).map_or(true, |size| size > limit) {
        return Err(Error::TooLarge(size));
    }
    if size == 0 {
        return Ok(Vec::new());
    }
    expand(body, size, limit)
}

fn expand(body: &[u8], size: u32, limit: usize) -> Result<Vec<u8>, Error> {
    let output = lzss_huff::expand_slice(body, &options(limit.max(body.len())))
        .map_err(|e| Error::Corrupt(e.to_string()))?;
    match output.len().cmp(&(size as usize)) {
        std::cmp::Ordering::Less => Err(Error::Truncated),
        std::cmp::Ordering::Equal => Ok(output),
        std::cmp::Ordering::Greater => {
            Err(Error::ExpandedSize { expected: size, actual: output.len() })
        }
    }
}

fn frame(out: Vec<u8>, framing: Framing) -> Vec<u8> {
    match framing {
        Framing::B0 => out,
        Framing::B1 => {
            let mut framed = crc16(&out).to_le_bytes().to_vec();
            framed.extend_from_slice(&out);
            framed
        }
    }
}

const XMODEM: crc::Crc<u16> = crc::Crc::<u16>::new(&crc::CRC_16_XMODEM);

pub(crate) fn crc16(data: &[u8]) -> u16 {
    XMODEM.checksum(data)
}

#[cfg(test)]
mod tests {
    mod properties;

    use super::*;

    #[test]
    fn the_checksum_is_crc_16_xmodem() {
        assert_eq!(crc16(b"123456789"), 0x31c3);
        assert_eq!(crc16(b""), 0);
    }

    #[test]
    fn a_short_message_compresses_as_linbpq_compresses_it() {
        let hello = b"Hello, world!\r\n";
        let b0 = [
            0x0f, 0x00, 0x00, 0x00, 0xea, 0x7c, 0x7f, 0x18, 0x7f, 0xbd, 0xc6, 0xb0, 0x0f, 0x0b,
            0xfd, 0x7b, 0xe1, 0xad, 0xcc, 0xe5, 0x80,
        ];
        assert_eq!(compress(hello, Framing::B0).unwrap(), b0);
        let mut b1 = vec![0x15, 0x76];
        b1.extend_from_slice(&b0);
        assert_eq!(compress(hello, Framing::B1).unwrap(), b1);
        assert_eq!(decompress(&b1, Framing::B1, 1024).unwrap(), hello);
        assert_eq!(decompress(&b0, Framing::B0, 1024).unwrap(), hello);
    }

    #[test]
    fn long_text_compresses_as_linbpq_compresses_it_through_the_tree_rebuilds() {
        let text = |lines: usize| {
            (0..lines)
                .map(|i| {
                    format!(
                        "{i}: The quick brown fox {} jumps over the lazy dog\r\n",
                        (i * 7919) % 1000
                    )
                })
                .collect::<String>()
                .into_bytes()
        };
        for (lines, length, crc) in [(40, 309, 0x5ca0), (5000, 25869, 0x7a7f)] {
            let input = text(lines);
            let compressed = compress(&input, Framing::B1).unwrap();
            assert_eq!(
                (compressed.len(), u16::from_le_bytes([compressed[0], compressed[1]])),
                (length, crc),
                "{lines} lines"
            );
            assert_eq!(
                decompress(&compressed, Framing::B1, input.len()).unwrap(),
                input,
                "{lines} lines"
            );
        }
    }

    #[test]
    fn a_body_that_is_not_what_its_crc_says_or_longer_than_allowed_is_refused() {
        let mut body = compress(b"Hello, world!\r\n", Framing::B1).unwrap();
        assert_eq!(decompress(&body, Framing::B1, 14), Err(Error::TooLarge(15)));
        body[7] ^= 1;
        assert_eq!(
            decompress(&body, Framing::B1, 1024),
            Err(Error::Crc { expected: 0x7615, got: crc16(&body[2..]) })
        );
        assert_eq!(decompress(&[0x0f, 0x00], Framing::B0, 1024), Err(Error::Truncated));
    }

    #[test]
    fn an_empty_body_compresses_and_comes_back_empty() {
        for framing in [Framing::B0, Framing::B1] {
            let compressed = compress(b"", framing).unwrap();
            assert_eq!(decompress(&compressed, framing, 1024).unwrap(), b"");
        }
    }

    #[test]
    fn a_stream_that_is_not_a_body_is_refused_rather_than_panicking() {
        let junk = [0x04, 0x00, 0x00, 0x00, 0xff, 0xff, 0xff];
        assert_eq!(decompress(&junk, Framing::B0, 1024), Err(Error::Truncated));
        assert_eq!(decompress(&[0x01], Framing::B0, 1024), Err(Error::Truncated));
        assert_eq!(decompress(&[], Framing::B1, 1024), Err(Error::Truncated));
    }

    proptest::proptest! {
        #![proptest_config(proptest::test_runner::Config::with_cases(1024))]
        #[test]
        fn what_is_compressed_comes_back_as_it_was(body in proptest::collection::vec(0u8..=255, 0..4096)) {
            for framing in [Framing::B0, Framing::B1] {
                let compressed = compress(&body, framing).unwrap();
                proptest::prop_assert_eq!(
                    decompress(&compressed, framing, body.len()).unwrap(),
                    body.clone()
                );
            }
        }
    }
}
