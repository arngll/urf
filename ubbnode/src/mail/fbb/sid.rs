// SPDX-License-Identifier: ISC

//! SID (System ID) parsing and generation.
//!
//! The SID is a bracketed string exchanged at the start of an FBB forwarding
//! session. It identifies the software and advertises protocol capabilities.
//!
//! Format: `[Software-Version-Flags$]`
//!
//! Example: `[noded-2.0.0-FHB$]`
//!
//! The flags portion (after the last `-`) contains single-character capability
//! indicators.  The `$` ends it, and is what tells a SID from any other
//! bracketed line: LinBPQ writes it unconditionally (`MailDataDefs.c`
//! `BBSSID`) and reads a line as a SID only when it is there.

use super::bodies::Bodies;
use std::time::Duration;
use winnow::combinator::{delimited, separated};
use winnow::error::{ContextError, ErrMode};
use winnow::prelude::*;
use winnow::token::take_while;

use urf::types::config::ForwardRemoteConfig;

use urf::types::config::Forwarding;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Offer {
    pub sid: SidFlags,
    pub open_for: Duration,
}

impl Offer {
    pub(crate) fn to(partner: Option<&ForwardRemoteConfig>) -> Self {
        Self {
            sid: SidFlags::offered_to(partner),
            open_for: partner.map_or(Duration::from_secs(120), |p| p.con_timeout),
        }
    }
}

/// SID capability flags parsed from the SID string.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct SidFlags {
    /// `F` — FBB blocked forwarding: proposals in batches.
    pub blocked: bool,
    /// `H` — hierarchical addresses supported.
    pub hierarchical: bool,
    /// `B` — message bodies compressed with LZHUF.
    pub compressed: bool,
    /// `1` — B1: a CRC-16 before each compressed body.
    pub b1: bool,
    /// `2` — B2 (Winlink) protocol supported.
    pub b2: bool,
    /// `D` — DIDADIT block transfer protocol supported.
    pub didadit: bool,
}

impl SidFlags {
    pub(crate) fn offered_to(partner: Option<&ForwardRemoteConfig>) -> Self {
        let fbb = partner.is_none_or(|p| p.forwarding == Forwarding::Fbb);
        Self {
            blocked: fbb,
            hierarchical: true,
            compressed: fbb,
            b1: fbb && partner.is_some_and(|p| p.allow_b1),
            b2: fbb && partner.is_some_and(|p| p.allow_b2),
            didadit: partner.is_some_and(|p| p.forwarding == Forwarding::Fbb),
        }
    }

    pub(crate) fn line(self) -> String {
        generate_sid(env!("CARGO_PKG_VERSION"), self)
    }

    fn offers_b1(self) -> bool {
        self.b1 || self.b2
    }

    pub(crate) fn bodies(self, theirs: Self) -> Option<Bodies> {
        if self.b2 && theirs.b2 {
            Some(Bodies::B2)
        } else if !(self.compressed && theirs.compressed) {
            None
        } else if self.offers_b1() && theirs.offers_b1() {
            Some(Bodies::B1)
        } else {
            Some(Bodies::B0)
        }
    }
}

/// Parse a SID string like `[noded-5.0.0-FHB$]` or `[FBB-7.0.10-FHB$]`.
///
/// Returns `None` for anything that is not a SID: the brackets or the
/// `$` that ends the flags missing.  `Some` is proof that the line a
/// peer sent was its SID.
pub(crate) fn parse_sid(s: &str) -> Option<SidFlags> {
    sid.parse(s.trim()).ok()
}

fn sid(input: &mut &str) -> ModalResult<SidFlags> {
    let segments: Vec<&str> =
        delimited('[', separated(1.., take_while(1.., |c| c != '-' && c != ']'), '-'), ']')
            .parse_next(input)?;
    let flags = segments
        .last()
        .and_then(|last| last.strip_suffix('$'))
        .ok_or_else(|| ErrMode::Backtrack(ContextError::new()))?;
    Ok(flags.chars().fold(SidFlags::default(), |mut flags, c| {
        match c {
            'F' => flags.blocked = true,
            'H' => flags.hierarchical = true,
            'B' => flags.compressed = true,
            '1' => flags.b1 = true,
            '2' => flags.b2 = true,
            'D' => flags.didadit = true,
            _ => {}
        }
        flags
    }))
}

/// Generate a SID string from version and capability flags.
///
/// Returns a bracketed string like `[noded-2.0.0-FHB$]`.
pub(crate) fn generate_sid(version: &str, flags: SidFlags) -> String {
    let mut flag_str = String::new();
    if flags.blocked {
        flag_str.push('F');
    }
    if flags.hierarchical {
        flag_str.push('H');
    }
    if flags.compressed {
        flag_str.push('B');
    }
    if flags.b1 {
        flag_str.push('1');
    }
    if flags.b2 {
        flag_str.push('2');
    }
    if flags.didadit {
        flag_str.push('D');
    }
    format!("[noded-{version}-{flag_str}$]")
}

#[cfg(test)]
mod tests {
    use super::*;

    mod properties;

    #[test]
    fn parse_bpq_sid() {
        assert_eq!(
            parse_sid("[noded-5.0.0-FHB$]"),
            Some(SidFlags {
                blocked: true,
                hierarchical: true,
                compressed: true,
                ..SidFlags::default()
            })
        );
    }

    #[test]
    fn parse_fbb_sid() {
        assert_eq!(
            parse_sid("[FBB-7.0.10-FHB$]"),
            Some(SidFlags {
                blocked: true,
                hierarchical: true,
                compressed: true,
                ..SidFlags::default()
            })
        );
    }

    #[test]
    fn parse_rms_sid() {
        // B2FHIM$ — B=compressed, 2=B2, F=blocked, H=hierarchical, I/M=unknown (ignored), $=MBL
        assert_eq!(
            parse_sid("[RMS Express-1.5.43.0-B2FHIM$]"),
            Some(SidFlags {
                blocked: true,
                hierarchical: true,
                compressed: true,
                b2: true,
                ..SidFlags::default()
            })
        );
    }

    #[test]
    fn parse_winlink_sid() {
        // B2FH$ — B=compressed, 2=B2, F=blocked, H=hierarchical, $=MBL
        assert_eq!(
            parse_sid("[WL2K-4.0-B2FH$]"),
            Some(SidFlags {
                blocked: true,
                hierarchical: true,
                compressed: true,
                b2: true,
                ..SidFlags::default()
            })
        );
    }

    #[test]
    fn a_linbpq_sid_offers_blocked_compressed_b1_and_b2_forwarding() {
        assert_eq!(
            parse_sid("[BPQ-6.0.24.1-B12FWIHJM$]"),
            Some(SidFlags {
                blocked: true,
                hierarchical: true,
                compressed: true,
                b1: true,
                b2: true,
                didadit: false,
            })
        );
    }

    #[test]
    fn parse_b1_sid() {
        assert_eq!(
            parse_sid("[TestBBS-1.0-FHB1$]"),
            Some(SidFlags {
                blocked: true,
                hierarchical: true,
                compressed: true,
                b1: true,
                ..SidFlags::default()
            })
        );
    }

    #[test]
    fn missing_brackets_returns_none() {
        assert!(parse_sid("noded-5.0.0-FHB$").is_none());
        assert!(parse_sid("[noded-5.0.0-FHB$").is_none());
        assert!(parse_sid("noded-5.0.0-FHB$]").is_none());
        assert!(parse_sid("").is_none());
    }

    #[test]
    fn a_bracketed_line_without_the_dollar_is_not_a_sid() {
        assert!(parse_sid("[]").is_none());
        assert!(parse_sid("[noded-0.1.0-FHB2D]").is_none());
        assert_eq!(parse_sid("[$]").unwrap(), SidFlags::default());
    }

    #[test]
    fn a_partner_is_offered_1_and_2_as_its_block_allows() {
        let version = env!("CARGO_PKG_VERSION");
        let mut partner = ForwardRemoteConfig::new(urf::types::station::Id::parse("W1AW").unwrap());
        assert_eq!(SidFlags::offered_to(Some(&partner)).line(), format!("[noded-{version}-FHBD$]"));
        partner.allow_b1 = true;
        assert_eq!(
            SidFlags::offered_to(Some(&partner)).line(),
            format!("[noded-{version}-FHB1D$]")
        );
        partner.allow_b1 = false;
        partner.allow_b2 = true;
        assert_eq!(
            SidFlags::offered_to(Some(&partner)).line(),
            format!("[noded-{version}-FHB2D$]")
        );
        partner.allow_b1 = true;
        assert_eq!(
            SidFlags::offered_to(Some(&partner)).line(),
            format!("[noded-{version}-FHB12D$]")
        );
    }

    #[test]
    fn a_partner_forwarded_fbb_style_is_offered_didadit_and_no_one_else_is() {
        let fbb = ForwardRemoteConfig::new(urf::types::station::Id::parse("W1AW").unwrap());
        assert!(SidFlags::offered_to(Some(&fbb)).didadit);
        let mbl = ForwardRemoteConfig {
            forwarding: Forwarding::Mbl { ctrl_z: true },
            ..ForwardRemoteConfig::new(urf::types::station::Id::parse("W1AW").unwrap())
        };
        assert!(!SidFlags::offered_to(Some(&mbl)).didadit);
        assert!(!SidFlags::offered_to(None).didadit);
    }

    #[test]
    fn an_offer_is_open_for_the_partners_con_timeout() {
        let partner = ForwardRemoteConfig {
            con_timeout: Duration::from_secs(30),
            ..ForwardRemoteConfig::new(urf::types::station::Id::parse("W1AW").unwrap())
        };
        assert_eq!(Offer::to(Some(&partner)).open_for, Duration::from_secs(30));
        assert_eq!(Offer::to(None).open_for, Duration::from_secs(120));
    }

    #[test]
    fn a_caller_no_block_names_is_offered_blocked_compressed_forwarding() {
        let version = env!("CARGO_PKG_VERSION");
        assert_eq!(SidFlags::offered_to(None).line(), format!("[noded-{version}-FHB$]"));
    }

    fn ours() -> SidFlags {
        parse_sid("[noded-0.1.0-FHB1$]").unwrap()
    }

    #[test]
    fn two_b2_sids_agree_on_b2() {
        let ours = parse_sid("[noded-0.1.0-FHB12D$]").unwrap();
        assert_eq!(ours.bodies(parse_sid("[WL2K-4.0-B2FH$]").unwrap()), Some(Bodies::B2));
    }

    #[test]
    fn two_b1_sids_agree_on_b1() {
        assert_eq!(ours().bodies(parse_sid("[BPQ-6.0.24.1-B1FWIHJM$]").unwrap()), Some(Bodies::B1));
    }

    #[test]
    fn a_partner_offering_b2_is_answered_in_b1_when_we_offer_no_b2() {
        assert_eq!(ours().bodies(parse_sid("[BPQ-6.0.24.1-B2FWIHJM$]").unwrap()), Some(Bodies::B1));
    }

    #[test]
    fn a_partner_offering_only_b_agrees_on_b0() {
        assert_eq!(ours().bodies(parse_sid("[FBB-7.0.10-FHB$]").unwrap()), Some(Bodies::B0));
    }

    #[test]
    fn a_partner_offering_no_compression_agrees_on_nothing() {
        assert_eq!(ours().bodies(parse_sid("[OLD-1.0-FH$]").unwrap()), None);
    }

    #[test]
    fn roundtrip() {
        let flags = SidFlags {
            blocked: true,
            hierarchical: true,
            compressed: true,
            b1: false,
            b2: false,
            didadit: false,
        };
        let sid = generate_sid("2.0.0", flags);
        assert_eq!(sid, "[noded-2.0.0-FHB$]");

        let parsed = parse_sid(&sid).unwrap();
        assert_eq!(parsed, flags);
    }

    #[test]
    fn roundtrip_all_flags() {
        let flags = SidFlags {
            blocked: true,
            hierarchical: true,
            compressed: true,
            b1: true,
            b2: true,
            didadit: true,
        };
        let sid = generate_sid("1.0", flags);
        assert_eq!(sid, "[noded-1.0-FHB12D$]");

        let parsed = parse_sid(&sid).unwrap();
        assert_eq!(parsed, flags);
    }

    #[test]
    fn generate_no_flags() {
        let flags = SidFlags::default();
        let sid = generate_sid("0.1", flags);
        assert_eq!(sid, "[noded-0.1-$]");
    }

    #[test]
    fn parse_with_whitespace() {
        assert_eq!(
            parse_sid("  [FBB-7.0.10-FHB$]  "),
            Some(SidFlags {
                blocked: true,
                hierarchical: true,
                compressed: true,
                ..SidFlags::default()
            })
        );
    }

    #[test]
    fn parse_didadit_sid() {
        assert_eq!(
            parse_sid("[noded-1.0-FHBD$]"),
            Some(SidFlags {
                blocked: true,
                hierarchical: true,
                compressed: true,
                didadit: true,
                ..SidFlags::default()
            })
        );
    }

    #[test]
    fn generate_didadit_flag() {
        let flags = SidFlags {
            blocked: true,
            hierarchical: true,
            compressed: true,
            didadit: true,
            ..Default::default()
        };
        let sid = generate_sid("1.0", flags);
        assert_eq!(sid, "[noded-1.0-FHBD$]");
    }

    #[test]
    fn roundtrip_with_didadit() {
        let flags = SidFlags {
            blocked: true,
            hierarchical: true,
            compressed: true,
            didadit: true,
            ..Default::default()
        };
        let sid = generate_sid("0.1", flags);
        assert_eq!(sid, "[noded-0.1-FHBD$]");

        let parsed = parse_sid(&sid).unwrap();
        assert_eq!(parsed, flags);
    }

    #[test]
    fn a_partner_forwarded_mbl_style_is_offered_neither_blocks_nor_compression() {
        let mbl = ForwardRemoteConfig {
            forwarding: Forwarding::Mbl { ctrl_z: false },
            ..ForwardRemoteConfig::new(urf::types::station::Id::parse("W1AW").unwrap())
        };
        let offered = SidFlags::offered_to(Some(&mbl));
        assert!(!offered.blocked, "no F: there are no proposals to block");
        assert!(!offered.compressed, "no B: a body goes as plain ASCII");
        assert!(!offered.b1);
        assert!(!offered.b2);
        assert!(!offered.didadit, "no D: a body goes as plain ASCII");
        assert!(offered.hierarchical, "a hierarchical address is still read");

        let fbb = ForwardRemoteConfig {
            allow_b1: true,
            ..ForwardRemoteConfig::new(urf::types::station::Id::parse("W1AW").unwrap())
        };
        let offered = SidFlags::offered_to(Some(&fbb));
        assert!(offered.blocked);
        assert!(offered.compressed);
        assert!(offered.b1);
    }
}
