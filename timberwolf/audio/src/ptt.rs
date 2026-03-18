//! PTT (push-to-talk) control.
//!
//! PTT must always be released — use the `PttGuard` Drop guard.

/// PTT control trait.
pub trait PttControl: Send {
    fn key_up(&mut self) -> Result<(), PttError>;
    fn key_down(&mut self) -> Result<(), PttError>;
}

/// PTT errors.
#[derive(Debug, thiserror::Error)]
pub enum PttError {
    #[error("PTT control error: {0}")]
    Other(String),
}

/// RAII guard that releases PTT on drop.
pub struct PttGuard<'a> {
    ptt: &'a mut dyn PttControl,
}

impl<'a> PttGuard<'a> {
    /// Key up PTT, returning a guard that keys down on drop.
    pub fn key(ptt: &'a mut dyn PttControl) -> Result<Self, PttError> {
        ptt.key_up()?;
        Ok(Self { ptt })
    }
}

impl Drop for PttGuard<'_> {
    fn drop(&mut self) {
        let _ = self.ptt.key_down();
    }
}

/// No-op PTT for testing.
pub struct NullPtt;

impl PttControl for NullPtt {
    fn key_up(&mut self) -> Result<(), PttError> {
        Ok(())
    }
    fn key_down(&mut self) -> Result<(), PttError> {
        Ok(())
    }
}
