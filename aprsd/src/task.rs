// SPDX-License-Identifier: ISC

//! The APRS task: the engine, owned by one task that hears the UI
//! frames the session interface reports, transmits what the engine
//! answers, ticks it once a second, and answers the handle's
//! questions.

use std::time::Duration;

use anyhow::Context;
use aprsd::engine::{Action, Engine};
use packet_api::packet_client::PacketClient;
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;
use tonic::transport::Channel;
use urf::types::station::Id;
use weather_api::weather_client::WeatherClient;

use crate::handle::{COMMANDS, Command, Handle};

const WEATHER_WAIT: Duration = Duration::from_secs(10);

/// Run the engine on `sessions`, hearing on the ports the engine is
/// configured for.
pub(crate) fn spawn(
    engine: Engine,
    sessions: PacketClient<Channel>,
    aprs_is_tx: Option<mpsc::Sender<String>>,
    weather: Option<WeatherClient<Channel>>,
    killed: Option<std::path::PathBuf>,
    cancel: CancellationToken,
) -> Handle {
    let (tx, rx) = mpsc::channel(COMMANDS);
    let handle = Handle::new(tx.clone(), killed);
    let request = packet_api::RecvMsgRequest {
        protocols: vec![packet_api::Datagram::Ax25Ui as i32],
        ports: engine.config().ports.clone(),
    };
    let backoff =
        urf::retry::Backoff::doubling(crate::heard::FIRST_RETRY, crate::heard::LONGEST_RETRY);
    crate::heard::spawn(sessions.clone(), request, handle.clone(), backoff, cancel.clone());
    let outlets = Outlets { sessions, aprs_is_tx, weather, mailbox: tx };
    tokio::spawn(run(engine, outlets, rx, cancel));
    handle
}

struct Outlets {
    sessions: PacketClient<Channel>,
    aprs_is_tx: Option<mpsc::Sender<String>>,
    weather: Option<WeatherClient<Channel>>,
    mailbox: mpsc::Sender<Command>,
}

async fn ask_weather(
    mut server: WeatherClient<Channel>,
    wanted: aprsd::engine::WeatherFor,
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
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default().as_secs()
}

/// A callsign as the engine keeps it, `CALL` or `CALL-SSID`, as the
/// session interface addresses it; none for text that is neither.
fn wire(id: &str) -> Option<packet_api::Station> {
    urf::types::station::Id::parse(id).ok().map(packet_api::Station::from)
}

fn stations(ax25: &packet_api::Ax25Datagram) -> anyhow::Result<(String, String, Vec<String>)> {
    let shown = |station: &packet_api::Station| Id::try_from(station).map(|id| id.to_string());
    let src = ax25.src.as_ref().context("an AX.25 datagram with no source")?;
    let dst = ax25.dst.as_ref().context("an AX.25 datagram with no destination")?;
    Ok((shown(src)?, shown(dst)?, ax25.via.iter().map(shown).collect::<Result<_, _>>()?))
}

fn hear(engine: &mut Engine, message: packet_api::Message) -> Vec<Action> {
    let Some(packet_api::message::Addressing::Ax25(ax25)) = message.addressing else {
        return Vec::new();
    };
    if ax25.pid.unwrap_or(0xF0) != 0xF0 {
        return Vec::new();
    }
    let (src, dst, path) = match stations(&ax25) {
        Ok(stations) => stations,
        Err(e) => {
            tracing::warn!("APRS RF: a frame heard on {}: {e}", message.port);
            return Vec::new();
        }
    };
    let when = u64::try_from(message.at_unix_ms.div_euclid(1000)).unwrap_or_default();
    engine.process_rf_frame(&src, &dst, &path, &message.payload, &message.port, when)
}

async fn dispatch(actions: Vec<Action>, src: &str, dst: &str, outlets: &mut Outlets) {
    let Outlets { sessions, aprs_is_tx, weather, mailbox } = outlets;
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
                let (Some(src), Some(dst)) = (wire(src), wire(dst)) else {
                    tracing::warn!("APRS RF: {src:?} or {dst:?} is not a station");
                    continue;
                };
                let request = packet_api::SendMsgRequest {
                    port,
                    addressing: Some(packet_api::send_msg_request::Addressing::Ax25(
                        packet_api::Ax25Datagram {
                            src: Some(src),
                            dst: Some(dst),
                            via: Vec::new(),
                            pid: Some(0xF0),
                        },
                    )),
                    payload: info,
                    ack: None,
                };
                if let Err(e) = sessions.send_msg(request).await {
                    tracing::debug!("APRS RF transmit failed: {}", e.message());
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
    mut engine: Engine,
    mut outlets: Outlets,
    mut commands: mpsc::Receiver<Command>,
    cancel: CancellationToken,
) {
    let mut tick = tokio::time::interval(Duration::from_secs(1));
    tick.tick().await;

    loop {
        let (src, dst) = (engine.config().id.clone(), engine.config().dst.clone());
        tokio::select! {
            biased;

            _ = cancel.cancelled() => break,

            Some(command) = commands.recv() => match command {
                Command::Stations { reply } => {
                    let _ = reply.send(engine.stations.all_stations().into_iter().cloned().collect());
                }
                Command::Station { call, reply } => {
                    let _ = reply.send(engine.stations.get(&call).cloned());
                }
                Command::MessagesPending { reply } => {
                    let _ = reply.send(engine.messages.pending_count());
                }
                Command::SendMessage { addressee, text, reply } => {
                    let _ = reply.send(engine.queue_message(&addressee, &text, unix_now()));
                }
                Command::KillObject { name, reply } => {
                    let killed = engine.kill_object(&name, unix_now());
                    let _ = reply.send(killed.is_some());
                    dispatch(killed.unwrap_or_default(), &src, &dst, &mut outlets).await;
                }
                Command::Weather { report, wanted } => {
                    let actions = engine.weather(&report, wanted, unix_now());
                    dispatch(actions, &src, &dst, &mut outlets).await;
                }
                Command::Fix(fix) => engine.fix(fix),
                Command::IsLine(line) => {
                    let actions = engine.process_is_packet(&line, unix_now());
                    dispatch(actions, &src, &dst, &mut outlets).await;
                }
                Command::Heard(message) => {
                    let actions = hear(&mut engine, message);
                    dispatch(actions, &src, &dst, &mut outlets).await;
                }
            },

            _ = tick.tick() => {
                let actions = engine.tick(unix_now());
                dispatch(actions, &src, &dst, &mut outlets).await;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::WeatherClient;
    use super::{stations, wire};
    use crate::handle::{Command, Handle};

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
        let channel = urf::dial::dial_lazy(&format!("http://{at}")).unwrap();
        let (mailbox, mut commands) = tokio::sync::mpsc::channel(1);
        super::ask_weather(WeatherClient::new(channel), aprsd::engine::WeatherFor::Query, mailbox)
            .await;
        let Some(Command::Weather { report, wanted }) = commands.recv().await else {
            panic!("no report");
        };
        assert_eq!(
            (report, wanted),
            (
                aprsd::types::WeatherReport { temperature: Some(32), ..Default::default() },
                aprsd::engine::WeatherFor::Query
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
        let mut client = aprs_api::aprs_client::AprsClient::new(
            urf::dial::dial_lazy(&format!("http://{at}")).unwrap(),
        );
        let killed = client.kill_object(aprs_api::KillObjectRequest { name: "LEMFEST".into() });
        assert_eq!(killed.await.unwrap().into_inner(), aprs_api::KillObjectReply { killed: true });
        let killed = client.kill_object(aprs_api::KillObjectRequest { name: "NOSUCH".into() });
        assert_eq!(killed.await.unwrap().into_inner(), aprs_api::KillObjectReply { killed: false });
    }

    #[test]
    fn a_callsign_with_or_without_an_ssid_is_a_station_and_other_text_is_not() {
        assert_eq!(wire("N7LEM"), Some(packet_api::Station { callsign: "N7LEM".into(), ssid: 0 }));
        assert_eq!(
            wire("N7LEM-9"),
            Some(packet_api::Station { callsign: "N7LEM".into(), ssid: 9 })
        );
        assert_eq!(
            wire("n7lem-9"),
            Some(packet_api::Station { callsign: "N7LEM".into(), ssid: 9 })
        );
        for text in ["", "N7LEM-16", "TOOLONG1", "WIDE1-1-1"] {
            assert_eq!(wire(text), None, "{text}");
        }
    }

    #[test]
    fn a_heard_frame_names_its_stations_and_one_that_is_not_a_station_is_an_error() {
        let station =
            |callsign: &str, ssid| packet_api::Station { callsign: callsign.into(), ssid };
        let ax25 = |src, via| packet_api::Ax25Datagram {
            src,
            dst: Some(station("APRS", 0)),
            via,
            pid: Some(0xF0),
        };
        assert_eq!(
            stations(&ax25(Some(station("N7LEM", 9)), vec![station("WIDE1", 1)])).unwrap(),
            ("N7LEM-9".to_owned(), "APRS".to_owned(), vec!["WIDE1-1".to_owned()])
        );
        assert_eq!(
            stations(&ax25(Some(station("N7LEM", 16)), vec![])).unwrap_err().to_string(),
            "SSID 16 is out of range (0-15)"
        );
        assert_eq!(
            stations(&ax25(None, vec![])).unwrap_err().to_string(),
            "an AX.25 datagram with no source"
        );
    }
}
