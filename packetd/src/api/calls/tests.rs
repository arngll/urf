// SPDX-License-Identifier: ISC

use std::collections::VecDeque;
use std::time::Duration;

use urf::packet::calls::Netrom;
use urf::packet::wire::Found;
use urf::station::testing::id;
use urf::station::wire::Instance;
use urf::{ax25, netrom};

use super::*;
use crate::api::descriptor::{Key, Minter};
use crate::pids::Carries;
use crate::port::loopback_link;
use crate::session::{self, Closed};

fn table() -> (clients::Registration, Arc<Table<Netrom>>) {
    let minter = Minter::new(Instance([7; 16]), Key::fixed(9));
    let (clients, _ended) = clients::start(minter);
    (clients.register(), Arc::new(Table::new(clients, switch::Handle::with_no_ports())))
}

fn through() -> ax25::wire::NeighborLinked {
    ax25::wire::NeighborLinked { neighbor: id("W1AW"), link: loopback_link(), local: id("KZ2X") }
}

#[tokio::test]
async fn a_ringing_call_is_held_until_it_ends() {
    let (_registration, table) = table();
    let remote = netrom::wire::Address { node: id("W1AW"), user: id("N7LEM") };
    let caller = netrom::wire::Caller { remote, local: id("KZ2X"), window: 4, through: through() };
    let rang = Arc::new(ringing::Rang::<Netrom> {
        client: Number(1),
        name: netrom::wire::Name::CallsOnly,
        caller,
        since: jiff::Timestamp::UNIX_EPOCH,
    });
    let (handle, _mailbox) = ringing::mailbox(rang, Some(Number(9)));
    let (_, number) = table.ring(Number(1), handle).unwrap();
    assert_eq!(table.ringing(number).unwrap().endpoint(), Some(Number(9)));
    table.forget_ringing(number);
    assert_eq!(table.ringing(number).err(), Some(Refused::Ended));
}

#[tokio::test]
async fn a_circuit_that_is_over_leaves_the_table() {
    let (_registration, table) = table();
    let at = |call| netrom::wire::Address { node: id(call), user: id(call) };
    let established = netrom::wire::Established {
        remote: at("N7LEM"),
        local: at("KZ2X"),
        window: 4,
        largest_packet: 236,
        through: through(),
    };
    let (link, session) = session::attach();
    let up = Up { session, heard: VecDeque::new(), inbound: true, carries: Carries::OnePid };
    let connected =
        table.connect(Names { owner: Number(1), number: Number(7) }, established, up).unwrap();
    let number = Number(connected.number);
    assert!(table.became(Number(7)) && !table.became(number));
    let circuit = table.circuit(number).unwrap();
    assert_eq!(circuit.abort(None).await, Ok(Found::Live));
    link.send_closed(Closed::Normal);
    let forgotten = async {
        while table.circuit(number).is_ok() {
            tokio::time::sleep(Duration::from_millis(1)).await;
        }
    };
    tokio::time::timeout(Duration::from_secs(5), forgotten).await.expect("it is forgotten");
}
