pub mod compress;
pub mod link;
pub mod n_n;
pub mod preempt;
pub(crate) mod recovery;
pub mod segment;
pub(crate) mod srej;
// A transition consumes the state it leaves and may read nothing of
// it; that receiver is the point, so the lint that would drop it does
// not apply to the machine.
#[allow(clippy::unused_self)]
pub mod state;
pub mod timer;
pub(crate) mod tx_window;
pub(crate) mod xid;

#[cfg(test)]
mod connected_tests;
#[cfg(test)]
#[path = "paired/tests.rs"]
mod paired;
#[cfg(test)]
mod property_tests;

pub use state::{Lesson, Opening, Version};
pub use xid::LEAST_RECEIVE_LIMIT;
