// SPDX-License-Identifier: ISC

use std::collections::VecDeque;

use flate2::{Compress, Decompress, FlushCompress, FlushDecompress, Status};
use libc::c_int;

use super::AXBUFLEN;

#[cfg(test)]
mod tests;

pub const ZERR_STREAM_END: c_int = 1024;
pub const ZERR_STREAM_ERROR: c_int = 1025;
pub const ZERR_DATA_ERROR: c_int = 1026;
#[expect(dead_code, reason = "only C programs use it")]
pub const ZERR_MEM_ERROR: c_int = 1027;
#[expect(dead_code, reason = "only C programs use it")]
pub const ZERR_BUF_ERROR: c_int = 1028;
pub const ZERR_UNKNOWN: c_int = 1029;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Failure {
    Ended,
    Inconsistent,
    Corrupt,
    Unknown,
}

pub(super) struct Compression {
    deflate: Compress,
    inflate: Decompress,
    pub(super) output: VecDeque<u8>,
    unflushed: bool,
    text: [u8; AXBUFLEN],
    text_start: usize,
    text_end: usize,
    failure: Option<Failure>,
}

impl Failure {
    pub(super) fn errno(self) -> c_int {
        match self {
            Self::Ended => ZERR_STREAM_END,
            Self::Inconsistent => ZERR_STREAM_ERROR,
            Self::Corrupt => ZERR_DATA_ERROR,
            Self::Unknown => ZERR_UNKNOWN,
        }
    }
}

impl Compression {
    pub(super) fn new() -> Self {
        Self {
            deflate: Compress::new(flate2::Compression::best(), true),
            inflate: Decompress::new(true),
            output: VecDeque::new(),
            unflushed: false,
            text: [0; AXBUFLEN],
            text_start: 0,
            text_end: 0,
            failure: None,
        }
    }

    pub(super) fn check(&self) -> Result<(), Failure> {
        self.failure.map_or(Ok(()), Err)
    }

    pub(super) fn write(&mut self, text: &[u8]) -> Result<(), Failure> {
        self.unflushed |= !text.is_empty();
        self.deflate(text, FlushCompress::None)
    }

    pub(super) fn flush(&mut self) -> Result<(), Failure> {
        self.check()?;
        if self.unflushed {
            self.deflate(&[], FlushCompress::Partial)?;
            self.unflushed = false;
        }
        Ok(())
    }

    pub(super) fn next(&mut self, octets: &mut &[u8]) -> Result<Option<u8>, Failure> {
        loop {
            if self.text_start < self.text_end {
                let octet = self.text[self.text_start];
                self.text_start += 1;
                return Ok(Some(octet));
            }
            self.check()?;
            let more_may_be_held = self.text_end == self.text.len();
            if octets.is_empty() && !more_may_be_held {
                return Ok(None);
            }
            self.inflate(octets);
        }
    }

    fn deflate(&mut self, mut text: &[u8], flush: FlushCompress) -> Result<(), Failure> {
        self.check()?;
        let mut buffer = [0; AXBUFLEN];
        loop {
            let taken_before = self.deflate.total_in();
            let made_before = self.deflate.total_out();
            let result = self.deflate.compress(text, &mut buffer, flush);
            let taken = (self.deflate.total_in() - taken_before) as usize;
            let made = (self.deflate.total_out() - made_before) as usize;
            self.output.extend(&buffer[..made]);
            text = &text[taken..];
            if result.is_err() {
                return self.fail(Failure::Inconsistent);
            }
            if text.is_empty() && made < buffer.len() {
                return Ok(());
            }
            if taken == 0 && made == 0 {
                return self.fail(Failure::Unknown);
            }
        }
    }

    fn inflate(&mut self, octets: &mut &[u8]) {
        let taken_before = self.inflate.total_in();
        let made_before = self.inflate.total_out();
        let result = self.inflate.decompress(octets, &mut self.text, FlushDecompress::None);
        let taken = (self.inflate.total_in() - taken_before) as usize;
        self.text_start = 0;
        self.text_end = (self.inflate.total_out() - made_before) as usize;
        let stuck = taken == 0 && self.text_end == 0 && !octets.is_empty();
        *octets = &octets[taken..];
        self.failure = match result {
            Ok(Status::StreamEnd) => Some(Failure::Ended),
            Ok(Status::Ok | Status::BufError) if stuck => Some(Failure::Unknown),
            Ok(Status::Ok | Status::BufError) => None,
            Err(_) => Some(Failure::Corrupt),
        };
    }

    fn fail(&mut self, failure: Failure) -> Result<(), Failure> {
        self.failure = Some(failure);
        Err(failure)
    }
}
