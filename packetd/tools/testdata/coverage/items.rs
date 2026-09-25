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
