//! What a state machine says of a timer: run it for so long, or stop
//! it.

use std::time::Duration;

/// What becomes of a timer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TimerChange {
    /// Start it, or start it over, for this long.
    Start(Duration),
    /// Stop it.
    Stop,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Attempt {
    pub number: u16,
    pub of: u16,
}
