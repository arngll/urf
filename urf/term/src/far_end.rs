// SPDX-License-Identifier: ISC

use std::fmt;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Input {
    Line,
    Character,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FarEnd {
    pub input: Input,
}

impl fmt::Display for FarEnd {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self.input {
            Input::Line => "input=line echo=far",
            Input::Character => "input=character echo=near",
        })
    }
}

#[cfg(test)]
mod tests;
