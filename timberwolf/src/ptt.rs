//! Push-to-talk (PTT) control backends.
//!
//! PTT keying is how the daemon tells the radio to switch between
//! receive and transmit.  Multiple backends support different hardware:
//!
//! - **NoOp**: no PTT control (receive-only or radio handles VOX).
//! - **SerialRts**: assert RTS on a serial port via `serialport` crate.
//! - **SerialDtr**: assert DTR on a serial port via `serialport` crate.
//! - **Gpio**: assert a GPIO pin via `embedded-hal` OutputPin trait.

use std::path::{Path, PathBuf};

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

type OpenPort = Box<dyn FnMut(&Path) -> Result<Box<dyn Ptt>> + Send>;

pub struct SerialPtt {
    channel_id: String,
    path: PathBuf,
    open: OpenPort,
    port: Option<Box<dyn Ptt>>,
}

impl SerialPtt {
    pub fn open(
        channel_id: &str,
        path: &Path,
        mut open: impl FnMut(&Path) -> Result<Box<dyn Ptt>> + Send + 'static,
    ) -> Result<Self> {
        let mut port = open(path)?;
        port.unkey()?;
        Ok(Self {
            channel_id: channel_id.to_owned(),
            path: path.to_owned(),
            open: Box::new(open),
            port: Some(port),
        })
    }

    fn reopen_and_key(&mut self) -> Result<()> {
        let mut port = (self.open)(&self.path)?;
        port.key()?;
        self.port = Some(port);
        tracing::info!(
            channel = %self.channel_id,
            port = %self.path.display(),
            "the serial port that keys PTT is open again"
        );
        Ok(())
    }

    fn close_failed(&mut self, error: &anyhow::Error) {
        self.port = None;
        tracing::error!(
            channel = %self.channel_id,
            port = %self.path.display(),
            "the serial port that keys PTT has failed; timberwolf opens it again before the next transmission: {error:#}"
        );
    }
}

impl Ptt for SerialPtt {
    fn key(&mut self) -> Result<()> {
        let Some(port) = &mut self.port else {
            return self.reopen_and_key();
        };
        let keyed = port.key();
        if let Err(error) = &keyed {
            self.close_failed(error);
        }
        keyed
    }

    fn unkey(&mut self) -> Result<()> {
        if let Some(port) = &mut self.port
            && let Err(error) = port.unkey()
        {
            self.close_failed(&error);
        }
        Ok(())
    }
}

/// Serial RTS PTT: asserts RTS on a serial port to key the transmitter.
pub struct SerialRtsPtt {
    port: Box<dyn serialport::SerialPort>,
}

impl SerialRtsPtt {
    pub fn new(path: &Path) -> Result<Self> {
        let port = serialport::new(path.to_string_lossy(), 9600)
            .open()
            .with_context(|| format!("opening serial port for PTT: {}", path.display()))?;
        Ok(Self { port })
    }
}

impl Ptt for SerialRtsPtt {
    fn key(&mut self) -> Result<()> {
        self.port.write_request_to_send(true).context("PTT key: RTS assert failed")
    }

    fn unkey(&mut self) -> Result<()> {
        self.port.write_request_to_send(false).context("PTT unkey: RTS deassert failed")
    }
}

/// Serial DTR PTT: asserts DTR on a serial port to key the transmitter.
pub struct SerialDtrPtt {
    port: Box<dyn serialport::SerialPort>,
}

impl SerialDtrPtt {
    pub fn new(path: &Path) -> Result<Self> {
        let port = serialport::new(path.to_string_lossy(), 9600)
            .open()
            .with_context(|| format!("opening serial port for PTT: {}", path.display()))?;
        Ok(Self { port })
    }
}

impl Ptt for SerialDtrPtt {
    fn key(&mut self) -> Result<()> {
        self.port.write_data_terminal_ready(true).context("PTT key: DTR assert failed")
    }

    fn unkey(&mut self) -> Result<()> {
        self.port.write_data_terminal_ready(false).context("PTT unkey: DTR deassert failed")
    }
}

/// GPIO PTT: asserts a GPIO output pin through embedded-hal's OutputPin,
/// using the Linux sysfs pin from `linux-embedded-hal`.
pub struct GpioPtt {
    pin: linux_embedded_hal::SysfsPin,
}

impl GpioPtt {
    pub fn new(pin_num: u32) -> Result<Self> {
        use embedded_hal::digital::OutputPin;
        use linux_embedded_hal::SysfsPin;

        let mut pin = SysfsPin::new(u64::from(pin_num));
        pin.export().with_context(|| format!("exporting GPIO pin {}", pin_num))?;
        pin.set_direction(linux_embedded_hal::sysfs_gpio::Direction::Out)
            .with_context(|| format!("setting GPIO {} direction", pin_num))?;
        // Start low (unkeyed).
        pin.set_low().map_err(|e| anyhow::anyhow!("GPIO {} set low: {}", pin_num, e))?;
        Ok(Self { pin })
    }
}

impl Ptt for GpioPtt {
    fn key(&mut self) -> Result<()> {
        use embedded_hal::digital::OutputPin;
        self.pin.set_high().map_err(|e| anyhow::anyhow!("GPIO key: {}", e))
    }

    fn unkey(&mut self) -> Result<()> {
        use embedded_hal::digital::OutputPin;
        self.pin.set_low().map_err(|e| anyhow::anyhow!("GPIO unkey: {}", e))
    }
}

#[cfg(test)]
pub(crate) mod tests;
