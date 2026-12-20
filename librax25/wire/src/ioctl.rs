// SPDX-License-Identifier: ISC

use crate::Family;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Shape {
    pub takes: usize,
    pub gives: usize,
}

pub fn shape(_family: Option<Family>, _request: u64) -> Option<Shape> {
    None
}
