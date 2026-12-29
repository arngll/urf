// SPDX-License-Identifier: ISC

use crossbeam_channel::Sender;

use crate::port::Leaving;

#[derive(Debug)]
pub(crate) enum Report {
    MasterSpeaks,
    Turn(Turn),
    MasterGone,
}

#[derive(Debug, Clone, Default)]
pub(crate) struct Turn {
    pub(crate) answer: Vec<Leaving>,
    pub(crate) data: Vec<Leaving>,
}

impl Turn {
    pub(crate) fn is_empty(&self) -> bool {
        self.answer.is_empty() && self.data.is_empty()
    }
}

pub(crate) struct Master {
    port: Sender<Report>,
}

impl Master {
    pub(crate) fn speaks(port: Sender<Report>) -> Self {
        let _ = port.send(Report::MasterSpeaks);
        Self { port }
    }

    pub(crate) fn gives(&self, turn: Turn) {
        let _ = self.port.send(Report::Turn(turn));
    }
}

impl Drop for Master {
    fn drop(&mut self) {
        let _ = self.port.send(Report::MasterGone);
    }
}

#[derive(Debug, Clone)]
pub(crate) struct Departure {
    pub(crate) leaving: Leaving,
    pub(crate) skip_persistence: bool,
}

impl Departure {
    fn by_carrier_sense(leaving: Leaving) -> Self {
        Self { leaving, skip_persistence: false }
    }

    fn in_turn(leaving: Leaving) -> Self {
        Self { leaving, skip_persistence: true }
    }
}

#[derive(Debug, Clone, Default)]
pub(crate) struct Sending {
    links_under_a_master: usize,
    held: Vec<Leaving>,
}

impl Sending {
    pub(crate) fn goes_in_turns(&self) -> bool {
        self.links_under_a_master > 0
    }

    pub(crate) fn is_holding(&self) -> bool {
        !self.held.is_empty()
    }

    pub(crate) fn hand_over(&mut self, leaving: Leaving) -> Option<Departure> {
        if self.goes_in_turns() {
            self.held.push(leaving);
            return None;
        }
        Some(Departure::by_carrier_sense(leaving))
    }

    pub(crate) fn hear(&mut self, report: Report) -> Vec<Departure> {
        match report {
            Report::MasterSpeaks => {
                self.links_under_a_master += 1;
                Vec::new()
            }
            Report::Turn(Turn { answer, data }) => {
                let held = std::mem::take(&mut self.held);
                [answer, held, data].into_iter().flatten().map(Departure::in_turn).collect()
            }
            Report::MasterGone => {
                self.links_under_a_master -= 1;
                if self.goes_in_turns() {
                    return Vec::new();
                }
                self.held.drain(..).map(Departure::by_carrier_sense).collect()
            }
        }
    }
}

#[cfg(test)]
mod tests;
