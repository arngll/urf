//! Push-to-talk (PTT) control backends.
//!
//! PTT keying is how the daemon tells the radio to switch between
//! receive and transmit.  Multiple backends support different hardware:
//!
//! - **NoOp**: no PTT control (receive-only or radio handles VOX).
//! - **SerialRts**: assert RTS on a serial port (most common for TNC setups).
//! - **SerialDtr**: assert DTR on a serial port.
//! - **Gpio**: assert a GPIO pin (Raspberry Pi, embedded Linux).

use std::path::PathBuf;

use anyhow::{Context, Result};

/// PTT backend trait.
pub trait Ptt: Send + 'static {
    /// Key the transmitter (PTT on).
    fn key(&mut self) -> Result<()>;
    /// Unkey the transmitter (PTT off).
    fn unkey(&mut self) -> Result<()>;
    /// Current state.  PTT cross-thread signaling uses AtomicBool;
    /// this method is for direct callers (tests, future CLI commands).
    #[allow(dead_code)]
    fn is_keyed(&self) -> bool;
}

/// No-op PTT: does nothing.  For receive-only or VOX-controlled radios.
pub struct NoOpPtt;

impl Ptt for NoOpPtt {
    fn key(&mut self) -> Result<()> {
        Ok(())
    }
    fn unkey(&mut self) -> Result<()> {
        Ok(())
    }
    fn is_keyed(&self) -> bool {
        false
    }
}

/// Serial RTS PTT: asserts RTS on a serial port to key the transmitter.
pub struct SerialRtsPtt {
    path: PathBuf,
    keyed: bool,
}

impl SerialRtsPtt {
    pub fn new(path: PathBuf) -> Self {
        Self { path, keyed: false }
    }
}

impl Ptt for SerialRtsPtt {
    fn key(&mut self) -> Result<()> {
        set_serial_pin(&self.path, SerialPin::Rts, true)
            .with_context(|| format!("PTT key RTS: {}", self.path.display()))?;
        self.keyed = true;
        Ok(())
    }

    fn unkey(&mut self) -> Result<()> {
        set_serial_pin(&self.path, SerialPin::Rts, false)
            .with_context(|| format!("PTT unkey RTS: {}", self.path.display()))?;
        self.keyed = false;
        Ok(())
    }

    fn is_keyed(&self) -> bool {
        self.keyed
    }
}

/// Serial DTR PTT: asserts DTR on a serial port to key the transmitter.
pub struct SerialDtrPtt {
    path: PathBuf,
    keyed: bool,
}

impl SerialDtrPtt {
    pub fn new(path: PathBuf) -> Self {
        Self { path, keyed: false }
    }
}

impl Ptt for SerialDtrPtt {
    fn key(&mut self) -> Result<()> {
        set_serial_pin(&self.path, SerialPin::Dtr, true)
            .with_context(|| format!("PTT key DTR: {}", self.path.display()))?;
        self.keyed = true;
        Ok(())
    }

    fn unkey(&mut self) -> Result<()> {
        set_serial_pin(&self.path, SerialPin::Dtr, false)
            .with_context(|| format!("PTT unkey DTR: {}", self.path.display()))?;
        self.keyed = false;
        Ok(())
    }

    fn is_keyed(&self) -> bool {
        self.keyed
    }
}

/// GPIO PTT: asserts a Linux sysfs GPIO pin.
pub struct GpioPtt {
    pin: u32,
    keyed: bool,
}

impl GpioPtt {
    pub fn new(pin: u32) -> Result<Self> {
        // Export the GPIO pin. If already exported, the kernel returns
        // EBUSY or EINVAL — both are fine, we just need the pin available.
        let export_path = "/sys/class/gpio/export";
        if let Err(e) = std::fs::write(export_path, pin.to_string()) {
            let is_already_exported =
                matches!(e.raw_os_error(), Some(libc::EBUSY) | Some(libc::EINVAL));
            if !is_already_exported {
                return Err(e).with_context(|| format!("exporting GPIO pin {}", pin));
            }
        }

        // Set direction to output.
        let dir_path = format!("/sys/class/gpio/gpio{}/direction", pin);
        std::fs::write(&dir_path, "out")
            .with_context(|| format!("setting GPIO {} direction", pin))?;

        Ok(Self { pin, keyed: false })
    }
}

impl Ptt for GpioPtt {
    fn key(&mut self) -> Result<()> {
        let path = format!("/sys/class/gpio/gpio{}/value", self.pin);
        std::fs::write(&path, "1").with_context(|| format!("GPIO {} key", self.pin))?;
        self.keyed = true;
        Ok(())
    }

    fn unkey(&mut self) -> Result<()> {
        let path = format!("/sys/class/gpio/gpio{}/value", self.pin);
        std::fs::write(&path, "0").with_context(|| format!("GPIO {} unkey", self.pin))?;
        self.keyed = false;
        Ok(())
    }

    fn is_keyed(&self) -> bool {
        self.keyed
    }
}

// ---------------------------------------------------------------------------
// Serial pin control via ioctl
// ---------------------------------------------------------------------------

enum SerialPin {
    Rts,
    Dtr,
}

fn set_serial_pin(path: &std::path::Path, pin: SerialPin, assert: bool) -> Result<()> {
    use std::os::unix::io::AsRawFd;

    let file = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open(path)
        .with_context(|| format!("opening serial port: {}", path.display()))?;

    let fd = file.as_raw_fd();
    let bit = match pin {
        SerialPin::Rts => libc::TIOCM_RTS,
        SerialPin::Dtr => libc::TIOCM_DTR,
    };

    let result = unsafe {
        if assert {
            libc::ioctl(fd, libc::TIOCMBIS as _, &bit)
        } else {
            libc::ioctl(fd, libc::TIOCMBIC as _, &bit)
        }
    };

    if result < 0 {
        anyhow::bail!("ioctl failed: {}", std::io::Error::last_os_error());
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn noop_ptt_does_nothing() {
        let mut ptt = NoOpPtt;
        assert!(!ptt.is_keyed());
        ptt.key().unwrap();
        assert!(!ptt.is_keyed()); // NoOp never reports keyed
        ptt.unkey().unwrap();
    }
}
