// The source inventory fixture: lib.rs, net/mod.rs and net/wire.rs
// hold code a test run measures; the rest does not.
mod net;
mod types;

pub fn answer() -> u32 {
    42
}

#[cfg(kani)]
mod proofs;

#[cfg(feature = "fuzz")]
pub mod fuzz;

#[cfg(test)]
mod tests;
