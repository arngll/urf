// SPDX-License-Identifier: ISC

//! The task that owns the igate.  It passes the igate the UI frames that
//! packetd reports, carries out the resulting actions, ticks the igate once
//! a second, and replies to requests from the handle.

use std::time::Duration;

use anyhow::Context;
use aprsd::igate::{Action, Igate};
use aprsd_client::{Hop, Path};
use bytes::Bytes;
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;
use tonic::transport::Channel;
use urf::ax25;
use urf::ax25::wire::ClientPid;
use urf::monitor::wire::{Ax25Filter, Direction, Kind, Observed, Watch, Watched};
use urf::monitor::{self, Frame};
use urf::packet;
use urf::packet::calls::{Ax25, Bind};
use urf::port;
use urf::station::Id;
use weather_api::weather_client::WeatherClient;

use crate::handle::{COMMANDS, Command, Handle};

const WEATHER_WAIT: Duration = Duration::from_secs(10);

pub(crate) async fn spawn(
    igate: Igate,
    packet: packet::Handle,
    aprs_is_tx: Option<mpsc::Sender<Bytes>>,
    weather: Option<WeatherClient<Channel>>,
    killed: Option<std::path::PathBuf>,
    cancel: CancellationToken,
) -> anyhow::Result<Handle> {
    let (tx, rx) = mpsc::channel(COMMANDS);
    let handle = Handle::new(tx.clone(), killed);
    let id = source(&igate)?;
    let dst = destination(&igate)?;
    let ports = igate.config().ports.clone();
    if !ports.is_empty() {
        let name = ax25::wire::Name::new(id.into(), ports.clone());
        let endpoint = packet
            .bind::<Ax25>(Bind { name, backlog: None, answer_time: None })
            .await
            .with_context(|| format!("binding {id}"))?;
        let monitor = packet.monitor(watch(ports)).await.context("watching for APRS frames")?;
        crate::heard::spawn(monitor, endpoint, handle.clone(), cancel.clone());
    }
    let outlets = Outlets { id, dst, packet, aprs_is_tx, weather, mailbox: tx };
    tokio::spawn(run(igate, outlets, rx, cancel));
    Ok(handle)
}

fn watch(ports: Vec<port::Name>) -> Watch {
    Watch {
        watched: Watched::Frames,
        ports,
        directions: vec![Direction::Received],
        ax25: Some(Ax25Filter {
            pids: vec![ClientPid::TEXT.into()],
            kinds: vec![Kind::Ui],
            ..Ax25Filter::default()
        }),
        arngll: None,
    }
}

fn source(igate: &Igate) -> anyhow::Result<Id> {
    igate.config().id.parse::<Id>().context("the APRS address")
}

fn destination(igate: &Igate) -> anyhow::Result<Id> {
    let dst = &igate.config().dest;
    dst.parse::<Id>().with_context(|| format!("the APRS destination {dst}"))
}

struct Outlets {
    id: Id,
    dst: Id,
    packet: packet::Handle,
    aprs_is_tx: Option<mpsc::Sender<Bytes>>,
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

fn hear(igate: &mut Igate, observed: &Observed) -> Vec<Action> {
    let monitor::wire::Frame::Ax25(seen) = &observed.frame else {
        return Vec::new();
    };
    let Frame { src, dst, via, info, .. } = &seen.frame;
    let path = via.iter().map(|hop| Hop { call: hop.id.to_string(), repeated: hop.repeated });
    igate.process_rf_frame(
        &src.to_string(),
        &dst.to_string(),
        &Path(path.collect()),
        info,
        &observed.port,
        seconds(observed.at),
    )
}

async fn dispatch(actions: Vec<Action>, outlets: &mut Outlets) {
    let Outlets { id, dst, packet, aprs_is_tx, weather, mailbox } = outlets;
    for action in actions {
        match action {
            Action::SendToIs { line } => {
                if let Some(tx) = aprs_is_tx
                    && tx.try_send(line).is_err()
                {
                    tracing::warn!("APRS-IS: channel full, line dropped");
                }
            }
            Action::TransmitRf { port, via, info } => {
                let beacon = ax25::wire::Send {
                    port,
                    source: *id,
                    destination: *dst,
                    via,
                    pid: ClientPid::TEXT,
                    info: info.into(),
                    mode: None,
                };
                if let Err(e) = packet.send(beacon).await {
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
                    let _ = reply.send(igate.queue_message(&addressee, text, unix_now()));
                }
                Command::KillObject { name, reply } => {
                    let killed = igate.kill_object(&name, unix_now());
                    let _ = reply.send(killed.is_some());
                    dispatch(killed.unwrap_or_default(), &mut outlets).await;
                }
                Command::Weather { report, wanted } => {
                    let actions = igate.weather(&report, wanted, unix_now());
                    dispatch(actions, &mut outlets).await;
                }
                Command::Fix(fix) => igate.fix(fix),
                Command::IsLine(line) => {
                    let actions = igate.process_is_packet(&line, unix_now());
                    dispatch(actions, &mut outlets).await;
                }
                Command::Heard(observed) => {
                    let actions = hear(&mut igate, &observed);
                    dispatch(actions, &mut outlets).await;
                }
            },

            _ = tick.tick() => {
                let actions = igate.tick(unix_now());
                dispatch(actions, &mut outlets).await;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use urf::monitor::wire::{Ax25Filter, Direction, How, Kind, Observed, Seen, Watch, Watched};
    use urf::monitor::{self, Frame, Hop};
    use urf::port;
    use urf_protocol::ax25::{ControlField, Pid, Poll, PollFinal, UnnumberedKind};

    use super::WeatherClient;
    use crate::handle::{Command, Handle};

    fn id(text: &str) -> urf::station::Id {
        text.parse().unwrap()
    }

    #[test]
    fn the_address_it_transmits_from_is_a_station_or_the_task_does_not_start() {
        let with = |id: &str| {
            let config = aprsd::config::AprsConfig { id: id.to_owned(), ..Default::default() };
            super::source(&aprsd::igate::Igate::new(config)).map_err(|e| format!("{e:#}"))
        };
        assert_eq!(with("N7LEM-10"), Ok(id("N7LEM-10")));
        assert_eq!(
            with("N7LEM-99"),
            Err("the APRS address: SSID out of range (0-15): 99".to_owned())
        );
    }

    #[test]
    fn the_destination_is_a_station_or_the_task_does_not_start() {
        let with = |dst: &str| {
            let config = aprsd::config::AprsConfig { dest: dst.to_owned(), ..Default::default() };
            super::destination(&aprsd::igate::Igate::new(config)).map_err(|e| format!("{e:#}"))
        };
        assert_eq!(with("APBPQR"), Ok(id("APBPQR")));
        assert_eq!(
            with("APRS-99"),
            Err("the APRS destination APRS-99: SSID out of range (0-15): 99".to_owned())
        );
    }

    #[test]
    fn the_task_watches_for_the_ui_frames_of_pid_f0_heard_on_its_ports() {
        let ports = vec!["vhf0".parse::<port::Name>().unwrap()];
        assert_eq!(
            super::watch(ports.clone()),
            Watch {
                watched: Watched::Frames,
                ports,
                directions: vec![Direction::Received],
                ax25: Some(Ax25Filter {
                    sources: vec![],
                    destinations: vec![],
                    pids: vec![0xF0],
                    kinds: vec![Kind::Ui],
                }),
                arngll: None,
            }
        );
    }

    #[test]
    fn a_frame_heard_through_a_digipeater_is_gated_with_its_star() {
        let config = aprsd::config::AprsConfig {
            id: "N0CALL-5".to_owned(),
            ports: vec!["vhf0".parse::<urf::port::Name>().unwrap()],
            ..Default::default()
        };
        let mut igate = aprsd::igate::Igate::new(config);
        let hop = |call, repeated| Hop { id: id(call), repeated };
        let frame = Frame {
            src: id("W1AW"),
            dst: id("APRS"),
            via: vec![hop("N7LEM-1", true), hop("WIDE1", true), hop("WIDE2-1", false)],
            control: ControlField::U {
                kind: UnnumberedKind::Ui,
                poll_final: PollFinal::Poll(Poll::NoPoll),
            },
            pid: Some(Pid::NoLayer3),
            info: b">on the air".to_vec().into(),
        };
        let heard = Observed {
            port: "vhf0".parse::<port::Name>().unwrap(),
            at: jiff::Timestamp::UNIX_EPOCH,
            how: How::Received(None),
            octets: bytes::Bytes::new(),
            frame: monitor::wire::Frame::Ax25(Seen { frame, modulus_known: false }),
        };
        assert_eq!(
            format!("{:?}", super::hear(&mut igate, &heard)),
            r#"[SendToIs { line: b"W1AW>APRS,N7LEM-1,WIDE1*,WIDE2-1,qAR,N0CALL-5:>on the air" }]"#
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
        let directory = tempfile::tempdir().unwrap();
        let socket = directory.path().join("weather.sock");
        let listener = tokio::net::UnixListener::bind(&socket).unwrap();
        let now = weather_api::Report { temperature_c: Some(0.0), ..Default::default() };
        tokio::spawn(
            tonic::transport::Server::builder()
                .add_service(weather_api::weather_server::WeatherServer::new(Conditions(now)))
                .serve_with_incoming(tokio_stream::wrappers::UnixListenerStream::new(listener)),
        );
        let channel = urf::dial::dial_lazy(&urf::dial::Address::Unix(socket));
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

    async fn client_of(
        tx: tokio::sync::mpsc::Sender<Command>,
    ) -> aprs_api::aprs_client::AprsClient<tonic::transport::Channel> {
        let directory = tempfile::tempdir().unwrap();
        let socket = directory.path().join("aprs.sock");
        let listener = tokio::net::UnixListener::bind(&socket).unwrap();
        tokio::spawn(
            tonic::transport::Server::builder()
                .add_service(crate::serve::Service::server(Handle::new(tx, None)))
                .serve_with_incoming(tokio_stream::wrappers::UnixListenerStream::new(listener)),
        );
        let channel = urf::dial::dial(&urf::dial::Address::Unix(socket)).await.unwrap();
        aprs_api::aprs_client::AprsClient::new(channel)
    }

    #[tokio::test]
    async fn a_message_to_a_receive_only_station_is_refused_through_the_service() {
        let (tx, mut commands) = tokio::sync::mpsc::channel(1);
        tokio::spawn(async move {
            while let Some(command) = commands.recv().await {
                if let Command::SendMessage { reply, .. } = command {
                    let _ = reply.send(Err(aprsd::igate::ReceiveOnly));
                }
            }
        });
        let message = aprs_api::SendMessageRequest { addressee: "W1AW".into(), text: "hi".into() };
        let status = client_of(tx).await.send_message(message).await.unwrap_err();
        assert_eq!(
            (status.code(), status.message()),
            (tonic::Code::FailedPrecondition, "aprsd is configured to receive only")
        );
    }

    #[tokio::test]
    async fn a_text_that_cannot_be_an_aprs_message_is_refused_through_the_service() {
        let (tx, mut commands) = tokio::sync::mpsc::channel(1);
        let mut client = client_of(tx).await;
        let message =
            aprs_api::SendMessageRequest { addressee: "W1AW".into(), text: "a {brace".into() };
        let status = client.send_message(message).await.unwrap_err();
        assert_eq!(
            (status.code(), status.message()),
            (tonic::Code::InvalidArgument, "an APRS message cannot contain a {")
        );
        assert!(commands.try_recv().is_err());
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
        let mut client = client_of(tx).await;
        let killed = client.kill_object(aprs_api::KillObjectRequest { name: "LEMFEST".into() });
        assert_eq!(killed.await.unwrap().into_inner(), aprs_api::KillObjectReply { killed: true });
        for unknown in [&b"NOSUCH"[..], b"F\xCATE"] {
            let killed = client.kill_object(aprs_api::KillObjectRequest { name: unknown.into() });
            let reply = killed.await.unwrap().into_inner();
            assert_eq!(reply, aprs_api::KillObjectReply { killed: false });
        }
    }
}
