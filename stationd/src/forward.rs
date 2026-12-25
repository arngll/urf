// SPDX-License-Identifier: ISC

pub(crate) mod calls;
#[cfg(test)]
pub(crate) mod in_process;
pub(crate) mod schedule;
mod timers;

#[cfg(test)]
mod tests;
