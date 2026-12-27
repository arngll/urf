// SPDX-License-Identifier: ISC

//! SID (System ID) parsing and generation.
//!
//! The SID is a bracketed string exchanged at the start of an FBB forwarding
//! session. It identifies the software and advertises protocol capabilities.
//!
//! Format: `[Software-Version-Flags$]`
//!
//! Example: `[ubb-2.0.0-FHB$]`
//!
//! The flags portion (after the last `-`) contains single-character capability
//! indicators.  The `$` ends it, and is what tells a SID from any other
//! bracketed line: LinBPQ writes it unconditionally (`MailDataDefs.c`
//! `BBSSID`) and reads a line as a SID only when it is there.

use super::bodies::Bodies;
use std::time::Duration;

use bstr::ByteSlice;
use winnow::combinator::{delimited, separated};
use winnow::error::{ContextError, ErrMode};
use winnow::prelude::*;
use winnow::token::take_while;

use urf_config::DEFAULT_MAX_FBB_BLOCK_SIZE;
use urf_config::ForwardRemoteConfig;

use urf_config::Forwarding;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Offer {
    pub sid: SidFlags,
    pub open_for: Duration,
    pub max_block_size: usize,
}

impl Offer {
    pub fn to(partner: Option<&ForwardRemoteConfig>) -> Self {
        Self {
            sid: SidFlags::offered_to(partner),
            open_for: partner.map_or(Duration::from_secs(120), |p| p.con_timeout),
            max_block_size: partner.map_or(DEFAULT_MAX_FBB_BLOCK_SIZE, |p| p.max_fbb_block_size),
        }
    }
}

bitflags::bitflags! {
    /// SID capability flags parsed from the SID string.
    #[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
    pub struct SidFlags: u8 {
        /// `F` — FBB blocked forwarding: proposals in batches.
        const BLOCKED = 1;
        /// `H` — hierarchical addresses supported.
        const HIERARCHICAL = 1 << 1;
        /// `B` — message bodies compressed with LZHUF.
        const COMPRESSED = 1 << 2;
        /// `1` — B1: a CRC-16 before each compressed body.
        const B1 = 1 << 3;
        /// `2` — B2 (Winlink) protocol supported.
        const B2 = 1 << 4;
        /// `D` — DIDADIT block transfer protocol supported.
        const DIDADIT = 1 << 5;
    }
}

const LETTERS: [(char, SidFlags); 6] = [
    ('F', SidFlags::BLOCKED),
    ('H', SidFlags::HIERARCHICAL),
    ('B', SidFlags::COMPRESSED),
    ('1', SidFlags::B1),
    ('2', SidFlags::B2),
    ('D', SidFlags::DIDADIT),
];

impl SidFlags {
    pub fn offered_to(partner: Option<&ForwardRemoteConfig>) -> Self {
        let forwarding = partner.map(|p| p.forwarding);
        let fbb = forwarding.is_none_or(|f| matches!(f, Forwarding::Fbb { .. }));
        let mut flags = Self::HIERARCHICAL;
        flags.set(Self::BLOCKED | Self::COMPRESSED, fbb);
        flags.set(Self::B1, matches!(forwarding, Some(Forwarding::Fbb { allow_b1: true, .. })));
        flags.set(Self::B2, matches!(forwarding, Some(Forwarding::Fbb { allow_b2: true, .. })));
        flags.set(
            Self::DIDADIT,
            matches!(forwarding, Some(Forwarding::Fbb { allow_didadit: true, .. })),
        );
        flags
    }

    pub fn line(self) -> String {
        generate_sid(env!("CARGO_PKG_VERSION"), self)
    }

    fn offers_b1(self) -> bool {
        self.intersects(Self::B1 | Self::B2)
    }

    pub(crate) fn bodies(self, theirs: Self) -> Option<Bodies> {
        if self.contains(Self::B2) && theirs.contains(Self::B2) {
            Some(Bodies::B2)
        } else if !(self.contains(Self::COMPRESSED) && theirs.contains(Self::COMPRESSED)) {
            None
        } else if self.offers_b1() && theirs.offers_b1() {
            Some(Bodies::B1)
        } else {
            Some(Bodies::B0)
        }
    }
}

/// Parse a SID string like `[ubb-5.0.0-FHB$]` or `[FBB-7.0.10-FHB$]`.
///
/// Returns `None` for anything that is not a SID: the brackets or the
/// `$` that ends the flags missing.  `Some` is proof that the line a
/// peer sent was its SID.
pub fn parse_sid(s: impl AsRef<[u8]>) -> Option<SidFlags> {
    sid.parse(s.as_ref().trim_ascii()).ok()
}

fn sid(input: &mut &[u8]) -> ModalResult<SidFlags> {
    let segments: Vec<&[u8]> =
        delimited('[', separated(1.., take_while(1.., |c| c != b'-' && c != b']'), '-'), ']')
            .parse_next(input)?;
    let flags = segments
        .last()
        .and_then(|last| last.strip_suffix(b"$"))
        .ok_or_else(|| ErrMode::Backtrack(ContextError::new()))?;
    Ok(LETTERS
        .iter()
        .filter(|(letter, _)| flags.find_char(*letter).is_some())
        .map(|(_, flag)| *flag)
        .collect())
}

/// Generate a SID string from version and capability flags.
///
/// Returns a bracketed string like `[ubb-2.0.0-FHB$]`.
pub(crate) fn generate_sid(version: &str, flags: SidFlags) -> String {
    let flag_str: String = LETTERS
        .iter()
        .filter(|(_, flag)| flags.contains(*flag))
        .map(|(letter, _)| *letter)
        .collect();
    format!("[ubb-{version}-{flag_str}$]")
}

#[cfg(test)]
mod tests {
    use super::*;

    mod properties;

    #[test]
    fn parse_bpq_sid() {
        assert_eq!(
            parse_sid("[ubb-5.0.0-FHB$]"),
            Some(SidFlags::BLOCKED | SidFlags::HIERARCHICAL | SidFlags::COMPRESSED)
        );
    }

    #[test]
    fn parse_fbb_sid() {
        assert_eq!(
            parse_sid("[FBB-7.0.10-FHB$]"),
            Some(SidFlags::BLOCKED | SidFlags::HIERARCHICAL | SidFlags::COMPRESSED)
        );
    }

    #[test]
    fn parse_rms_sid() {
        // B2FHIM$ — B=compressed, 2=B2, F=blocked, H=hierarchical, I/M=unknown (ignored), $=MBL
        assert_eq!(
            parse_sid("[RMS Express-1.5.43.0-B2FHIM$]"),
            Some(SidFlags::BLOCKED | SidFlags::HIERARCHICAL | SidFlags::COMPRESSED | SidFlags::B2)
        );
    }

    #[test]
    fn parse_winlink_sid() {
        // B2FH$ — B=compressed, 2=B2, F=blocked, H=hierarchical, $=MBL
        assert_eq!(
            parse_sid("[WL2K-4.0-B2FH$]"),
            Some(SidFlags::BLOCKED | SidFlags::HIERARCHICAL | SidFlags::COMPRESSED | SidFlags::B2)
        );
    }

    #[test]
    fn a_linbpq_sid_offers_blocked_compressed_b1_and_b2_forwarding() {
        assert_eq!(
            parse_sid("[BPQ-6.0.24.1-B12FWIHJM$]"),
            Some(
                SidFlags::BLOCKED
                    | SidFlags::HIERARCHICAL
                    | SidFlags::COMPRESSED
                    | SidFlags::B1
                    | SidFlags::B2
            )
        );
    }

    #[test]
    fn parse_b1_sid() {
        assert_eq!(
            parse_sid("[TestBBS-1.0-FHB1$]"),
            Some(SidFlags::BLOCKED | SidFlags::HIERARCHICAL | SidFlags::COMPRESSED | SidFlags::B1)
        );
    }

    #[test]
    fn missing_brackets_returns_none() {
        assert!(parse_sid("ubbnode-5.0.0-FHB$").is_none());
        assert!(parse_sid("[ubb-5.0.0-FHB$").is_none());
        assert!(parse_sid("ubbnode-5.0.0-FHB$]").is_none());
        assert!(parse_sid("").is_none());
    }

    #[test]
    fn a_bracketed_line_without_the_dollar_is_not_a_sid() {
        assert!(parse_sid("[]").is_none());
        assert!(parse_sid("[ubb-0.1.0-FHB2D]").is_none());
        assert_eq!(parse_sid("[$]").unwrap(), SidFlags::default());
    }

    #[test]
    fn a_partner_is_offered_1_2_and_d_as_its_block_allows() {
        let version = env!("CARGO_PKG_VERSION");
        let mut partner = ForwardRemoteConfig::new("W1AW".parse::<urf::station::Id>().unwrap());
        assert_eq!(SidFlags::offered_to(Some(&partner)).line(), format!("[ubb-{version}-FHB$]"));
        partner.forwarding =
            Forwarding::Fbb { allow_b1: false, allow_b2: false, allow_didadit: true };
        assert_eq!(SidFlags::offered_to(Some(&partner)).line(), format!("[ubb-{version}-FHBD$]"));
        partner.forwarding =
            Forwarding::Fbb { allow_b1: true, allow_b2: false, allow_didadit: true };
        assert_eq!(SidFlags::offered_to(Some(&partner)).line(), format!("[ubb-{version}-FHB1D$]"));
        partner.forwarding =
            Forwarding::Fbb { allow_b1: false, allow_b2: true, allow_didadit: true };
        assert_eq!(SidFlags::offered_to(Some(&partner)).line(), format!("[ubb-{version}-FHB2D$]"));
        partner.forwarding =
            Forwarding::Fbb { allow_b1: true, allow_b2: true, allow_didadit: true };
        assert_eq!(SidFlags::offered_to(Some(&partner)).line(), format!("[ubb-{version}-FHB12D$]"));
        partner.forwarding =
            Forwarding::Fbb { allow_b1: false, allow_b2: true, allow_didadit: false };
        assert_eq!(SidFlags::offered_to(Some(&partner)).line(), format!("[ubb-{version}-FHB2$]"));
    }

    #[test]
    fn only_a_partner_whose_block_allows_it_is_offered_didadit() {
        let fbb = ForwardRemoteConfig::new("W1AW".parse::<urf::station::Id>().unwrap());
        assert!(!SidFlags::offered_to(Some(&fbb)).contains(SidFlags::DIDADIT));
        let mbl = ForwardRemoteConfig {
            forwarding: Forwarding::Mbl { ctrl_z: true },
            ..ForwardRemoteConfig::new("W1AW".parse::<urf::station::Id>().unwrap())
        };
        assert!(!SidFlags::offered_to(Some(&mbl)).contains(SidFlags::DIDADIT));
        assert!(!SidFlags::offered_to(None).contains(SidFlags::DIDADIT));
    }

    #[test]
    fn an_offer_is_open_for_the_partners_con_timeout() {
        let partner = ForwardRemoteConfig {
            con_timeout: Duration::from_secs(30),
            ..ForwardRemoteConfig::new("W1AW".parse::<urf::station::Id>().unwrap())
        };
        assert_eq!(Offer::to(Some(&partner)).open_for, Duration::from_secs(30));
        assert_eq!(Offer::to(None).open_for, Duration::from_secs(120));
    }

    #[test]
    fn an_offer_has_the_largest_block_of_the_partner() {
        let partner = ForwardRemoteConfig {
            max_fbb_block_size: 2_000,
            ..ForwardRemoteConfig::new("W1AW".parse::<urf::station::Id>().unwrap())
        };
        assert_eq!(Offer::to(Some(&partner)).max_block_size, 2_000);
        assert_eq!(Offer::to(None).max_block_size, 10_000);
    }

    #[test]
    fn a_caller_no_block_names_is_offered_blocked_compressed_forwarding() {
        let version = env!("CARGO_PKG_VERSION");
        assert_eq!(SidFlags::offered_to(None).line(), format!("[ubb-{version}-FHB$]"));
    }

    fn ours() -> SidFlags {
        parse_sid("[ubb-0.1.0-FHB1$]").unwrap()
    }

    #[test]
    fn two_b2_sids_agree_on_b2() {
        let ours = parse_sid("[ubb-0.1.0-FHB12D$]").unwrap();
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
        let flags = SidFlags::BLOCKED | SidFlags::HIERARCHICAL | SidFlags::COMPRESSED;
        let sid = generate_sid("2.0.0", flags);
        assert_eq!(sid, "[ubb-2.0.0-FHB$]");

        let parsed = parse_sid(&sid).unwrap();
        assert_eq!(parsed, flags);
    }

    #[test]
    fn roundtrip_all_flags() {
        let flags = SidFlags::BLOCKED
            | SidFlags::HIERARCHICAL
            | SidFlags::COMPRESSED
            | SidFlags::B1
            | SidFlags::B2
            | SidFlags::DIDADIT;
        let sid = generate_sid("1.0", flags);
        assert_eq!(sid, "[ubb-1.0-FHB12D$]");

        let parsed = parse_sid(&sid).unwrap();
        assert_eq!(parsed, flags);
    }

    #[test]
    fn generate_no_flags() {
        let flags = SidFlags::default();
        let sid = generate_sid("0.1", flags);
        assert_eq!(sid, "[ubb-0.1-$]");
    }

    #[test]
    fn parse_with_whitespace() {
        assert_eq!(
            parse_sid("  [FBB-7.0.10-FHB$]  "),
            Some(SidFlags::BLOCKED | SidFlags::HIERARCHICAL | SidFlags::COMPRESSED)
        );
    }

    #[test]
    fn parse_didadit_sid() {
        assert_eq!(
            parse_sid("[ubb-1.0-FHBD$]"),
            Some(
                SidFlags::BLOCKED
                    | SidFlags::HIERARCHICAL
                    | SidFlags::COMPRESSED
                    | SidFlags::DIDADIT
            )
        );
    }

    #[test]
    fn generate_didadit_flag() {
        let flags =
            SidFlags::BLOCKED | SidFlags::HIERARCHICAL | SidFlags::COMPRESSED | SidFlags::DIDADIT;
        let sid = generate_sid("1.0", flags);
        assert_eq!(sid, "[ubb-1.0-FHBD$]");
    }

    #[test]
    fn roundtrip_with_didadit() {
        let flags =
            SidFlags::BLOCKED | SidFlags::HIERARCHICAL | SidFlags::COMPRESSED | SidFlags::DIDADIT;
        let sid = generate_sid("0.1", flags);
        assert_eq!(sid, "[ubb-0.1-FHBD$]");

        let parsed = parse_sid(&sid).unwrap();
        assert_eq!(parsed, flags);
    }

    #[test]
    fn a_partner_forwarded_mbl_style_is_offered_neither_blocks_nor_compression() {
        let mbl = ForwardRemoteConfig {
            forwarding: Forwarding::Mbl { ctrl_z: false },
            ..ForwardRemoteConfig::new("W1AW".parse::<urf::station::Id>().unwrap())
        };
        let offered = SidFlags::offered_to(Some(&mbl));
        assert!(!offered.contains(SidFlags::BLOCKED), "no F: there are no proposals to block");
        assert!(!offered.contains(SidFlags::COMPRESSED), "no B: a body goes as plain ASCII");
        assert!(!offered.contains(SidFlags::B1));
        assert!(!offered.contains(SidFlags::B2));
        assert!(!offered.contains(SidFlags::DIDADIT), "no D: a body goes as plain ASCII");
        assert!(offered.contains(SidFlags::HIERARCHICAL), "a hierarchical address is still read");

        let fbb = ForwardRemoteConfig {
            forwarding: Forwarding::Fbb { allow_b1: true, allow_b2: false, allow_didadit: true },
            ..ForwardRemoteConfig::new("W1AW".parse::<urf::station::Id>().unwrap())
        };
        let offered = SidFlags::offered_to(Some(&fbb));
        assert!(offered.contains(SidFlags::BLOCKED));
        assert!(offered.contains(SidFlags::COMPRESSED));
        assert!(offered.contains(SidFlags::B1));
    }
}
