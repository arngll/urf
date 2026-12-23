// SPDX-License-Identifier: ISC

use crate::codec::ax25::xid::{HdlcOptions, XidParams};

const MODULI: [(HdlcOptions, &str); 2] = [(HdlcOptions::MOD8, "8"), (HdlcOptions::MOD128, "128")];

const REJECTS: [(HdlcOptions, &str); 3] = [
    (HdlcOptions::REJ, "REJ"),
    (HdlcOptions::SREJ, "SREJ"),
    (HdlcOptions::SREJ_MULTIFRAME, "multi-SREJ"),
];

pub(super) fn lines(info: &[u8]) -> Vec<String> {
    if info.is_empty() {
        return Vec::new();
    }
    match XidParams::parse(info) {
        Ok(params) => vec![line(&params)],
        Err(_) => vec![format!("XID unreadable, {} octets", info.len())],
    }
}

fn line(params: &XidParams) -> String {
    let options = params.hdlc_options;
    format!(
        "modulo {} window {} paclen {} reject {} T1 {} ms N2 {}{}",
        offered(options, &MODULI),
        params.window_size_rx,
        params.i_field_length_rx,
        offered(options, &REJECTS),
        params.ack_timer_ms,
        params.retries,
        if params.can_compress { " compression" } else { "" },
    )
}

fn offered(options: HdlcOptions, choices: &[(HdlcOptions, &str)]) -> String {
    let words: Vec<&str> = choices
        .iter()
        .filter(|(option, _)| options.contains(*option))
        .map(|(_, word)| *word)
        .collect();
    if words.is_empty() { "none".to_owned() } else { words.join("/") }
}
