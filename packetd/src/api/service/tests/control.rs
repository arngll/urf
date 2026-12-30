// SPDX-License-Identifier: ISC

use packet_api::v1::arngll::arngll_client::ArngllClient;
use packet_api::v1::ax25::ax25_client::Ax25Client;
use packet_api::v1::control_client::ControlClient;
use packet_api::v1::netrom::netrom_client::NetromClient;
use packet_api::v1::packet_client::PacketClient;
use packet_api::v1::rose::rose_client::RoseClient;
use packet_api::v1::station_client::StationClient;
use tonic::Code;
use tonic::transport::Channel;
use urf::dial;
use urf::netrom::wire::NeighborSettings;
use urf::packet::{Control, Handle};
use urf::station::wire::Step::{Taken, TakenBefore};
use urf::station::wire::{Info, Neighbor};

use super::client::soon;
use super::neighbors::direct;
use super::*;

fn waiting() -> Station {
    waiting_station_over(Some(Duration::from_secs(300)), true, false, |vhf| vhf, true)
}

fn waiting_without_a_client_socket() -> Station {
    waiting_station_over(None, false, false, |vhf| vhf, false)
}

impl Station {
    pub(super) async fn serves_clients(&self) -> Result<station_wire::Step, Status> {
        let reply = self.service.serve_clients(Request::new(v1::ServeClientsRequest {})).await?;
        Ok(reply.into_inner().into())
    }

    async fn starts_ports(&self) -> station_wire::Step {
        let request = Request::new(v1::StartPortsRequest {});
        self.service.start_ports(request).await.unwrap().into_inner().into()
    }

    async fn steps(&self) -> (bool, bool) {
        let reply = self.service.info(Request::new(v1::InfoRequest {})).await.unwrap();
        let info = Info::try_from(reply.into_inner()).unwrap();
        (info.brought_up.serves_clients, info.brought_up.ports_started)
    }

    fn clients(&self) -> dial::Address {
        dial::Address::Unix(self.dir.path().join(CLIENTS))
    }

    async fn control_channel(&self) -> Channel {
        dial::dial(&self.serve_control().await.into()).await.unwrap()
    }
}

fn code<T>(answer: Result<Response<T>, Status>) -> Code {
    answer.map_or_else(|refused| refused.code(), |_| Code::Ok)
}

#[tokio::test]
async fn the_control_socket_serves_control_and_station_and_no_other_service() {
    let at = waiting();
    let channel = at.control_channel().await;
    let mut control = ControlClient::new(channel.clone());
    assert_eq!(code(control.serve_clients(v1::ServeClientsRequest {}).await), Code::Ok);
    assert_eq!(code(control.start_ports(v1::StartPortsRequest {}).await), Code::Ok);
    let mut station = StationClient::new(channel.clone());
    assert_eq!(code(station.configuration(v1::ConfigurationRequest {}).await), Code::Ok);
    assert_eq!(code(station.neighbor_stat(v1::NeighborStatRequest {}).await), Code::Ok);
    assert_eq!(code(station.route_stat(v1::RouteStatRequest {}).await), Code::Ok);
    assert_eq!(code(station.info(v1::InfoRequest {}).await), Code::Ok);
    assert_eq!(code(station.ports(v1::PortsRequest {}).await), Code::Ok);
    assert_eq!(code(station.objects(v1::ObjectsRequest {}).await), Code::Ok);

    let mut packet = PacketClient::new(channel.clone());
    assert_eq!(code(packet.register(v1::RegisterRequest {}).await), Code::Unimplemented);
    let mut ax25 = Ax25Client::new(channel.clone());
    assert_eq!(code(ax25.listen(v1::ax25::ListenRequest::default()).await), Code::Unimplemented);
    let mut netrom = NetromClient::new(channel.clone());
    let listen = v1::netrom::ListenRequest::default();
    assert_eq!(code(netrom.listen(listen).await), Code::Unimplemented);
    let mut rose = RoseClient::new(channel.clone());
    assert_eq!(code(rose.listen(v1::rose::ListenRequest::default()).await), Code::Unimplemented);
    let mut arngll = ArngllClient::new(channel);
    let listen = v1::arngll::ListenRequest::default();
    assert_eq!(code(arngll.listen(listen).await), Code::Unimplemented);
}

#[tokio::test]
async fn the_client_socket_serves_every_service_but_control() {
    let at = waiting();
    assert_eq!(at.serves_clients().await.unwrap(), Taken);
    let channel = dial::dial(&at.clients()).await.unwrap();
    let mut packet = PacketClient::new(channel.clone());
    assert_eq!(code(packet.register(v1::RegisterRequest {}).await), Code::Ok);
    let mut station = StationClient::new(channel.clone());
    assert_eq!(code(station.info(v1::InfoRequest {}).await), Code::Ok);
    let unnamed = |answered: Option<Status>| reason(&answered.expect("it names no client"));
    let mut ax25 = Ax25Client::new(channel.clone());
    let refused = ax25.listen(v1::ax25::ListenRequest::default()).await.err();
    assert_eq!(unnamed(refused), ErrorReason::NotRegistered);
    let mut netrom = NetromClient::new(channel.clone());
    let refused = netrom.listen(v1::netrom::ListenRequest::default()).await.err();
    assert_eq!(unnamed(refused), ErrorReason::NotRegistered);
    let mut rose = RoseClient::new(channel.clone());
    let refused = rose.listen(v1::rose::ListenRequest::default()).await.err();
    assert_eq!(unnamed(refused), ErrorReason::NotRegistered);
    let mut arngll = ArngllClient::new(channel.clone());
    let refused = arngll.listen(v1::arngll::ListenRequest::default()).await.err();
    assert_eq!(unnamed(refused), ErrorReason::NotRegistered);

    let mut control = ControlClient::new(channel);
    let refused = [
        code(control.configure(v1::ConfigureRequest::default()).await),
        code(control.neighbor_add(v1::NeighborAddRequest::default()).await),
        code(control.neighbor_remove(v1::NeighborRemoveRequest::default()).await),
        code(control.route_add(v1::RouteAddRequest::default()).await),
        code(control.route_remove(v1::RouteRemoveRequest::default()).await),
        code(control.serve_clients(v1::ServeClientsRequest {}).await),
        code(control.start_ports(v1::StartPortsRequest {}).await),
        code(control.quiesce(v1::QuiesceRequest {}).await),
    ];
    assert_eq!(refused, [Code::Unimplemented; 8]);
    assert_eq!(at.steps().await, (true, false), "nothing it asked for was done");
}

#[tokio::test]
async fn each_step_is_taken_once_in_either_order_before_or_after_the_identity_is_set() {
    #[derive(Clone, Copy)]
    enum Step {
        Configure,
        ServeClients,
        StartPorts,
    }
    use Step::{Configure, ServeClients, StartPorts};
    let orders = [
        [Configure, ServeClients, StartPorts],
        [Configure, StartPorts, ServeClients],
        [ServeClients, Configure, StartPorts],
        [ServeClients, StartPorts, Configure],
        [StartPorts, Configure, ServeClients],
        [StartPorts, ServeClients, Configure],
    ];
    for order in orders {
        let station = waiting();
        let control = station.control().await;
        let (mut serves, mut started) = (false, false);
        for asked in order {
            match asked {
                Configure => {
                    let asked =
                        station_wire::Configure { identity: identity(), expected_generation: None };
                    assert_eq!(control.configure(asked).await.unwrap(), 1);
                }
                ServeClients => {
                    assert_eq!(control.serve_clients().await.unwrap(), Taken);
                    serves = true;
                }
                StartPorts => {
                    assert_eq!(control.start_ports().await.unwrap(), Taken);
                    started = true;
                }
            }
            let info = control.info().await.unwrap();
            assert_eq!(
                (info.brought_up.serves_clients, info.brought_up.ports_started),
                (serves, started)
            );
        }
        assert_eq!(control.serve_clients().await.unwrap(), TakenBefore);
        assert_eq!(control.start_ports().await.unwrap(), TakenBefore);
        let info = control.info().await.unwrap();
        assert_eq!((info.brought_up.serves_clients, info.brought_up.ports_started), (true, true));
        station.stack.shutdown();
    }
}

#[tokio::test]
async fn the_steps_outlive_the_connection_that_asked_for_them() {
    let station = waiting();
    let at = station.serve_control().await;
    let first = Control::over(dial::dial_lazy(&at.clone().into()));
    assert_eq!(first.serve_clients().await.unwrap(), Taken);
    assert_eq!(first.start_ports().await.unwrap(), Taken);
    drop(first);
    let second = Control::over(dial::dial_lazy(&at.into()));
    let info = second.info().await.unwrap();
    assert_eq!((info.brought_up.serves_clients, info.brought_up.ports_started), (true, true));
    assert_eq!(second.serve_clients().await.unwrap(), TakenBefore);
    assert_eq!(second.start_ports().await.unwrap(), TakenBefore);
}

#[tokio::test]
async fn a_client_connects_only_once_the_client_socket_is_served() {
    let station = waiting();
    drop(std::os::unix::net::UnixListener::bind(station.dir.path().join(CLIENTS)).unwrap());
    assert!(dial::dial(&station.clients()).await.is_err(), "the file is left from an earlier run");
    assert_eq!(station.serves_clients().await.unwrap(), Taken);
    let client = Handle::register(dial::dial_lazy(&station.clients())).await.unwrap();
    let mut endpoint = client.bind::<Ax25>(ax25("KZ2X-7")).await.unwrap();

    station.hears(&sabm("N7LEM", "KZ2X-7"));
    assert!(endpoint.next().now_or_never().is_none());
    assert_eq!(station.starts_ports().await, Taken);
    station.hears(&sabm("W1AW", "KZ2X-7"));
    let Some(urf::packet::Arrival::Ring(rung)) = soon(endpoint.next()).await else {
        panic!("a call heard once the ports are started rings");
    };
    assert_eq!(rung.caller().remote, id("W1AW"), "the one heard before is not kept");
}

#[tokio::test]
async fn a_station_whose_configuration_names_no_client_socket_serves_none() {
    let station = waiting_without_a_client_socket();
    for _ in 0..2 {
        let refused = station.serves_clients().await.unwrap_err();
        assert_eq!(reason(&refused), ErrorReason::NotConfigured);
        assert_eq!(refused.message(), "the configuration names no socket for clients");
    }
    assert_eq!(station.starts_ports().await, Taken);
    assert_eq!(station.steps().await, (false, true));
}

#[tokio::test]
async fn a_client_socket_that_cannot_be_bound_is_refused_with_the_systems_reason_until_it_can() {
    let mut station = waiting();
    let blocked = station.dir.path().join("blocked");
    std::fs::write(&blocked, b"").unwrap();
    let at = Listen::Unix(blocked.join(CLIENTS));
    let client = crate::config::Client { address: at.clone(), descriptors: None };
    let clients = ClientSocket::at(Some(client), HealthReporter::new());
    let (switch, stack) = (station.switch.clone(), Arc::clone(&station.stack));
    station.service =
        Service::start(switch, stack, Timers::elapsing(), clients, Channels::default()).unwrap();

    let refused = station.serves_clients().await.unwrap_err();
    assert_eq!(refused.code(), Code::FailedPrecondition);
    let why = format!("clients cannot be served at {at}: File exists (os error 17)");
    assert_eq!(refused.message(), why);
    assert_eq!(station.steps().await, (false, false));
    std::fs::remove_file(&blocked).unwrap();
    assert_eq!(station.serves_clients().await.unwrap(), Taken);
}

#[tokio::test]
async fn two_requests_to_serve_clients_at_once_serve_them_once() {
    let station = waiting();
    let (one, two) = tokio::join!(station.serves_clients(), station.serves_clients());
    let mut steps = [one.unwrap(), two.unwrap()];
    steps.sort_by_key(|step| *step == TakenBefore);
    assert_eq!(steps, [Taken, TakenBefore]);
}

#[tokio::test]
async fn nothing_is_sent_until_the_ports_are_started_and_kept_links_are_placed_then() {
    let station = waiting();
    let control = station.control().await;
    let configure = station_wire::Configure { identity: identity(), expected_generation: None };
    control.configure(configure).await.unwrap();
    let settings = NeighborSettings { quality: Some(Quality::new(200).unwrap()), inp3: None };
    let gate = Neighbor { netrom: Some(settings), ..direct("W1AW") };
    control.neighbor_add(gate).await.unwrap();
    assert_eq!(control.neighbors().await.unwrap().len(), 1);
    let sent = station.vhf.recv_timeout(Duration::from_millis(200));
    assert!(sent.is_err(), "nothing goes out before the ports are started");

    assert_eq!(control.start_ports().await.unwrap(), Taken);
    assert_eq!(station.sends().await.0, id("W1AW"));
    station.stack.shutdown();
}

fn ua_from_n7lem() -> Frame {
    Frame::response_u(id("KZ2X-7"), id("N7LEM"), Unnumbered::Ua, Final::Final)
}

#[tokio::test]
async fn quiescing_disconnects_a_circuit_so_its_far_end_hears_a_disc_and_answers_once_it_is_down() {
    let station = station();
    let client = station.registered().await;
    let (_endpoint, _events, ringing) = station.ringing(&client).await;
    connected(station.answer_ax25(&client, &ringing).await.unwrap());
    assert_eq!(station.sends().await, (id("N7LEM"), UnnumberedKind::Ua));

    let control = station.control().await;
    let quiescing = tokio::spawn(async move { control.quiesce().await });
    assert_eq!(station.sends().await, (id("N7LEM"), UnnumberedKind::Disc));
    assert!(!quiescing.is_finished());
    station.hears(&ua_from_n7lem());
    assert_eq!(soon(quiescing).await.unwrap().unwrap(), 0);
}

#[tokio::test]
async fn a_call_ringing_when_packetd_quiesces_is_refused_and_so_is_every_call_after_it() {
    let station = station();
    let client = station.registered().await;
    let (endpoint, mut events, ringing) = station.ringing(&client).await;
    let control = station.control().await;
    assert_eq!(soon(control.quiesce()).await.unwrap(), 0);
    let stopping = Cause::Local(Local::Stopping);
    assert_eq!(next(&mut events).await, ListenEvent::<Ax25>::Abandoned(ringing, stopping));
    assert_eq!(station.sends().await, (id("N7LEM"), UnnumberedKind::Dm));

    station.hears(&sabm("W1AW", "KZ2X-7"));
    assert_eq!(station.sends().await, (id("W1AW"), UnnumberedKind::Dm));
    let mut events = station.connect_ax25(&client, &endpoint, to_w1aw()).await.unwrap();
    dialing::<Ax25, _>(&mut events).await;
    let refused = Outcome::<Ax25>::Failed(Cause::Local(Local::Stopping));
    assert_eq!(outcome::<Ax25, _>(&mut events).await, refused);
}

#[tokio::test]
async fn quiescing_answers_when_its_time_is_up_with_the_links_that_are_left() {
    let mut station = station();
    let within = Duration::from_millis(200);
    let stack = Stack::new(station.switch.clone(), None, None, None).disconnecting_within(within);
    let clients = ClientSocket::at(None, HealthReporter::new());
    let timers = Timers::elapsing();
    station.service = Service::start(
        station.switch.clone(),
        Arc::new(stack),
        timers,
        clients,
        Channels::default(),
    )
    .unwrap();
    let client = station.registered().await;
    let (_endpoint, _events, ringing) = station.ringing(&client).await;
    connected(station.answer_ax25(&client, &ringing).await.unwrap());
    assert_eq!(station.sends().await, (id("N7LEM"), UnnumberedKind::Ua));

    let control = station.control().await;
    assert_eq!(control.info().await.unwrap().disconnect_within, within);
    assert_eq!(soon(control.quiesce()).await.unwrap(), 1);
    assert_eq!(station.sends().await, (id("N7LEM"), UnnumberedKind::Disc));
    assert_eq!(soon(control.quiesce()).await.unwrap(), 1, "its time is not given again");
}
