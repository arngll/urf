// SPDX-License-Identifier: ISC

//! JNOS2, as the live tests stand it up and drive it.

use std::path::PathBuf;

/// JNOS2's callsign, and so its NET/ROM node's.
pub const JNOS2: &str = "VE4JN";

/// Where a built JNOS2 is.  Unset or wrong is a failure, not a reason
/// to pass quietly: these tests are `#[ignore]`d, so reaching here
/// means somebody asked for them (usrv-861).
pub fn jnos2_bin() -> PathBuf {
    let bin = PathBuf::from(
        std::env::var_os("JNOS2_BIN")
            .unwrap_or_else(|| panic!("JNOS2_BIN is not set; run these through tools/interop.sh")),
    );
    assert!(bin.is_file(), "JNOS2_BIN={} is no built jnos; run tools/interop.sh", bin.display());
    bin
}

/// JNOS2's `autoexec.nos` for a TNC at each of `devices`, with its
/// NET/ROM node up when `netrom` says.
///
/// A link is v2.0's as JNOS2 runs one, 256 octets and seven frames
/// out.  Its `ax25 window` is what it receives before RNR, and the
/// default of 2048 is what its XID would send as PI 6.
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

/// Who may do what at JNOS2's mailbox: anyone may use its gateway.
/// An AX.25 caller's rights are read from `varaperm` rather than
/// `ax25perm`, since its mailbox falls from the AX.25 case into the
/// VARA one (mailbox.c), so both say the same.
pub const FTPUSERS: &str = "ax25perm * / 0x3f\nvaraperm * / 0x3f\nnrperm * / 0x3f\n";

/// What JNOS2's mailbox says to a caller it has not met, down to its
/// prompt.
pub fn mailbox_banner(area: &str) -> String {
    format!(
        "[JNOS-2.0q.1-B1FHIM$]\r\rYou have 0 messages.\r\r\u{7}Please type 'REGISTER' at the > prompt.\r{}",
        mailbox_prompt(area)
    )
}

/// JNOS2's mailbox prompt, which an empty line draws again.
pub fn mailbox_prompt(area: &str) -> String {
    format!(
        "Area: {area} Current msg# 0.\r?,A,B,C,CONV,D,E,F,H,I,IH,IP,J,K,L,M,N,NR,O,P,PI,R,S,T,U,V,W,X,Z >\r"
    )
}
