// SPDX-License-Identifier: ISC

use crate::ax25::codec::xid::XidParams;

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
        options.moduli(),
        params.window_size_rx,
        params.i_field_length_rx,
        options.rejects(),
        params.ack_timer_ms,
        params.retries,
        if params.can_compress { " compression" } else { "" },
    )
}
