// SPDX-License-Identifier: ISC

use urf::wire::monitor::{Event, Watch};

use super::*;
use crate::monitor;
use crate::subscribers::Told;

fn event(told: Told<monitor::Event>) -> Event {
    match told {
        Told::Item(monitor::Event::Frame(passed)) => Event::Observed(Box::new(passed.observed)),
        Told::Item(monitor::Event::Heard(_, heard)) => Event::Heard(heard),
        Told::Lost(count) => Event::Dropped(count),
    }
}

impl Service {
    pub(super) fn watch(
        &self,
        contact: Contact,
        watch: Watch,
    ) -> Result<Events<v1::MonitorEvent>, Status> {
        let Watch { watched, ports, directions, ax25, arngll } = watch;
        let ports = ports
            .iter()
            .enumerate()
            .map(|(at, name)| self.port_named(name, &format!("ports[{at}]")))
            .collect::<Result<Vec<_>, _>>()?;
        let ports = Ports::named(ports);
        let filter = monitor::Filter { watched, ports, directions, ax25, arngll };
        let watching = self.0.switch.monitor().subscribe(filter);
        let events = stream::unfold(watching, |mut watching| async move {
            let told = watching.recv().await?;
            Some((Ok(event(told)), watching))
        });
        let ended = contact.stream();
        Ok(followed(contact, ended, Box::pin(events)))
    }
}
