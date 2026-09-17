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
    #[error("the compressed body does not decompress: {0}")]
    Corrupt(String),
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

pub fn compress(data: &[u8], framing: Framing) -> Vec<u8> {
    let out = if data.is_empty() {
        u32::to_le_bytes(0).to_vec()
    } else {
        lzss_huff::compress_slice(data, &options(u32::MAX as usize))
            .unwrap_or_else(|_| u32::to_le_bytes(0).to_vec())
    };
    frame(out, framing)
}

pub fn decompress(data: &[u8], framing: Framing, limit: usize) -> Result<Vec<u8>, Error> {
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
    let [a, b, c, d, stream @ ..] = body else { return Err(Error::Truncated) };
    let size = u32::from_le_bytes([*a, *b, *c, *d]);
    if usize::try_from(size).map_or(true, |size| size > limit) {
        return Err(Error::TooLarge(size));
    }
    if size == 0 || stream.is_empty() {
        return Ok(Vec::new());
    }
    lzss_huff::expand_slice(body, &options(limit.max(body.len())))
        .map_err(|e| Error::Corrupt(e.to_string()))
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

pub fn crc16(data: &[u8]) -> u16 {
    data.iter()
        .fold(0u16, |crc, &byte| (crc << 8) ^ CRC_TABLE[usize::from(((crc >> 8) as u8) ^ byte)])
}

const CRC_TABLE: [u16; 256] = {
    let mut table = [0u16; 256];
    let mut i = 0;
    while i < 256 {
        let mut crc = (i as u16) << 8;
        let mut bit = 0;
        while bit < 8 {
            crc = if crc & 0x8000 != 0 { (crc << 1) ^ 0x1021 } else { crc << 1 };
            bit += 1;
        }
        table[i] = crc;
        i += 1;
    }
    table
};

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_short_message_compresses_as_linbpq_compresses_it() {
        let hello = b"Hello, world!\r\n";
        let b0 = [
            0x0f, 0x00, 0x00, 0x00, 0xea, 0x7c, 0x7f, 0x18, 0x7f, 0xbd, 0xc6, 0xb0, 0x0f, 0x0b,
            0xfd, 0x7b, 0xe1, 0xad, 0xcc, 0xe5, 0x80,
        ];
        assert_eq!(compress(hello, Framing::B0), b0);
        let mut b1 = vec![0x15, 0x76];
        b1.extend_from_slice(&b0);
        assert_eq!(compress(hello, Framing::B1), b1);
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
            let compressed = compress(&input, Framing::B1);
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
        let mut body = compress(b"Hello, world!\r\n", Framing::B1);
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
            let compressed = compress(b"", framing);
            assert_eq!(decompress(&compressed, framing, 1024).unwrap(), b"");
        }
    }

    #[test]
    fn a_stream_that_is_not_a_body_is_refused_rather_than_panicking() {
        let junk = [0x04, 0x00, 0x00, 0x00, 0xff, 0xff, 0xff];
        assert!(matches!(
            decompress(&junk, Framing::B0, 1024),
            Ok(_) | Err(Error::Corrupt(_) | Error::TooLarge(_))
        ));
        assert_eq!(decompress(&[0x01], Framing::B0, 1024), Err(Error::Truncated));
        assert_eq!(decompress(&[], Framing::B1, 1024), Err(Error::Truncated));
    }

    proptest::proptest! {
        #[test]
        fn what_is_compressed_comes_back_as_it_was(body in proptest::collection::vec(0u8..=255, 0..4096)) {
            for framing in [Framing::B0, Framing::B1] {
                let compressed = compress(&body, framing);
                proptest::prop_assert_eq!(
                    decompress(&compressed, framing, 1 << 20).unwrap(),
                    body.clone()
                );
            }
        }
    }
}
