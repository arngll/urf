pub fn parity(n: u32) -> bool {
    n % 2 == 0
}

#[cfg(test)]
mod strategy;

#[cfg(test)]
#[path = "parity/harness.rs"]
mod tests;

#[cfg(test)]
mod parity_tests;

#[cfg(test)]
#[path = "paired/tests.rs"]
mod paired;

#[cfg(test)]
#[path = "tests/strategy.rs"]
mod shared;

#[cfg(kani)]
mod proofs;
