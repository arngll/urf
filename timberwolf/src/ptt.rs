//! Push-to-talk (PTT) control backends.
//!
//! PTT keying is how the daemon tells the radio to switch between
//! receive and transmit.  Multiple backends support different hardware:
//!
//! - **NoOp**: no PTT control (receive-only or radio handles VOX).
//! - **Serial**: assert RTS or DTR on a serial port via `rustix`.
//! - **Gpio**: assert a GPIO pin via `embedded-hal` OutputPin trait.

use std::os::fd::{IntoRawFd, OwnedFd};
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail, ensure};
use embedded_hal::digital::OutputPin;
use libc::c_int;
use linux_embedded_hal::CdevPin;
use linux_embedded_hal::gpio_cdev::{Chip, LineRequestFlags};
use rustix::fs::{FlockOperation, Mode, OFlags, flock};
use rustix::io::Errno;
use rustix::ioctl::{Opcode, Setter, ioctl};
use rustix::termios::{
    ControlModes, OptionalActions, ioctl_tiocexcl, ioctl_tiocnxcl, speed, tcgetattr, tcsetattr,
};

use crate::config::SerialLine;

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

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct PortSettings {
    pub(crate) input_baud: u32,
    pub(crate) output_baud: u32,
    pub(crate) lowers_lines_on_close: bool,
    pub(crate) ignores_modem_lines: bool,
    pub(crate) hardware_flow_control: bool,
}

#[cfg(target_os = "linux")]
const PTT_BAUD: u32 = speed::B0;
#[cfg(not(target_os = "linux"))]
const PTT_BAUD: u32 = speed::B9600;

const PTT_SETTINGS: PortSettings = PortSettings {
    input_baud: PTT_BAUD,
    output_baud: PTT_BAUD,
    lowers_lines_on_close: true,
    ignores_modem_lines: true,
    hardware_flow_control: false,
};

pub(crate) trait SerialPort: Ptt {
    fn clear_lines(&mut self) -> Result<()>;
    fn claim(&mut self, settings: PortSettings) -> Result<()>;
    fn settings(&mut self) -> Result<PortSettings>;
    fn close(self: Box<Self>) -> Result<()>;
}

type OpenPort = Box<dyn FnMut(&Path) -> Result<Box<dyn SerialPort>> + Send>;

enum Port {
    Open(Box<dyn SerialPort>),
    Closed,
    StillKeyed(String),
}

impl Port {
    fn closed(port: Box<dyn SerialPort>) -> Self {
        match port.close() {
            Ok(()) => Self::Closed,
            Err(error) => {
                Self::StillKeyed(format!("the serial port that keys PTT did not close: {error:#}"))
            }
        }
    }
}

pub(crate) struct SerialPtt {
    channel_id: String,
    path: PathBuf,
    open: OpenPort,
    port: Port,
}

impl SerialPtt {
    pub(crate) fn open(
        channel_id: &str,
        path: &Path,
        open: impl FnMut(&Path) -> Result<Box<dyn SerialPort>> + Send + 'static,
    ) -> Result<Self> {
        let mut ptt = Self {
            channel_id: channel_id.to_owned(),
            path: path.to_owned(),
            open: Box::new(open),
            port: Port::Closed,
        };
        ptt.port = Port::Open(ptt.open_unkeyed()?);
        Ok(ptt)
    }

    fn open_unkeyed(&mut self) -> Result<Box<dyn SerialPort>> {
        let mut port = (self.open)(&self.path)?;
        let cleared = port.clear_lines();
        let claimed = port.claim(PTT_SETTINGS);
        let cleared = cleared.and(port.clear_lines());
        let claimed = claimed.and_then(|()| check_settings(port.as_mut()));
        match (cleared, claimed) {
            (Ok(()), Ok(())) => Ok(port),
            (Ok(()), Err(error)) => Err(error),
            (Err(error), Ok(())) => {
                self.port = Port::closed(port);
                Err(error)
            }
            (Err(error), Err(_)) => {
                self.port = Port::StillKeyed(format!(
                    "the serial port that keys PTT was opened and could not be unkeyed: {error:#}"
                ));
                Err(error)
            }
        }
    }

    fn reopen_and_key(&mut self) -> Result<()> {
        let mut port = self.open_unkeyed()?;
        if let Err(error) = port.key() {
            self.port = Port::closed(port);
            return Err(error);
        }
        self.port = Port::Open(port);
        tracing::info!(
            channel = %self.channel_id,
            port = %self.path.display(),
            "the serial port that keys PTT is open again"
        );
        Ok(())
    }

    fn close_failed(&mut self, error: &anyhow::Error) {
        if let Port::Open(port) = std::mem::replace(&mut self.port, Port::Closed) {
            self.port = Port::closed(port);
        }
        if let Port::StillKeyed(reason) = &self.port {
            tracing::error!(
                channel = %self.channel_id,
                port = %self.path.display(),
                "the serial port that keys PTT has failed, and the radio may still be keyed: {error:#}; {reason}"
            );
            return;
        }
        tracing::error!(
            channel = %self.channel_id,
            port = %self.path.display(),
            "the serial port that keys PTT has failed; timberwolf opens it again before the next transmission: {error:#}"
        );
    }
}

fn check_settings(port: &mut dyn SerialPort) -> Result<()> {
    let settings = port.settings()?;
    ensure!(
        settings == PTT_SETTINGS,
        "the serial port did not take the settings that PTT needs: it has {settings:?}"
    );
    Ok(())
}

impl Ptt for SerialPtt {
    fn key(&mut self) -> Result<()> {
        match &mut self.port {
            Port::Open(port) => {
                let keyed = port.key();
                if let Err(error) = &keyed {
                    self.close_failed(error);
                }
                keyed
            }
            Port::Closed => self.reopen_and_key(),
            Port::StillKeyed(reason) => bail!("{reason}"),
        }
    }

    fn unkey(&mut self) -> Result<()> {
        if let Port::Open(port) = &mut self.port
            && let Err(error) = port.unkey()
        {
            self.close_failed(&error);
        }
        match &self.port {
            Port::Open(_) | Port::Closed => Ok(()),
            Port::StillKeyed(reason) => bail!("{reason}"),
        }
    }
}

/// Serial PTT: asserts RTS or DTR on a serial port to key the transmitter.
pub(crate) struct SerialLinePtt {
    port: OwnedFd,
    line: SerialLine,
}

impl SerialLinePtt {
    pub(crate) fn new(path: &Path, line: SerialLine) -> Result<Self> {
        let flags = OFlags::RDWR | OFlags::NOCTTY | OFlags::NONBLOCK | OFlags::CLOEXEC;
        let port = rustix::fs::open(path, flags, Mode::empty())
            .with_context(|| format!("opening serial port for PTT: {}", path.display()))?;
        Ok(Self { port, line })
    }

    fn line_bit(&self) -> c_int {
        match self.line {
            SerialLine::Rts => libc::TIOCM_RTS,
            SerialLine::Dtr => libc::TIOCM_DTR,
        }
    }

    fn raise(&self, lines: c_int) -> rustix::io::Result<()> {
        // SAFETY: TIOCMBIS reads one C int through its pointer argument, and
        // `Setter` passes a pointer to the C int it holds.
        unsafe { ioctl(&self.port, Setter::<{ libc::TIOCMBIS as Opcode }, c_int>::new(lines)) }
    }

    fn lower(&self, lines: c_int) -> rustix::io::Result<()> {
        // SAFETY: TIOCMBIC reads one C int through its pointer argument, and
        // `Setter` passes a pointer to the C int it holds.
        unsafe { ioctl(&self.port, Setter::<{ libc::TIOCMBIC as Opcode }, c_int>::new(lines)) }
    }
}

impl Ptt for SerialLinePtt {
    fn key(&mut self) -> Result<()> {
        self.raise(self.line_bit()).with_context(|| format!("{} assert failed", self.line))
    }

    fn unkey(&mut self) -> Result<()> {
        self.lower(self.line_bit()).with_context(|| format!("{} deassert failed", self.line))
    }
}

impl SerialPort for SerialLinePtt {
    fn clear_lines(&mut self) -> Result<()> {
        self.lower(libc::TIOCM_RTS | libc::TIOCM_DTR).context("clearing RTS and DTR")
    }

    fn claim(&mut self, settings: PortSettings) -> Result<()> {
        ioctl_tiocexcl(&self.port).context("taking exclusive use of the serial port")?;
        match flock(&self.port, FlockOperation::NonBlockingLockExclusive) {
            Ok(()) | Err(Errno::OPNOTSUPP) => {}
            Err(error) => return Err(error).context("locking the serial port"),
        }
        let mut termios = tcgetattr(&self.port).context("reading the serial port's settings")?;
        termios.make_raw();
        termios
            .set_input_speed(settings.input_baud)
            .and_then(|()| termios.set_output_speed(settings.output_baud))
            .context("setting the serial port's baud rate")?;
        termios.control_modes.set(ControlModes::HUPCL, settings.lowers_lines_on_close);
        termios.control_modes.set(ControlModes::CLOCAL, settings.ignores_modem_lines);
        termios.control_modes.set(ControlModes::CRTSCTS, settings.hardware_flow_control);
        tcsetattr(&self.port, OptionalActions::Now, &termios)
            .context("changing the serial port's settings")
    }

    fn settings(&mut self) -> Result<PortSettings> {
        let termios = tcgetattr(&self.port).context("reading the serial port's settings back")?;
        Ok(PortSettings {
            input_baud: termios.input_speed(),
            output_baud: termios.output_speed(),
            lowers_lines_on_close: termios.control_modes.contains(ControlModes::HUPCL),
            ignores_modem_lines: termios.control_modes.contains(ControlModes::CLOCAL),
            hardware_flow_control: termios.control_modes.contains(ControlModes::CRTSCTS),
        })
    }

    fn close(self: Box<Self>) -> Result<()> {
        let _ = ioctl_tiocnxcl(&self.port);
        let port = self.port.into_raw_fd();
        // SAFETY: `into_raw_fd` gave up the only ownership of the descriptor,
        // which is open, and nothing uses it after this call.
        unsafe { rustix::io::try_close(port) }.context("closing the serial port")
    }
}

/// GPIO PTT: asserts a GPIO output pin through embedded-hal's OutputPin,
/// using the Linux character device pin from `linux-embedded-hal`.
pub(crate) struct GpioPtt<P: OutputPin> {
    pin: P,
}

impl GpioPtt<CdevPin> {
    pub(crate) fn open(chip: &Path, line: u32) -> Result<Self> {
        let pin = Chip::new(chip)
            .and_then(|mut chip| chip.get_line(line))
            .and_then(|line| line.request(LineRequestFlags::OUTPUT, 0, "timberwolf PTT"))
            .and_then(CdevPin::new)
            .map_err(|e| {
                anyhow::anyhow!("taking line {line} of GPIO chip {}: {e}", chip.display())
            })?;
        Ok(Self { pin })
    }
}

impl<P> Ptt for GpioPtt<P>
where
    P: OutputPin<Error: std::fmt::Display> + Send + 'static,
{
    fn key(&mut self) -> Result<()> {
        self.pin.set_high().map_err(|e| anyhow::anyhow!("GPIO key: {}", e))
    }

    fn unkey(&mut self) -> Result<()> {
        self.pin.set_low().map_err(|e| anyhow::anyhow!("GPIO unkey: {}", e))
    }
}

impl<P: OutputPin> Drop for GpioPtt<P> {
    fn drop(&mut self) {
        let _ = self.pin.set_low();
    }
}

#[cfg(test)]
pub(crate) mod tests;
