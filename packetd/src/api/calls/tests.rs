// SPDX-License-Identifier: ISC

use std::collections::VecDeque;
use std::pin::Pin;
use std::time::Duration;

use urf::types::station::testing::id;
use urf::wire::calls::Netrom;
use urf::wire::station::Instance;
use urf::wire::{ax25, netrom};

use super::*;
use crate::api::descriptor::{Key, Minter};
use crate::port::loopback_link;
use crate::session::{self, Closed};

struct AtOnce;

impl Timer for AtOnce {
    fn elapse(&self, _after: Duration) -> Pin<Box<dyn Future<Output = ()> + Send + '_>> {
        Box::pin(std::future::ready(()))
    }
}

fn table() -> (clients::Registration, Arc<Table<Netrom>>) {
    let minter = Minter::new(Instance([7; 16]), Key::fixed(9));
    let (clients, _ended) = clients::start(minter);
    (clients.register(), Arc::new(Table::new(clients, Arc::new(AtOnce))))
}

fn through() -> ax25::NeighborLinked {
    ax25::NeighborLinked { neighbor: id("W1AW"), link: loopback_link() }
}

#[tokio::test]
async fn a_ringing_call_is_held_until_it_is_forgotten() {
    let (_registration, table) = table();
    let remote = netrom::Address { node: id("W1AW"), user: id("N7LEM") };
    let caller = netrom::Caller { remote, local: id("KZ2X"), window: 4, through: through() };
    let (handle, _mailbox) = ringing::mailbox::<Netrom>(caller, Number(9));
    let (_, number) = table.ring(Number(1), handle).unwrap();
    assert_eq!(table.ringing(number).unwrap().endpoint(), Number(9));
    table.forget_ringing(number);
    assert_eq!(table.ringing(number).err(), Some(Refused::Forgotten));
}

#[tokio::test]
async fn a_circuit_that_has_closed_leaves_the_table_when_its_retention_is_over() {
    let (_registration, table) = table();
    let at = |call| netrom::Address { node: id(call), user: id(call) };
    let established = netrom::Established {
        remote: at("N7LEM"),
        local: at("KZ2X"),
        window: 4,
        largest_packet: 236,
        through: through(),
    };
    let (link, session) = session::attach();
    let up = Up { session, heard: VecDeque::new(), inbound: true };
    let connected =
        table.connect(Names { owner: Number(1), number: Number(7) }, established, up).unwrap();
    let number = Number(connected.number);
    assert!(table.became(Number(7)) && !table.became(number));
    let _held = table.circuit(number).unwrap();
    link.send_closed(Closed::Normal);
    let forgotten = async {
        while table.circuit(number).is_ok() {
            tokio::time::sleep(Duration::from_millis(1)).await;
        }
    };
    tokio::time::timeout(Duration::from_secs(5), forgotten).await.expect("it is forgotten");
}
