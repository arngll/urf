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

#[derive(Default)]
struct Usb {
    unplugged: bool,
    times_unplugged: usize,
    keyed: bool,
    opened: Vec<PathBuf>,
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
        usb.unplugged = true;
        usb.times_unplugged += 1;
        usb.keyed = false;
    }

    pub(crate) fn plug_in(&self) {
        self.usb().unplugged = false;
    }

    pub(crate) fn is_keyed(&self) -> bool {
        self.usb().keyed
    }

    fn usb(&self) -> MutexGuard<'_, Usb> {
        self.0.lock().unwrap()
    }

    fn open(&self, path: &Path) -> Result<Box<dyn Ptt>> {
        let mut usb = self.usb();
        usb.opened.push(path.to_owned());
        anyhow::ensure!(!usb.unplugged, "no such file");
        usb.keyed = true;
        Ok(Box::new(Port { interface: self.clone(), times_unplugged: usb.times_unplugged }))
    }
}

struct Port {
    interface: Interface,
    times_unplugged: usize,
}

impl Port {
    fn set(&self, keyed: bool) -> Result<()> {
        let mut usb = self.interface.usb();
        anyhow::ensure!(usb.times_unplugged == self.times_unplugged, "no such device");
        usb.keyed = keyed;
        Ok(())
    }
}

impl Ptt for Port {
    fn key(&mut self) -> Result<()> {
        self.set(true)
    }

    fn unkey(&mut self) -> Result<()> {
        self.set(false)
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
