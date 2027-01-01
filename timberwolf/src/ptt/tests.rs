// SPDX-License-Identifier: ISC

use std::path::PathBuf;
use std::sync::{Arc, Mutex, MutexGuard};

use tracing::field::Field;
use tracing::{Event, Level, Metadata, Subscriber, span};

use super::*;

#[test]
fn noop_ptt_does_nothing() {
    let mut ptt = NoOpPtt;
    ptt.key().unwrap();
    ptt.unkey().unwrap();
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Call {
    Opened,
    LinesCleared,
    Raised,
    Lowered,
    Claimed(PortSettings),
    ReadBack,
    Closed,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Fault {
    Unplugged,
    RefusesToLower,
    RefusesToLowerAndToClose,
}

#[derive(Default)]
struct Usb {
    fault: Option<Fault>,
    times_unplugged: usize,
    keyed: bool,
    settings: Option<PortSettings>,
    settings_raise_lines: bool,
    reads_back: Option<PortSettings>,
    opened: Vec<PathBuf>,
    calls: Vec<Call>,
}

impl Usb {
    fn lower(&mut self) -> Result<()> {
        let refuses =
            matches!(self.fault, Some(Fault::RefusesToLower | Fault::RefusesToLowerAndToClose));
        anyhow::ensure!(!refuses, "the device does not answer");
        self.keyed = false;
        Ok(())
    }
}

#[derive(Clone, Default)]
pub(crate) struct Interface(Arc<Mutex<Usb>>);

impl Interface {
    pub(crate) fn ptt(&self) -> SerialPtt {
        let interface = self.clone();
        SerialPtt::open("vhf", Path::new("/dev/ttyVHF0"), move |path| interface.open(path)).unwrap()
    }

    pub(crate) fn unplug(&self) {
        let mut usb = self.usb();
        usb.fault = Some(Fault::Unplugged);
        usb.times_unplugged += 1;
        usb.keyed = false;
    }

    pub(crate) fn plug_in(&self) {
        self.usb().fault = None;
    }

    pub(crate) fn is_keyed(&self) -> bool {
        self.usb().keyed
    }

    fn usb(&self) -> MutexGuard<'_, Usb> {
        self.0.lock().unwrap()
    }

    fn open(&self, path: &Path) -> Result<Box<dyn SerialPort>> {
        let mut usb = self.usb();
        usb.opened.push(path.to_owned());
        anyhow::ensure!(usb.fault != Some(Fault::Unplugged), "no such file");
        usb.keyed = true;
        usb.calls.push(Call::Opened);
        Ok(Box::new(FakePort { interface: self.clone(), times_unplugged: usb.times_unplugged }))
    }
}

struct FakePort {
    interface: Interface,
    times_unplugged: usize,
}

impl FakePort {
    fn call(&self, call: Call) -> Result<MutexGuard<'_, Usb>> {
        let mut usb = self.interface.usb();
        usb.calls.push(call);
        anyhow::ensure!(usb.times_unplugged == self.times_unplugged, "no such device");
        Ok(usb)
    }
}

impl Ptt for FakePort {
    fn key(&mut self) -> Result<()> {
        self.call(Call::Raised)?.keyed = true;
        Ok(())
    }

    fn unkey(&mut self) -> Result<()> {
        self.call(Call::Lowered)?.lower()
    }
}

impl SerialPort for FakePort {
    fn clear_lines(&mut self) -> Result<()> {
        self.call(Call::LinesCleared)?.lower()
    }

    fn claim(&mut self, settings: PortSettings) -> Result<()> {
        let mut usb = self.call(Call::Claimed(settings))?;
        usb.settings = Some(settings);
        usb.keyed |= usb.settings_raise_lines;
        Ok(())
    }

    fn settings(&mut self) -> Result<PortSettings> {
        let usb = self.call(Call::ReadBack)?;
        Ok(usb.reads_back.or(usb.settings).unwrap())
    }

    fn close(self: Box<Self>) -> Result<()> {
        let Ok(mut usb) = self.call(Call::Closed) else {
            return Ok(());
        };
        anyhow::ensure!(usb.fault != Some(Fault::RefusesToLowerAndToClose), "input/output error");
        if usb.settings.is_some_and(|settings| settings.lowers_lines_on_close) {
            usb.keyed = false;
        }
        Ok(())
    }
}

#[derive(Clone, Default)]
struct Log(Arc<Mutex<Vec<(Level, String)>>>);

impl Subscriber for Log {
    fn enabled(&self, _: &Metadata<'_>) -> bool {
        true
    }

    fn new_span(&self, _: &span::Attributes<'_>) -> span::Id {
        span::Id::from_u64(1)
    }

    fn record(&self, _: &span::Id, _: &span::Record<'_>) {}

    fn record_follows_from(&self, _: &span::Id, _: &span::Id) {}

    fn event(&self, event: &Event<'_>) {
        let mut message = String::new();
        event.record(&mut |field: &Field, value: &dyn std::fmt::Debug| {
            if field.name() == "message" {
                message = format!("{value:?}");
            }
        });
        self.0.lock().unwrap().push((*event.metadata().level(), message));
    }

    fn enter(&self, _: &span::Id) {}

    fn exit(&self, _: &span::Id) {}
}

pub(crate) fn logged(f: impl FnOnce()) -> Vec<(Level, String)> {
    let log = Log::default();
    tracing::subscriber::with_default(log.clone(), f);
    std::mem::take(&mut *log.0.lock().unwrap())
}

#[test]
fn a_port_opened_at_start_up_leaves_the_radio_unkeyed() {
    let interface = Interface::default();
    let _ptt = interface.ptt();
    assert!(!interface.is_keyed());
}

#[test]
fn a_port_that_cannot_be_unkeyed_at_start_up_is_not_used() {
    let interface = Interface::default();
    let unplugged_once_open = interface.clone();
    let opened = SerialPtt::open("vhf", Path::new("/dev/ttyVHF0"), move |path| {
        let port = unplugged_once_open.open(path);
        unplugged_once_open.unplug();
        port
    });
    assert_eq!(opened.err().unwrap().to_string(), "no such device");
}

#[test]
fn a_port_that_does_not_lower_its_lines_on_close_is_refused_and_left_unkeyed() {
    let interface = Interface::default();
    interface.usb().reads_back =
        Some(PortSettings { lowers_lines_on_close: false, ..PTT_SETTINGS });
    let opened_by = interface.clone();
    let opened =
        SerialPtt::open("vhf", Path::new("/dev/ttyVHF0"), move |path| opened_by.open(path));
    assert_eq!(
        opened.err().unwrap().to_string(),
        format!(
            "the serial port did not take the settings that PTT needs: it has PortSettings {{ \
             input_baud: {BAUD}, output_baud: {BAUD}, lowers_lines_on_close: false, \
             ignores_modem_lines: true, hardware_flow_control: false }}"
        )
    );
    assert!(!interface.is_keyed());
}

#[cfg(target_os = "linux")]
const BAUD: u32 = 0;
#[cfg(not(target_os = "linux"))]
const BAUD: u32 = 9600;

const LINES_KEPT_DOWN: PortSettings = PortSettings {
    input_baud: BAUD,
    output_baud: BAUD,
    lowers_lines_on_close: true,
    ignores_modem_lines: true,
    hardware_flow_control: false,
};

const OPENED_UNKEYED: [Call; 5] = [
    Call::Opened,
    Call::LinesCleared,
    Call::Claimed(LINES_KEPT_DOWN),
    Call::LinesCleared,
    Call::ReadBack,
];

#[test]
fn opening_a_port_clears_its_lines_before_anything_else() {
    let interface = Interface::default();
    let _ptt = interface.ptt();
    assert_eq!(interface.usb().calls, OPENED_UNKEYED);
}

#[test]
fn a_port_whose_lines_rise_with_its_settings_is_left_unkeyed() {
    let interface = Interface::default();
    interface.usb().settings_raise_lines = true;
    let mut ptt = interface.ptt();
    assert!(!interface.is_keyed());
    interface.unplug();
    interface.plug_in();
    ptt.key().unwrap_err();
    ptt.key().unwrap();
    ptt.unkey().unwrap();
    assert!(!interface.is_keyed());
}

#[test]
fn a_port_whose_lines_rise_with_settings_it_does_not_keep_is_refused_and_left_unkeyed() {
    let interface = Interface::default();
    interface.usb().settings_raise_lines = true;
    interface.usb().reads_back = Some(PortSettings { output_baud: 1200, ..LINES_KEPT_DOWN });
    let opened_by = interface.clone();
    SerialPtt::open("vhf", Path::new("/dev/ttyVHF0"), move |path| opened_by.open(path))
        .err()
        .unwrap();
    assert!(!interface.is_keyed());
}

#[test]
fn opening_a_port_that_has_its_settings_already_clears_its_lines_all_the_same() {
    let interface = Interface::default();
    interface.usb().settings = Some(LINES_KEPT_DOWN);
    let _ptt = interface.ptt();
    assert_eq!(interface.usb().calls, OPENED_UNKEYED);
}

#[test]
fn a_port_opened_again_is_opened_as_the_first_time_and_then_keyed() {
    let interface = Interface::default();
    let mut ptt = interface.ptt();
    interface.unplug();
    interface.plug_in();
    ptt.key().unwrap_err();
    interface.usb().calls.clear();
    ptt.key().unwrap();
    assert_eq!(interface.usb().calls, [&OPENED_UNKEYED[..], &[Call::Raised]].concat());
}

#[test]
fn a_port_that_does_not_take_its_baud_rate_is_refused_and_left_unkeyed() {
    let interface = Interface::default();
    interface.usb().reads_back = Some(PortSettings { output_baud: 1200, ..LINES_KEPT_DOWN });
    let opened_by = interface.clone();
    let opened =
        SerialPtt::open("vhf", Path::new("/dev/ttyVHF0"), move |path| opened_by.open(path));
    assert_eq!(
        opened.err().unwrap().to_string(),
        format!(
            "the serial port did not take the settings that PTT needs: it has PortSettings {{ \
             input_baud: {BAUD}, output_baud: 1200, lowers_lines_on_close: true, \
             ignores_modem_lines: true, hardware_flow_control: false }}"
        )
    );
    assert!(!interface.is_keyed());
}

#[test]
fn a_line_that_refuses_to_be_lowered_is_unkeyed_by_closing_its_port() {
    let interface = Interface::default();
    let mut ptt = interface.ptt();
    ptt.key().unwrap();
    interface.usb().calls.clear();
    interface.usb().fault = Some(Fault::RefusesToLower);
    ptt.unkey().unwrap();
    assert!(!interface.is_keyed());
    assert_eq!(interface.usb().calls, [Call::Lowered, Call::Closed]);
}

#[test]
fn a_port_that_neither_lowers_its_line_nor_closes_is_still_keyed_and_is_not_used_again() {
    let interface = Interface::default();
    let mut ptt = interface.ptt();
    ptt.key().unwrap();
    interface.usb().fault = Some(Fault::RefusesToLowerAndToClose);
    let still_keyed = "the serial port that keys PTT did not close: input/output error";
    assert_eq!(ptt.unkey().unwrap_err().to_string(), still_keyed);
    assert!(interface.is_keyed());
    interface.usb().calls.clear();
    assert_eq!(ptt.key().unwrap_err().to_string(), still_keyed);
    assert_eq!(ptt.unkey().unwrap_err().to_string(), still_keyed);
    assert_eq!(interface.usb().calls, []);
}

#[test]
fn a_port_opened_again_that_can_be_neither_unkeyed_nor_claimed_is_still_keyed() {
    let interface = Interface::default();
    let opened_by = interface.clone();
    let mut goes_once_open = false;
    let mut ptt = SerialPtt::open("vhf", Path::new("/dev/ttyVHF0"), move |path| {
        let port = opened_by.open(path)?;
        if std::mem::replace(&mut goes_once_open, true) {
            opened_by.unplug();
        }
        Ok(port)
    })
    .unwrap();
    interface.unplug();
    interface.plug_in();
    assert_eq!(ptt.key().unwrap_err().to_string(), "no such device");
    ptt.unkey().unwrap();
    assert_eq!(ptt.key().unwrap_err().to_string(), "no such device");
    assert_eq!(
        ptt.unkey().unwrap_err().to_string(),
        "the serial port that keys PTT was opened and could not be unkeyed: no such device"
    );
}

#[test]
fn a_claimed_terminal_lowers_its_lines_on_close_whatever_it_did_before() {
    let terminal = urf::pty::open().unwrap();

    let mut port = SerialLinePtt::new(&terminal.path, SerialLine::Rts).unwrap();
    let mut before = tcgetattr(&port.port).unwrap();
    before.control_modes.remove(ControlModes::HUPCL);
    before.control_modes.insert(ControlModes::CRTSCTS);
    tcsetattr(&port.port, OptionalActions::Now, &before).unwrap();
    assert!(!port.settings().unwrap().lowers_lines_on_close);

    port.claim(PTT_SETTINGS).unwrap();
    assert_eq!(port.settings().unwrap(), PTT_SETTINGS);
    Box::new(port).close().unwrap();
}

#[test]
fn a_port_that_was_plugged_in_again_is_opened_by_its_path_after_one_failed_keying() {
    let interface = Interface::default();
    let mut ptt = interface.ptt();
    interface.unplug();
    interface.plug_in();
    assert_eq!(ptt.key().unwrap_err().to_string(), "no such device");
    assert!(!interface.is_keyed());
    ptt.key().unwrap();
    assert!(interface.is_keyed());
    ptt.unkey().unwrap();
    assert!(!interface.is_keyed());
    assert_eq!(interface.usb().opened, [Path::new("/dev/ttyVHF0"), Path::new("/dev/ttyVHF0")]);
}

#[test]
fn keying_fails_for_as_long_as_the_port_cannot_be_opened() {
    let interface = Interface::default();
    let mut ptt = interface.ptt();
    interface.unplug();
    assert_eq!(ptt.key().unwrap_err().to_string(), "no such device");
    assert_eq!(ptt.key().unwrap_err().to_string(), "no such file");
    assert_eq!(ptt.key().unwrap_err().to_string(), "no such file");
    interface.plug_in();
    ptt.key().unwrap();
    assert!(interface.is_keyed());
}

#[test]
fn a_port_that_went_while_keyed_is_unkeyed_and_is_opened_for_the_next_keying() {
    let interface = Interface::default();
    let mut ptt = interface.ptt();
    ptt.key().unwrap();
    interface.unplug();
    ptt.unkey().unwrap();
    interface.plug_in();
    ptt.key().unwrap();
    assert!(interface.is_keyed());
    assert_eq!(interface.usb().opened.len(), 2);
}

#[test]
fn the_loss_and_the_return_of_a_port_are_each_logged_once() {
    let interface = Interface::default();
    let mut ptt = interface.ptt();
    let log = logged(|| {
        ptt.key().unwrap();
        interface.unplug();
        ptt.unkey().unwrap();
        for _ in 0..3 {
            ptt.key().unwrap_err();
        }
        interface.plug_in();
        for _ in 0..2 {
            ptt.key().unwrap();
            ptt.unkey().unwrap();
        }
    });
    assert_eq!(
        log,
        [
            (
                Level::ERROR,
                "the serial port that keys PTT has failed; timberwolf opens it again before the next transmission: no such device"
                    .to_owned()
            ),
            (Level::INFO, "the serial port that keys PTT is open again".to_owned()),
        ]
    );
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PinLevel {
    High,
    Low,
}

struct Pin(Arc<Mutex<Vec<PinLevel>>>);

impl embedded_hal::digital::ErrorType for Pin {
    type Error = std::convert::Infallible;
}

impl OutputPin for Pin {
    fn set_high(&mut self) -> Result<(), Self::Error> {
        self.0.lock().unwrap().push(PinLevel::High);
        Ok(())
    }

    fn set_low(&mut self) -> Result<(), Self::Error> {
        self.0.lock().unwrap().push(PinLevel::Low);
        Ok(())
    }
}

#[test]
fn a_gpio_line_is_high_while_keyed_and_low_after() {
    let levels = Arc::new(Mutex::new(Vec::new()));
    let mut ptt = GpioPtt { pin: Pin(levels.clone()) };
    ptt.key().unwrap();
    ptt.unkey().unwrap();
    assert_eq!(*levels.lock().unwrap(), [PinLevel::High, PinLevel::Low]);
}

#[test]
fn a_gpio_line_dropped_while_keyed_is_lowered() {
    let levels = Arc::new(Mutex::new(Vec::new()));
    let mut ptt = GpioPtt { pin: Pin(levels.clone()) };
    ptt.key().unwrap();
    drop(ptt);
    assert_eq!(*levels.lock().unwrap(), [PinLevel::High, PinLevel::Low]);
}

#[test]
fn a_gpio_chip_that_cannot_be_opened_is_refused_with_the_systems_reason() {
    let refused = GpioPtt::open(Path::new("/nonexistent/gpiochip0"), 17).err().unwrap();
    assert_eq!(
        format!("{refused:#}"),
        "taking line 17 of GPIO chip /nonexistent/gpiochip0: No such file or directory (os error 2)"
    );
}
