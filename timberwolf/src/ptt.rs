//! Push-to-talk (PTT) control backends.
//!
//! PTT keying is how the daemon tells the radio to switch between
//! receive and transmit.  Multiple backends support different hardware:
//!
//! - **NoOp**: no PTT control (receive-only or radio handles VOX).
//! - **SerialRts**: assert RTS on a serial port via `serialport` crate.
//! - **SerialDtr**: assert DTR on a serial port via `serialport` crate.
//! - **Gpio**: assert a GPIO pin via `embedded-hal` OutputPin trait.

use std::path::PathBuf;

use anyhow::{Context, Result};

/// PTT backend trait.
pub trait Ptt: Send + 'static {
    /// Key the transmitter (PTT on).
    fn key(&mut self) -> Result<()>;
    /// Unkey the transmitter (PTT off).
    fn unkey(&mut self) -> Result<()>;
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
}

/// Serial RTS PTT: asserts RTS on a serial port to key the transmitter.
pub struct SerialRtsPtt {
    port: Box<dyn serialport::SerialPort>,
}

impl SerialRtsPtt {
    pub fn new(path: PathBuf) -> Result<Self> {
        let port = serialport::new(path.to_string_lossy(), 9600)
            .open()
            .with_context(|| format!("opening serial port for PTT: {}", path.display()))?;
        Ok(Self { port })
    }
}

impl Ptt for SerialRtsPtt {
    fn key(&mut self) -> Result<()> {
        self.port
            .write_request_to_send(true)
            .context("PTT key: RTS assert failed")
    }

    fn unkey(&mut self) -> Result<()> {
        self.port
            .write_request_to_send(false)
            .context("PTT unkey: RTS deassert failed")
    }
}

/// Serial DTR PTT: asserts DTR on a serial port to key the transmitter.
pub struct SerialDtrPtt {
    port: Box<dyn serialport::SerialPort>,
}

impl SerialDtrPtt {
    pub fn new(path: PathBuf) -> Result<Self> {
        let port = serialport::new(path.to_string_lossy(), 9600)
            .open()
            .with_context(|| format!("opening serial port for PTT: {}", path.display()))?;
        Ok(Self { port })
    }
}

impl Ptt for SerialDtrPtt {
    fn key(&mut self) -> Result<()> {
        self.port
            .write_data_terminal_ready(true)
            .context("PTT key: DTR assert failed")
    }

    fn unkey(&mut self) -> Result<()> {
        self.port
            .write_data_terminal_ready(false)
            .context("PTT unkey: DTR deassert failed")
    }
}

/// GPIO PTT: asserts a GPIO output pin via embedded-hal OutputPin.
///
/// On Linux, use `linux-embedded-hal` to get a pin implementing OutputPin.
/// Other platforms provide their own embedded-hal implementations.
pub struct GpioPtt {
    pin: linux_embedded_hal::SysfsPin,
}

impl GpioPtt {
    pub fn new(pin_num: u32) -> Result<Self> {
        use embedded_hal::digital::OutputPin;
        use linux_embedded_hal::SysfsPin;

        let mut pin = SysfsPin::new(pin_num as u64);
        pin.export()
            .with_context(|| format!("exporting GPIO pin {}", pin_num))?;
        pin.set_direction(linux_embedded_hal::sysfs_gpio::Direction::Out)
            .with_context(|| format!("setting GPIO {} direction", pin_num))?;
        // Start low (unkeyed).
        pin.set_low()
            .map_err(|e| anyhow::anyhow!("GPIO {} set low: {}", pin_num, e))?;
        Ok(Self { pin })
    }
}

impl Ptt for GpioPtt {
    fn key(&mut self) -> Result<()> {
        use embedded_hal::digital::OutputPin;
        self.pin
            .set_high()
            .map_err(|e| anyhow::anyhow!("GPIO key: {}", e))
    }

    fn unkey(&mut self) -> Result<()> {
        use embedded_hal::digital::OutputPin;
        self.pin
            .set_low()
            .map_err(|e| anyhow::anyhow!("GPIO unkey: {}", e))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn noop_ptt_does_nothing() {
        let mut ptt = NoOpPtt;
        ptt.key().unwrap();
        ptt.unkey().unwrap();
    }
}
