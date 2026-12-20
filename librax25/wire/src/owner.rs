// SPDX-License-Identifier: ISC

use crate::{Family, Kind};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Owner {
    Kernel,
    Ours { family: Family, kind: Option<Kind> },
}

pub fn owner(_domain: i32, _kind: i32, _protocol: i32) -> Owner {
    Owner::Kernel
}
