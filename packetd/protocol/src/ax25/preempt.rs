// SPDX-License-Identifier: ISC

use urf::codec::ax25::Path;
use urf::codec::station::WireId;
use urf::types::station;

use super::n_n;

#[derive(Debug, Clone, Copy, PartialEq, Eq, strum::EnumString, strum::Display)]
#[strum(serialize_all = "kebab-case")]
pub enum Preempt {
    Mark,
    Drop,
}

pub fn preempt(path: &mut Path, ours: &[station::Id], mycall: station::Id, how: Preempt) -> bool {
    let digipeaters = path.digipeaters_mut();
    let Some(next) = digipeaters.iter().position(|d| !d.c_or_h) else {
        return false;
    };
    let Some(at) = digipeaters[next..]
        .iter()
        .position(|d| ours.contains(&d.id) && !n_n::is_alias_shaped(d.id))
        .map(|offset| next + offset)
    else {
        return false;
    };
    digipeaters[at] = WireId { id: mycall, c_or_h: true, ..digipeaters[at] };
    match how {
        Preempt::Mark => digipeaters[next..at].iter_mut().for_each(|d| d.c_or_h = true),
        Preempt::Drop => {
            digipeaters.drain(..at);
        }
    }
    true
}

#[cfg(test)]
mod tests;
