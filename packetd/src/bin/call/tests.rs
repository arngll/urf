// SPDX-License-Identifier: ISC

use bytes::Bytes;

use super::*;
use urf::station::testing::id;

fn vhf() -> port::Name {
    "vhf".parse().unwrap()
}

fn asked(words: &str) -> Result<Command, String> {
    let args = Args::try_parse_from(["call"].into_iter().chain(words.split(' '))).unwrap();
    args.command().map_err(|refused| refused.to_string())
}

#[test]
fn a_call_is_placed_over_the_protocol_named() {
    let call = |to| Command { station: "N7LEM".into(), to, send: None, seconds: 10 };
    assert_eq!(
        asked("N7LEM --from KZ2X --port vhf --via RELAY"),
        Ok(call(Dial::Ax25 {
            from: ax25::wire::Name::calls_only(id("KZ2X"), vec![vhf()]),
            dial: ax25::wire::Dial {
                destination: id("N7LEM"),
                ssid: None,
                via: Path::new(vec![id("RELAY")]).unwrap(),
                port: Some(vhf()),
                mode: None,
                options: Settings::stream(),
                behalf: None,
            },
        }))
    );
    assert_eq!(
        asked("N7LEM --from KZ2X --protocol netrom"),
        Ok(call(Dial::Netrom { name: id("N7LEM"), user: id("KZ2X") }))
    );
}

#[test]
fn what_cannot_be_asked_is_refused() {
    let refused = |words| asked(words).unwrap_err();
    let hops = " --via RELAY".repeat(9);
    assert_eq!(refused(&format!("N7LEM --from KZ2X{hops}")), "9 digipeaters: 8 is the most");
}

#[test]
fn a_reset_and_a_loss_on_a_call_are_shown_and_nothing_else_is() {
    let line = |text: &str| Some(text.to_owned());
    let reset = packet::Received::<Ax25>::Reset(ax25::wire::Restarted::FrameReject);
    assert_eq!(shown(&reset), line("*** Reset (frame reject); text may be missing."));
    let lost = packet::Received::<Ax25>::Lost(ax25::wire::Lost::Decompression);
    assert_eq!(shown(&lost), line("*** Text was lost (decompression failed)."));

    let reset = packet::Received::<Rose>::Reset(x25::Cause { cause: 5, diagnostic: 9 });
    assert_eq!(shown(&reset), line("*** Reset (cause 5 diagnostic 9); text may be missing."));
    let lost = packet::Received::<Netrom>::Lost(netrom::wire::Lost::Reassembly);
    assert_eq!(shown(&lost), line("*** Text was lost (reassembly failed)."));

    let data = packet::Received::<Ax25>::Packet(Bytes::from_static(b"73"));
    assert_eq!(shown(&data), None);
}
