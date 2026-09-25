pub struct Window {
    slots: Vec<u8>,
}

impl Window {
    pub fn new() -> Self {
        Self { slots: Vec::new() }
    }

    #[cfg(test)]
    pub(crate) fn len(&self) -> usize {
        self.slots.len()
    }
}

#[cfg(test)]
/// Doc comments may sit between the attribute and the item.
impl Window {
    fn is_empty(&self) -> bool {
        self.slots.is_empty()
    }
}

#[cfg(test)]
const SLOTS: usize = 8;

#[cfg(test)]
use std::collections::VecDeque;

#[cfg(not(test))]
fn shipped() {}

#[cfg(test)]
mod tests;

pub enum Clock {
    Tokio,
    #[cfg(test)]
    Manual(u8),
    #[cfg(not(test))]
    Shipped,
}

impl Clock {
    pub fn tick(&self) -> u8 {
        match self {
            Self::Tokio => 0,
            #[cfg(test)]
            Self::Manual(n) => *n,
            #[cfg(not(test))]
            Self::Shipped => 1,
        }
    }
}
