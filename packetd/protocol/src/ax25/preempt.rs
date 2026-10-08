// SPDX-License-Identifier: ISC

#[derive(Debug, Clone, Copy, PartialEq, Eq, strum::EnumString, strum::Display)]
#[strum(serialize_all = "kebab-case")]
pub enum Preempt {
    Mark,
    Drop,
}
