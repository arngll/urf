// SPDX-License-Identifier: ISC

//! JNOS2's configuration for the live tests, and the text that its mailbox
//! is expected to send.

use std::path::PathBuf;

use crate::process::env_path;

/// JNOS2's callsign, which its NET/ROM node also uses.
pub const JNOS2: &str = "VE4JN";

/// The path of the built JNOS2, from `JNOS2_BIN`.
pub fn jnos2_bin() -> PathBuf {
    let bin = env_path("JNOS2_BIN");
    assert!(bin.is_file(), "JNOS2_BIN={} is no built jnos; run tools/interop.sh", bin.display());
    bin
}

/// JNOS2's `autoexec.nos` for a TNC at each of `devices`, with its
/// NET/ROM node started if `netrom` is true.
///
/// Links are AX.25 v2.0 as JNOS2 runs it, with a paclen of 256 octets and
/// up to seven outstanding frames.  The configuration leaves `ax25 window`
/// at its default of 2048.  That setting is how much JNOS2 receives before
/// it sends RNR, and its XID would send the same value as PI 6.
pub fn autoexec(devices: &[String], netrom: bool) -> String {
    let ports: String = devices
        .iter()
        .enumerate()
        .map(|(n, device)| {
            format!(
                "attach asy {device} - ax25 kiss{n} 4096 1024 9600\nifconfig kiss{n} ax25 paclen 256\nifconfig kiss{n} ax25 maxframe 7\n"
            )
        })
        .collect();
    let netrom = if netrom {
        let interfaces: String =
            (0..devices.len()).map(|n| format!("netrom interface kiss{n} 192\n")).collect();
        format!(
            "attach netrom\nnetrom alias JNODE\n{interfaces}netrom nodetimer 5\nnetrom minquality 10\nstart netrom\n"
        )
    } else {
        String::new()
    };
    format!(
        "hostname jnos2.test\nip address 44.128.0.1\nax25 mycall {JNOS2}\n{ports}{netrom}log on\nstart ax25\n"
    )
}

/// JNOS2's `ftpusers` file, which lets anyone use its mailbox's gateway.
/// JNOS2 reads an AX.25 caller's rights from `varaperm` rather than
/// `ax25perm`, because the AX.25 case in mailbox.c falls through into the
/// VARA one, so both have the same value.
pub const FTPUSERS: &str = "ax25perm * / 0x3f\nvaraperm * / 0x3f\nnrperm * / 0x3f\n";

/// The text that JNOS2's mailbox sends to a caller it does not know, up
/// to and including its prompt.
pub fn mailbox_banner(area: &str) -> String {
    format!(
        "[JNOS-2.0q.1-B1FHIM$]\r\rYou have 0 messages.\r\r\u{7}Please type 'REGISTER' at the > prompt.\r{}",
        mailbox_prompt(area)
    )
}

/// JNOS2's mailbox prompt, which it sends again after an empty line.
pub fn mailbox_prompt(area: &str) -> String {
    format!(
        "Area: {area} Current msg# 0.\r?,A,B,C,CONV,D,E,F,H,I,IH,IP,J,K,L,M,N,NR,O,P,PI,R,S,T,U,V,W,X,Z >\r"
    )
}
