// SPDX-License-Identifier: ISC

use libc::c_int;

pub(crate) mod ax25;
pub(crate) mod netrom;
pub(crate) mod rose;
#[cfg(not(test))]
mod shell;
#[cfg(test)]
mod tests;

pub(crate) trait Entry: Copy {
    const HEADING_LINES: usize = 1;
    const ORDER: Order = Order::AsWritten;

    fn read(fields: &mut Fields<'_>) -> Option<Self>;
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Order {
    AsWritten,
    Reversed,
}

pub(crate) trait Number: TryFrom<i128> {
    const LEAST: Self;
    const GREATEST: Self;
}

macro_rules! numbers {
    ($($number:ty),*) => {
        $(impl Number for $number {
            const LEAST: Self = Self::MIN;
            const GREATEST: Self = Self::MAX;
        })*
    };
}

numbers!(u8, u16, u32, u64, c_int);

pub(crate) struct Fields<'a>(&'a [u8]);

impl<'a> Fields<'a> {
    pub(crate) fn word(&mut self) -> Option<&'a [u8]> {
        let line = self.0.trim_ascii_start();
        if line.is_empty() {
            return None;
        }
        let end = line.iter().position(u8::is_ascii_whitespace).unwrap_or(line.len());
        let (word, rest) = line.split_at(end);
        self.0 = rest;
        Some(word)
    }

    pub(crate) fn number<N: Number>(&mut self) -> Option<N> {
        number(self.word()?)
    }

    pub(crate) fn number_or_star<N: Number + Default>(&mut self) -> Option<N> {
        match self.word()? {
            b"*" => Some(N::default()),
            word => number(word),
        }
    }

    pub(crate) fn hexadecimal<N: Number>(&mut self) -> Option<N> {
        let digits = std::str::from_utf8(self.word()?).ok()?;
        Some(nearest(i128::from_str_radix(digits, 16).ok()?))
    }

    pub(crate) fn timer<N: Number>(&mut self) -> Option<Timer<N>> {
        let word = self.word()?;
        let slash = word.iter().position(|&octet| octet == b'/')?;
        Some(Timer { now: number(&word[..slash])?, limit: number(&word[slash + 1..])? })
    }
}

pub(crate) struct Timer<N> {
    pub(crate) now: N,
    pub(crate) limit: N,
}

pub(crate) fn entries<E: Entry>(text: &[u8]) -> Vec<E> {
    let lines = text.split(|&octet| octet == b'\n').skip(E::HEADING_LINES);
    let mut entries: Vec<E> = lines.filter_map(|line| E::read(&mut Fields(line))).collect();
    match E::ORDER {
        Order::AsWritten => {}
        Order::Reversed => entries.reverse(),
    }
    entries
}

pub(crate) fn callsign_of(calls: &[u8], user: c_int) -> Option<&[u8]> {
    calls.split(|&octet| octet == b'\n').skip(1).find_map(|line| {
        let mut fields = Fields(line);
        let listed: c_int = fields.number()?;
        let callsign = fields.word()?;
        if listed == user { Some(callsign) } else { None }
    })
}

fn number<N: Number>(word: &[u8]) -> Option<N> {
    Some(nearest(std::str::from_utf8(word).ok()?.parse().ok()?))
}

fn nearest<N: Number>(number: i128) -> N {
    N::try_from(number).unwrap_or(if number < 0 { N::LEAST } else { N::GREATEST })
}
