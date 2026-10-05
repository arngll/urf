pub fn open() -> u8 {
    1
}

#[cfg(test)]
/// A constructor only the tests use.
pub(crate) fn fixture() -> u8 {
    2
}

pub struct Port;

impl Port {
    /// A probe only the tests use, documented above its attribute.
    #[cfg(test)]
    fn sound(&self) {}
}

impl Port {
    pub fn close(&self) {}

    #[cfg(test)]
    fn peek(&self) {}
}

#[cfg(test)]
impl Port {
    fn probe(&self) {}
}

mod link;
mod props;

#[cfg(test)]
mod tests;

#[cfg(test)]
mod inline {
    fn helper() {}

    #[test]
    fn opens() {}
}

#[cfg(all(test, some_model))]
mod models;

#[cfg(all(test, some_model))]
fn modelled() {}

#[cfg(kani)]
mod proofs;

#[cfg(test)]
#[path = "pathed/tests.rs"]
mod pathed;

#[cfg(test)]
/// Checks only the tests build.
mod checks;
