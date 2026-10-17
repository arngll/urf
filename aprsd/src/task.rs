// SPDX-License-Identifier: ISC

//! The APRS task: the igate, owned by one task that hears the UI
//! frames the session interface reports, transmits what the igate
//! answers, ticks it once a second, and answers the handle's
//! questions.

use std::collections::BTreeMap;
use std::time::Duration;

use anyhow::Context;
use aprsd::igate::{Action, Igate};
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;
use tonic::transport::Channel;
use urf::types::aprs::{Hop, Path};
use urf::types::station::Id;
use weather_api::weather_client::WeatherClient;

use crate::handle::{COMMANDS, Command, Handle};

const WEATHER_WAIT: Duration = Duration::from_secs(10);

pub(crate) async fn spawn(
    igate: Igate,
    packet: urf::packet::Handle,
    aprs_is_tx: Option<mpsc::Sender<String>>,
    weather: Option<WeatherClient<Channel>>,
    killed: Option<std::path::PathBuf>,
    cancel: CancellationToken,
) -> anyhow::Result<Handle> {
    let (tx, rx) = mpsc::channel(COMMANDS);
    let handle = Handle::new(tx.clone(), killed);
    let id = Id::parse(&igate.config().id).context("the APRS callsign")?;
    let mut senders = BTreeMap::new();
    for name in &igate.config().ports {
        let port = urf::types::port::Name::parse(name).context("an APRS port")?;
        let bind = packet
            .bind(port, urf::packet::Bound::Ax25 { address: id, pids: vec![PID] })
            .await
            .with_context(|| format!("binding {id} on {name}"))?;
        senders.insert(name.clone(), bind.sender());
        crate::heard::spawn(bind, handle.clone(), cancel.clone());
    }
    let outlets = Outlets { senders, aprs_is_tx, weather, mailbox: tx };
    tokio::spawn(run(igate, outlets, rx, cancel));
    Ok(handle)
}

const PID: u8 = 0xF0;

struct Outlets {
    senders: BTreeMap<String, urf::packet::Sender>,
    aprs_is_tx: Option<mpsc::Sender<String>>,
    weather: Option<WeatherClient<Channel>>,
    mailbox: mpsc::Sender<Command>,
}

async fn ask_weather(
    mut server: WeatherClient<Channel>,
    wanted: aprsd::igate::WeatherFor,
    mailbox: mpsc::Sender<Command>,
) {
    match tokio::time::timeout(WEATHER_WAIT, server.current(weather_api::CurrentRequest {})).await {
        Ok(Ok(reply)) => {
            let report = aprsd::weather::report_of(&reply.into_inner());
            let _ = mailbox.send(Command::Weather { report, wanted }).await;
        }
        Ok(Err(e)) => tracing::warn!("APRS weather: the server refused: {}", e.message()),
        Err(_) => tracing::warn!("APRS weather: the server did not answer"),
    }
}

fn unix_now() -> u64 {
    seconds(jiff::Timestamp::now())
}

fn seconds(at: jiff::Timestamp) -> u64 {
    u64::try_from(at.as_second()).unwrap_or_default()
}

fn hear(igate: &mut Igate, received: urf::packet::Received) -> Vec<Action> {
    let urf::packet::Received::Ui { port, at, ui } = received else {
        return Vec::new();
    };
    if ui.pid != PID {
        return Vec::new();
    }
    let path =
        ui.via.iter().map(|(hop, repeated)| Hop { call: hop.to_string(), repeated: *repeated });
    let path = Path(path.collect());
    let when = at.map_or_else(unix_now, seconds);
    igate.process_rf_frame(
        &ui.source.to_string(),
        &ui.destination.to_string(),
        &path,
        &ui.info,
        port.as_ref(),
        when,
    )
}

async fn dispatch(actions: Vec<Action>, dst: &str, outlets: &mut Outlets) {
    let Outlets { senders, aprs_is_tx, weather, mailbox } = outlets;
    for action in actions {
        match action {
            Action::SendToIs { line } => {
                if let Some(tx) = aprs_is_tx
                    && tx.try_send(line).is_err()
                {
                    tracing::warn!("APRS-IS: channel full, line dropped");
                }
            }
            Action::TransmitRf { port, info } => {
                let Ok(dst) = Id::parse(dst) else {
                    tracing::warn!("APRS RF: {dst:?} is not a station");
                    continue;
                };
                let Some(sender) = senders.get(&port) else {
                    tracing::warn!("APRS RF: no bind on {port}");
                    continue;
                };
                let pid = urf::packet::ClientPid::try_from(u32::from(PID));
                if let Ok(pid) = pid
                    && let Err(e) = sender.send_ui(dst, &[], pid, info.into()).await
                {
                    tracing::debug!("APRS RF transmit failed: {e}");
                }
            }
            Action::MessageDelivered { msg_no } => {
                tracing::debug!("APRS message {msg_no} delivered")
            }
            Action::MessageTimedOut { msg_no } => tracing::info!("APRS message {msg_no} timed out"),
            Action::AskWeather(wanted) => {
                if let Some(server) = weather {
                    tokio::spawn(ask_weather(server.clone(), wanted, mailbox.clone()));
                }
            }
        }
    }
}

async fn run(
    mut igate: Igate,
    mut outlets: Outlets,
    mut commands: mpsc::Receiver<Command>,
    cancel: CancellationToken,
) {
    let mut tick = tokio::time::interval(Duration::from_secs(1));
    tick.tick().await;

    loop {
        let dst = igate.config().dst.clone();
        tokio::select! {
            biased;

            _ = cancel.cancelled() => break,

            Some(command) = commands.recv() => match command {
                Command::Stations { reply } => {
                    let _ = reply.send(igate.stations.all_stations().into_iter().cloned().collect());
                }
                Command::Station { call, reply } => {
                    let _ = reply.send(igate.stations.get(&call).cloned());
                }
                Command::MessagesPending { reply } => {
                    let _ = reply.send(igate.messages.pending_count());
                }
                Command::SendMessage { addressee, text, reply } => {
                    let _ = reply.send(igate.queue_message(&addressee, &text, unix_now()));
                }
                Command::KillObject { name, reply } => {
                    let killed = igate.kill_object(&name, unix_now());
                    let _ = reply.send(killed.is_some());
                    dispatch(killed.unwrap_or_default(), &dst, &mut outlets).await;
                }
                Command::Weather { report, wanted } => {
                    let actions = igate.weather(&report, wanted, unix_now());
                    dispatch(actions, &dst, &mut outlets).await;
                }
                Command::Fix(fix) => igate.fix(fix),
                Command::IsLine(line) => {
                    let actions = igate.process_is_packet(&line, unix_now());
                    dispatch(actions, &dst, &mut outlets).await;
                }
                Command::Heard(message) => {
                    let actions = hear(&mut igate, message);
                    dispatch(actions, &dst, &mut outlets).await;
                }
            },

            _ = tick.tick() => {
                let actions = igate.tick(unix_now());
                dispatch(actions, &dst, &mut outlets).await;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::WeatherClient;
    use crate::handle::{Command, Handle};

    fn id(text: &str) -> urf::types::station::Id {
        urf::types::station::Id::parse(text).unwrap()
    }

    #[test]
    fn the_destination_is_a_station_or_the_task_does_not_start() {
        let with = |dst: &str| {
            let config = aprsd::config::Config { dst: dst.to_owned(), ..Default::default() };
            super::destination(&aprsd::igate::Igate::new(config)).map_err(|e| format!("{e:#}"))
        };
        assert_eq!(with("APBPQR"), Ok(id("APBPQR")));
        assert_eq!(
            with("APRS-99"),
            Err("the APRS destination APRS-99: SSID out of range (0-15): 99".to_owned())
        );
    }

    #[test]
    fn a_frame_heard_through_a_digipeater_is_gated_with_its_star() {
        let config = aprsd::config::Config {
            id: "N0CALL-5".to_owned(),
            ports: vec!["vhf0".to_owned()],
            ..Default::default()
        };
        let mut igate = aprsd::igate::Igate::new(config);
        let ui = urf::packet::Ui {
            source: id("W1AW"),
            destination: id("APRS"),
            via: vec![(id("N7LEM-1"), true), (id("WIDE1"), true), (id("WIDE2-1"), false)],
            pid: super::PID,
            info: b">on the air".to_vec().into(),
        };
        let port = urf::types::port::Name::parse("vhf0").unwrap();
        let heard = urf::packet::Received::Ui { port, at: None, ui };
        assert_eq!(
            format!("{:?}", super::hear(&mut igate, heard)),
            r#"[SendToIs { line: "W1AW>APRS,N7LEM-1,WIDE1*,WIDE2-1,qAR,N0CALL-5:>on the air" }]"#
        );
    }

    struct Conditions(weather_api::Report);

    #[tonic::async_trait]
    impl weather_api::weather_server::Weather for Conditions {
        async fn current(
            &self,
            _: tonic::Request<weather_api::CurrentRequest>,
        ) -> Result<tonic::Response<weather_api::Report>, tonic::Status> {
            Ok(tonic::Response::new(self.0))
        }
    }

    #[tokio::test]
    async fn the_weather_server_is_asked_for_the_report() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let at = listener.local_addr().unwrap();
        let now = weather_api::Report { temperature_c: Some(0.0), ..Default::default() };
        tokio::spawn(
            tonic::transport::Server::builder()
                .add_service(weather_api::weather_server::WeatherServer::new(Conditions(now)))
                .serve_with_incoming(tokio_stream::wrappers::TcpListenerStream::new(listener)),
        );
        let channel = urf::dial::dial_lazy(&at.into());
        let (mailbox, mut commands) = tokio::sync::mpsc::channel(1);
        super::ask_weather(WeatherClient::new(channel), aprsd::igate::WeatherFor::Query, mailbox)
            .await;
        let Some(Command::Weather { report, wanted }) = commands.recv().await else {
            panic!("no report");
        };
        assert_eq!(
            (report, wanted),
            (
                aprsd::types::WeatherReport { temperature: Some(32), ..Default::default() },
                aprsd::igate::WeatherFor::Query
            )
        );
    }

    #[tokio::test]
    async fn an_object_is_killed_through_the_service() {
        let (tx, mut commands) = tokio::sync::mpsc::channel(1);
        tokio::spawn(async move {
            while let Some(command) = commands.recv().await {
                if let Command::KillObject { name, reply } = command {
                    let _ = reply.send(name == "LEMFEST");
                }
            }
        });
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let at = listener.local_addr().unwrap();
        tokio::spawn(
            tonic::transport::Server::builder()
                .add_service(crate::serve::Service::server(Handle::new(tx, None)))
                .serve_with_incoming(tokio_stream::wrappers::TcpListenerStream::new(listener)),
        );
        let mut client = aprs_api::aprs_client::AprsClient::new(urf::dial::dial_lazy(&at.into()));
        let killed = client.kill_object(aprs_api::KillObjectRequest { name: "LEMFEST".into() });
        assert_eq!(killed.await.unwrap().into_inner(), aprs_api::KillObjectReply { killed: true });
        let killed = client.kill_object(aprs_api::KillObjectRequest { name: "NOSUCH".into() });
        assert_eq!(killed.await.unwrap().into_inner(), aprs_api::KillObjectReply { killed: false });
    }
}
