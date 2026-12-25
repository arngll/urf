// SPDX-License-Identifier: ISC

use std::sync::{Mutex, MutexGuard, Once, PoisonError};

struct Warnings(Mutex<Vec<String>>);

static WARNINGS: Warnings = Warnings(Mutex::new(Vec::new()));

impl Warnings {
    fn kept(&self) -> MutexGuard<'_, Vec<String>> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

impl log::Log for Warnings {
    fn enabled(&self, metadata: &log::Metadata<'_>) -> bool {
        metadata.level() == log::Level::Warn
    }

    fn log(&self, record: &log::Record<'_>) {
        if self.enabled(record.metadata()) {
            self.kept().push(record.args().to_string());
        }
    }

    fn flush(&self) {}
}

pub fn keep_warnings() {
    static KEEPING: Once = Once::new();
    KEEPING.call_once(|| {
        log::set_logger(&WARNINGS).expect("no other logger is set");
        log::set_max_level(log::LevelFilter::Warn);
    });
}

pub fn warnings_about(caller: &str) -> Vec<String> {
    WARNINGS.kept().iter().filter(|warning| warning.contains(caller)).cloned().collect()
}
