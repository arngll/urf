// SPDX-License-Identifier: ISC

use std::collections::BTreeMap;
use std::time::Instant;

use urf::wire::link::Reception;

use super::*;

const IL2P: Mode = Mode { modulation: Modulation::G3ruh9600, framing: Framing::Il2p };

fn il2p() -> Link {
    Link { medium: Medium::Radio(Some(IL2P)), bit_rate: 9600, ..vhf() }
}

impl Station {
    fn hears_in(&self, mode: Mode, frame: &Frame) {
        let reception = Reception {
            mode: Some(mode),
            level: 0.5,
            noise_floor: 0.1,
            snr_db: 14.0,
            corrected: None,
        };
        self.switch.route_frame_at(VHF, &frame.encode(), Some(reception), Instant::now());
    }

    async fn sends_in(&self) -> (UnnumberedKind, Option<Mode>) {
        let deadline = tokio::time::Instant::now() + SOON;
        loop {
            if let Ok(leaving) = self.vhf.try_recv() {
                let ControlField::U { kind, .. } = Frame::parse(&leaving).unwrap().control() else {
                    panic!("sent {leaving:?}");
                };
                return (kind, leaving.mode);
            }
            assert!(tokio::time::Instant::now() < deadline, "nothing was sent");
            tokio::time::sleep(Duration::from_millis(1)).await;
        }
    }
}

#[tokio::test]
async fn a_call_is_answered_and_kept_in_the_mode_its_caller_used() {
    let station = station();
    let client = station.registered().await;
    let bound = station.bind_ax25(&client, ax25("KZ2X-7")).await.unwrap();
    let mut events = station.listen(&client, &bound.endpoint).await.unwrap();
    station.hears_in(IL2P, &sabm("N7LEM", "KZ2X-7"));
    let ring: Ring<Ax25> = rung(&mut events).await;
    assert_eq!(ring.caller, ax25::Caller { link: il2p(), ..caller("N7LEM", "KZ2X-7") });
    let Outcome::Connected(connected) = station.answer_ax25(&client, &ring.ringing).await.unwrap()
    else {
        panic!("not connected");
    };
    assert_eq!(connected.established.link, il2p());
    assert_eq!(station.sends_in().await, (UnnumberedKind::Ua, Some(IL2P)));

    station.hears(&disc("N7LEM", "KZ2X-7"));
    assert_eq!(station.sends_in().await, (UnnumberedKind::Ua, Some(IL2P)));
}

#[tokio::test]
async fn a_call_is_dialed_in_the_mode_of_the_neighbor_it_goes_to_first() {
    let station = station();
    let client = station.registered().await;
    let modes = BTreeMap::from([(id("K1ABC"), IL2P)]);
    station.switch.mac(VHF).unwrap().send_to_neighbors_in(modes);
    let via = Via::new(vec![id("K1ABC")]).unwrap();
    let through = ax25::Dial { destination: id("N7LEM"), via, ..to_w1aw("KZ2X-7") };
    let default = Mode { modulation: Modulation::Afsk1200, framing: Framing::Hdlc };
    let _direct = station.dial_ax25(&client, b"1", to_w1aw("KZ2X-7")).await.unwrap();
    assert_eq!(station.sends_in().await, (UnnumberedKind::Sabm, Some(default)));
    let _through = station.dial_ax25(&client, b"2", through).await.unwrap();
    assert_eq!(station.sends_in().await, (UnnumberedKind::Sabm, Some(IL2P)));
}

#[tokio::test]
async fn a_link_to_a_neighbor_is_described_in_the_mode_it_was_set_up_in() {
    let station = station();
    let neighbor = protocol::netrom::routing::Via { id: id("N7LEM"), port: VHF };
    let beneath = switch::Beneath::Neighbor(neighbor);
    assert_eq!(station.switch.link_on(beneath), vhf());
    let key = (id("N7LEM"), id("KZ2X"));
    let _session = station.switch.dial(VHF, key, vec![], Some(IL2P), &[]).unwrap();
    assert_eq!(station.switch.link_on(beneath), il2p());
}
