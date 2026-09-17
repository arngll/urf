// SPDX-License-Identifier: MIT
// Copyright (C) 2026 The ubpq-rs authors

const N: usize = 2048;
const F: usize = 60;
const THRESHOLD: usize = 2;
const NIL: usize = N;
const N_CHAR: usize = 256 - THRESHOLD + F;
const T: usize = N_CHAR * 2 - 1;
const R: usize = T - 1;
const MAX_FREQ: u16 = 0x8000;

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
}

pub fn compress(data: &[u8], framing: Framing) -> Vec<u8> {
    let mut out = Vec::with_capacity(data.len() / 2 + 16);
    out.extend_from_slice(&u32::try_from(data.len()).unwrap_or(u32::MAX).to_le_bytes());
    if !data.is_empty() {
        Encoder::new(data, &mut out).run();
    }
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
    Ok(Decoder::new(stream).run(size as usize))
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

const P_LEN: [u8; 64] = [
    0x03, 0x04, 0x04, 0x04, 0x05, 0x05, 0x05, 0x05, 0x05, 0x05, 0x05, 0x05, 0x06, 0x06, 0x06, 0x06,
    0x06, 0x06, 0x06, 0x06, 0x06, 0x06, 0x06, 0x06, 0x07, 0x07, 0x07, 0x07, 0x07, 0x07, 0x07, 0x07,
    0x07, 0x07, 0x07, 0x07, 0x07, 0x07, 0x07, 0x07, 0x07, 0x07, 0x07, 0x07, 0x07, 0x07, 0x07, 0x07,
    0x08, 0x08, 0x08, 0x08, 0x08, 0x08, 0x08, 0x08, 0x08, 0x08, 0x08, 0x08, 0x08, 0x08, 0x08, 0x08,
];

const P_CODE: [u8; 64] = [
    0x00, 0x20, 0x30, 0x40, 0x50, 0x58, 0x60, 0x68, 0x70, 0x78, 0x80, 0x88, 0x90, 0x94, 0x98, 0x9C,
    0xA0, 0xA4, 0xA8, 0xAC, 0xB0, 0xB4, 0xB8, 0xBC, 0xC0, 0xC2, 0xC4, 0xC6, 0xC8, 0xCA, 0xCC, 0xCE,
    0xD0, 0xD2, 0xD4, 0xD6, 0xD8, 0xDA, 0xDC, 0xDE, 0xE0, 0xE2, 0xE4, 0xE6, 0xE8, 0xEA, 0xEC, 0xEE,
    0xF0, 0xF1, 0xF2, 0xF3, 0xF4, 0xF5, 0xF6, 0xF7, 0xF8, 0xF9, 0xFA, 0xFB, 0xFC, 0xFD, 0xFE, 0xFF,
];

const D_CODE: [u8; 256] = {
    let mut table = [0u8; 256];
    let mut code = 0;
    while code < 64 {
        let bits = P_LEN[code] as usize;
        let first = P_CODE[code] as usize;
        let count = 1 << (8 - bits);
        let mut i = 0;
        while i < count {
            table[first + i] = code as u8;
            i += 1;
        }
        code += 1;
    }
    table
};

const D_LEN: [u8; 256] = {
    let mut table = [0u8; 256];
    let mut code = 0;
    while code < 64 {
        let bits = P_LEN[code];
        let first = P_CODE[code] as usize;
        let count = 1 << (8 - bits as usize);
        let mut i = 0;
        while i < count {
            table[first + i] = bits;
            i += 1;
        }
        code += 1;
    }
    table
};

struct Huffman {
    freq: [u16; T + 1],
    prnt: [usize; T + N_CHAR],
    son: [usize; T],
}

impl Huffman {
    fn new() -> Box<Self> {
        let mut h = Box::new(Self { freq: [0; T + 1], prnt: [0; T + N_CHAR], son: [0; T] });
        for i in 0..N_CHAR {
            h.freq[i] = 1;
            h.son[i] = i + T;
            h.prnt[i + T] = i;
        }
        let mut i = 0;
        let mut j = N_CHAR;
        while j <= R {
            h.freq[j] = h.freq[i].wrapping_add(h.freq[i + 1]);
            h.son[j] = i;
            h.prnt[i] = j;
            h.prnt[i + 1] = j;
            i += 2;
            j += 1;
        }
        h.freq[T] = 0xffff;
        h.prnt[R] = 0;
        h
    }

    fn reconst(&mut self) {
        let mut j = 0;
        for i in 0..T {
            if self.son[i] >= T {
                self.freq[j] = u32::from(self.freq[i]).div_ceil(2) as u16;
                self.son[j] = self.son[i];
                j += 1;
            }
        }
        let mut i = 0;
        let mut j = N_CHAR;
        while j < T {
            let f = self.freq[i].wrapping_add(self.freq[i + 1]);
            self.freq[j] = f;
            let mut k = j - 1;
            while f < self.freq[k] {
                k -= 1;
            }
            k += 1;
            self.freq.copy_within(k..j, k + 1);
            self.freq[k] = f;
            self.son.copy_within(k..j, k + 1);
            self.son[k] = i;
            i += 2;
            j += 1;
        }
        for i in 0..T {
            let k = self.son[i];
            if k >= T {
                self.prnt[k] = i;
            } else {
                self.prnt[k] = i;
                self.prnt[k + 1] = i;
            }
        }
    }

    fn update(&mut self, c: usize) {
        if self.freq[R] == MAX_FREQ {
            self.reconst();
        }
        let mut c = self.prnt[c + T];
        loop {
            self.freq[c] = self.freq[c].wrapping_add(1);
            let k = self.freq[c];
            let mut l = c + 1;
            if k > self.freq[l] {
                loop {
                    l += 1;
                    if k <= self.freq[l] {
                        break;
                    }
                }
                l -= 1;
                self.freq[c] = self.freq[l];
                self.freq[l] = k;

                let i = self.son[c];
                self.prnt[i] = l;
                if i < T {
                    self.prnt[i + 1] = l;
                }
                let j = self.son[l];
                self.son[l] = i;
                self.prnt[j] = c;
                if j < T {
                    self.prnt[j + 1] = c;
                }
                self.son[c] = j;
                c = l;
            }
            c = self.prnt[c];
            if c == 0 {
                break;
            }
        }
    }
}

struct Encoder<'a> {
    input: &'a [u8],
    next: usize,
    out: &'a mut Vec<u8>,
    huffman: Box<Huffman>,
    text_buf: [u8; N + F - 1],
    lson: [usize; N + 1],
    rson: [usize; N + 257],
    dad: [usize; N + 1],
    match_position: usize,
    match_length: usize,
    putbuf: u16,
    putlen: u32,
}

impl<'a> Encoder<'a> {
    fn new(input: &'a [u8], out: &'a mut Vec<u8>) -> Box<Self> {
        Box::new(Self {
            input,
            next: 0,
            out,
            huffman: Huffman::new(),
            text_buf: [0; N + F - 1],
            lson: [NIL; N + 1],
            rson: [NIL; N + 257],
            dad: [NIL; N + 1],
            match_position: 0,
            match_length: 0,
            putbuf: 0,
            putlen: 0,
        })
    }

    fn get(&mut self) -> Option<u8> {
        let byte = self.input.get(self.next).copied();
        self.next += 1;
        byte
    }

    fn insert_node(&mut self, r: usize) {
        let mut cmp: i32 = 1;
        let mut p = N + 1 + usize::from(self.text_buf[r]);
        self.rson[r] = NIL;
        self.lson[r] = NIL;
        self.match_length = 0;
        loop {
            if cmp >= 0 {
                if self.rson[p] != NIL {
                    p = self.rson[p];
                } else {
                    self.rson[p] = r;
                    self.dad[r] = p;
                    return;
                }
            } else if self.lson[p] != NIL {
                p = self.lson[p];
            } else {
                self.lson[p] = r;
                self.dad[r] = p;
                return;
            }
            let mut i = 1;
            while i < F {
                cmp = i32::from(self.text_buf[r + i]) - i32::from(self.text_buf[p + i]);
                if cmp != 0 {
                    break;
                }
                i += 1;
            }
            if i > THRESHOLD {
                let distance = (r.wrapping_sub(p) & (N - 1)).wrapping_sub(1);
                if i > self.match_length {
                    self.match_position = distance;
                    self.match_length = i;
                    if i >= F {
                        break;
                    }
                }
                if i == self.match_length && distance < self.match_position {
                    self.match_position = distance;
                }
            }
        }
        self.dad[r] = self.dad[p];
        self.lson[r] = self.lson[p];
        self.rson[r] = self.rson[p];
        let (lp, rp) = (self.lson[p], self.rson[p]);
        self.dad[lp] = r;
        self.dad[rp] = r;
        let dp = self.dad[p];
        if self.rson[dp] == p {
            self.rson[dp] = r;
        } else {
            self.lson[dp] = r;
        }
        self.dad[p] = NIL;
    }

    fn delete_node(&mut self, p: usize) {
        if self.dad[p] == NIL {
            return;
        }
        let q = if self.rson[p] == NIL {
            self.lson[p]
        } else if self.lson[p] == NIL {
            self.rson[p]
        } else {
            let mut q = self.lson[p];
            if self.rson[q] != NIL {
                while self.rson[q] != NIL {
                    q = self.rson[q];
                }
                let dq = self.dad[q];
                self.rson[dq] = self.lson[q];
                let lq = self.lson[q];
                self.dad[lq] = self.dad[q];
                self.lson[q] = self.lson[p];
                let lp = self.lson[p];
                self.dad[lp] = q;
            }
            self.rson[q] = self.rson[p];
            let rp = self.rson[p];
            self.dad[rp] = q;
            q
        };
        self.dad[q] = self.dad[p];
        let dp = self.dad[p];
        if self.rson[dp] == p {
            self.rson[dp] = q;
        } else {
            self.lson[dp] = q;
        }
        self.dad[p] = NIL;
    }

    fn putcode(&mut self, l: u32, c: u32) {
        self.putbuf |= (c >> self.putlen) as u16;
        self.putlen += l;
        if self.putlen >= 8 {
            self.out.push((self.putbuf >> 8) as u8);
            self.putlen -= 8;
            if self.putlen >= 8 {
                self.out.push(self.putbuf as u8);
                self.putlen -= 8;
                self.putbuf = c.wrapping_shl(l - self.putlen) as u16;
            } else {
                self.putbuf <<= 8;
            }
        }
    }

    fn encode_char(&mut self, c: usize) {
        let mut i: u16 = 0;
        let mut j: u32 = 0;
        let mut k = self.huffman.prnt[c + T];
        loop {
            i >>= 1;
            if k & 1 == 1 {
                i = i.wrapping_add(0x8000);
            }
            j += 1;
            k = self.huffman.prnt[k];
            if k == R {
                break;
            }
        }
        self.putcode(j, u32::from(i));
        self.huffman.update(c);
    }

    fn encode_position(&mut self, c: usize) {
        let i = c >> 6;
        self.putcode(u32::from(P_LEN[i]), u32::from(P_CODE[i]) << 8);
        self.putcode(6, ((c & 0x3f) as u32) << 10);
    }

    fn run(mut self: Box<Self>) {
        let mut s = 0;
        let mut r = N - F;
        for byte in &mut self.text_buf[..r] {
            *byte = 0x20;
        }
        let mut len = 0;
        while len < F {
            let Some(c) = self.get() else { break };
            self.text_buf[r + len] = c;
            len += 1;
        }
        for i in 1..=F {
            self.insert_node(r - i);
        }
        self.insert_node(r);
        loop {
            if self.match_length > len {
                self.match_length = len;
            }
            if self.match_length <= THRESHOLD {
                self.match_length = 1;
                let c = usize::from(self.text_buf[r]);
                self.encode_char(c);
            } else {
                self.encode_char(255 - THRESHOLD + self.match_length);
                let position = self.match_position;
                self.encode_position(position);
            }
            let last_match_length = self.match_length;
            let mut i = 0;
            while i < last_match_length {
                let Some(c) = self.get() else { break };
                self.delete_node(s);
                self.text_buf[s] = c;
                if s < F - 1 {
                    self.text_buf[s + N] = c;
                }
                s = (s + 1) & (N - 1);
                r = (r + 1) & (N - 1);
                self.insert_node(r);
                i += 1;
            }
            while i < last_match_length {
                i += 1;
                self.delete_node(s);
                s = (s + 1) & (N - 1);
                r = (r + 1) & (N - 1);
                len -= 1;
                if len != 0 {
                    self.insert_node(r);
                }
            }
            if len == 0 {
                break;
            }
        }
        if self.putlen != 0 {
            self.out.push((self.putbuf >> 8) as u8);
        }
    }
}

struct Decoder<'a> {
    input: &'a [u8],
    next: usize,
    huffman: Box<Huffman>,
    getbuf: u16,
    getlen: u32,
}

impl<'a> Decoder<'a> {
    fn new(input: &'a [u8]) -> Self {
        Self { input, next: 0, huffman: Huffman::new(), getbuf: 0, getlen: 0 }
    }

    fn fill(&mut self) {
        while self.getlen <= 8 {
            let byte = self.input.get(self.next).copied().unwrap_or(0);
            self.next += 1;
            self.getbuf |= u16::from(byte) << (8 - self.getlen);
            self.getlen += 8;
        }
    }

    fn get_bit(&mut self) -> usize {
        self.fill();
        let i = self.getbuf;
        self.getbuf <<= 1;
        self.getlen -= 1;
        usize::from(i >> 15)
    }

    fn get_byte(&mut self) -> usize {
        self.fill();
        let i = self.getbuf;
        self.getbuf <<= 8;
        self.getlen -= 8;
        usize::from(i >> 8)
    }

    fn decode_char(&mut self) -> usize {
        let mut c = self.huffman.son[R];
        while c < T {
            c += self.get_bit();
            c = self.huffman.son[c];
        }
        c -= T;
        self.huffman.update(c);
        c
    }

    fn decode_position(&mut self) -> usize {
        let mut i = self.get_byte();
        let c = usize::from(D_CODE[i]) << 6;
        let mut j = usize::from(D_LEN[i]) - 2;
        while j > 0 {
            i = (i << 1) + self.get_bit();
            j -= 1;
        }
        c | (i & 0x3f)
    }

    fn run(mut self, size: usize) -> Vec<u8> {
        let mut out = Vec::with_capacity(size);
        let mut text_buf = [0x20u8; N];
        let mut r = N - F;
        while out.len() < size {
            let c = self.decode_char();
            if c < 256 {
                out.push(c as u8);
                text_buf[r] = c as u8;
                r = (r + 1) & (N - 1);
            } else {
                let from = r.wrapping_sub(self.decode_position()).wrapping_sub(1) & (N - 1);
                for k in 0..(c - 255 + THRESHOLD) {
                    let byte = text_buf[(from + k) & (N - 1)];
                    out.push(byte);
                    text_buf[r] = byte;
                    r = (r + 1) & (N - 1);
                }
            }
        }
        out.truncate(size);
        out
    }
}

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
}
