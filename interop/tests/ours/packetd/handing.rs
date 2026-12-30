// SPDX-License-Identifier: ISC

use std::os::fd::OwnedFd;

use interop::packetd as support;
use support::{
    Ether, Packetd, Station, Taken, ax25_dial, ax25_listen, bins, client_at, connected, dial,
    log_dir, soon, station,
};
use urf::packet::calls::Ax25;
use urf::packet::wire::Settings;
use urf::packet::{Arrival, Endpoint, Handed, Handle};

async fn hands_the_first_ring(
    client: &Handle,
    endpoint: &mut Endpoint<Ax25>,
    descriptors: &dial::SocketPath,
) -> OwnedFd {
    let Some(Arrival::Ring(mut rung)) = soon(endpoint.next()).await else { panic!("a ring") };
    let socket = client.descriptor_socket(descriptors).await.unwrap();
    let connection = socket.hand(&mut rung).await.unwrap();
    let handed = soon(endpoint.next()).await;
    assert!(matches!(handed, Some(Arrival::Handed(_))), "{handed:?}");
    connection
}

#[test]
fn a_ringing_call_handed_to_another_connection_is_answered_there_and_carries_a_line_each_way() {
    let dir = log_dir();
    let bins = bins();
    let ether = Ether::start(&bins, &dir, &["2m"]);
    let descriptors = dir.join("descriptors.sock");
    let called = Station::new("N7LEM", &ether.at).port("vhf", "2m").descriptors_at(&descriptors);
    let called = Packetd::start(&bins, &dir, "a", &called);
    let calling = Station::new("VK2DOT", &ether.at).port("vhf", "2m");
    let calling = Packetd::start(&bins, &dir, "b", &calling);

    let runtime = tokio::runtime::Runtime::new().unwrap();
    runtime.block_on(async {
        let first = client_at(&called.client.url()).await;
        let mut endpoint = first.bind::<Ax25>(ax25_listen("N7LEM")).await.unwrap();
        let client_socket = calling.client.url();
        let caller = tokio::spawn(async move {
            connected::<Ax25>(&client_socket, ax25_dial("N7LEM", "VK2DOT", "vhf")).await
        });
        let descriptors = dial::SocketPath::new(&descriptors).unwrap();
        let connection = hands_the_first_ring(&first, &mut endpoint, &descriptors).await;
        drop((endpoint, first));

        let (client, handed) = soon(Handle::handed(connection)).await.unwrap();
        let Handed::Ax25(mut rung) = handed else { panic!("{handed:?} is not an AX.25 call") };
        assert_eq!(rung.caller().remote, station("VK2DOT"));
        let circuit = soon(rung.answer(Settings::default())).await.unwrap();
        let mut answered = Taken::answered(client, circuit);
        let mut caller = soon(caller).await.unwrap();

        answered.say("hello from N7LEM").await;
        assert_eq!(soon(caller.hear_line()).await, "hello from N7LEM\r");
        caller.say("hello from VK2DOT").await;
        assert_eq!(soon(answered.hear_line()).await, "hello from VK2DOT\r");
        soon(caller.hang_up()).await;
        assert_eq!(soon(answered.hear()).await, None);
    });
}
