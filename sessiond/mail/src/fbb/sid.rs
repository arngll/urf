// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 The ubpq-rs authors
// Portions derived from LinBPQ/BPQ32, Copyright 2000-2026 John Wiseman (G8BPQ)

//! SID (System ID) parsing and generation.
//!
//! The SID is a bracketed string exchanged at the start of an FBB forwarding
//! session. It identifies the software and advertises protocol capabilities.
//!
//! Format: `[Software-Version-Flags]`
//!
//! Example: `[ubpq-2.0.0-FHB$]`
//!
//! The flags portion (after the last `-`) contains single-character capability
//! indicators.

/// SID capability flags parsed from the SID string.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct SidFlags {
    /// `F` — FBB compressed forwarding supported.
    pub fbb_compressed: bool,
    /// `H` — hierarchical addresses supported.
    pub hierarchical: bool,
    /// `B` — FBB blocked protocol (multi-proposal batches).
    pub fbb_blocked: bool,
    /// `$` — indicates an MBL-like system.
    pub mbl_compat: bool,
    /// `1` — B1 (LZH) compression supported.
    pub b1_lzh: bool,
    /// `2` — B2 (Winlink) protocol supported.
    pub b2: bool,
    /// `D` — DIDADIT block transfer protocol supported.
    pub didadit: bool,
}

/// Parse a SID string like `[ubpq-5.0.0-FHB$]` or `[FBB-7.0.10-FHB$]`.
///
/// Returns `None` if the brackets are missing or the string is empty.
pub fn parse_sid(s: &str) -> Option<SidFlags> {
    let s = s.trim();
    if !s.starts_with('[') || !s.ends_with(']') {
        return None;
    }
    let inner = &s[1..s.len() - 1];
    if inner.is_empty() {
        return Some(SidFlags::default());
    }

    // The flags are after the last '-'.
    let flags_str = inner.rsplit('-').next().unwrap_or("");

    let mut flags = SidFlags::default();
    for c in flags_str.chars() {
        match c {
            'F' => flags.fbb_compressed = true,
            'H' => flags.hierarchical = true,
            'B' => flags.fbb_blocked = true,
            '$' => flags.mbl_compat = true,
            '1' => flags.b1_lzh = true,
            '2' => flags.b2 = true,
            'D' => flags.didadit = true,
            _ => {} // ignore unknown flags
        }
    }
    Some(flags)
}

/// Generate a SID string from software name, version, and capability flags.
///
/// Returns a bracketed string like `[ubpq-2.0.0-FHB$]`.
pub fn generate_sid(software: &str, version: &str, flags: &SidFlags) -> String {
    let mut flag_str = String::new();
    if flags.fbb_compressed {
        flag_str.push('F');
    }
    if flags.hierarchical {
        flag_str.push('H');
    }
    if flags.fbb_blocked {
        flag_str.push('B');
    }
    if flags.b1_lzh {
        flag_str.push('1');
    }
    if flags.b2 {
        flag_str.push('2');
    }
    if flags.didadit {
        flag_str.push('D');
    }
    if flags.mbl_compat {
        flag_str.push('$');
    }
    format!("[{software}-{version}-{flag_str}]")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_bpq_sid() {
        let flags = parse_sid("[ubpq-5.0.0-FHB$]").unwrap();
        assert!(flags.fbb_compressed);
        assert!(flags.hierarchical);
        assert!(flags.fbb_blocked);
        assert!(flags.mbl_compat);
        assert!(!flags.b1_lzh);
        assert!(!flags.b2);
    }

    #[test]
    fn parse_fbb_sid() {
        let flags = parse_sid("[FBB-7.0.10-FHB$]").unwrap();
        assert!(flags.fbb_compressed);
        assert!(flags.hierarchical);
        assert!(flags.fbb_blocked);
        assert!(flags.mbl_compat);
    }

    #[test]
    fn parse_rms_sid() {
        // B2FHIM$ — B=blocked, 2=B2, F=FBB, H=hierarchical, I/M=unknown (ignored), $=MBL
        let flags = parse_sid("[RMS Express-1.5.43.0-B2FHIM$]").unwrap();
        assert!(flags.fbb_compressed);
        assert!(flags.hierarchical);
        assert!(flags.fbb_blocked);
        assert!(flags.b2);
        assert!(flags.mbl_compat);
        assert!(!flags.b1_lzh);
    }

    #[test]
    fn parse_winlink_sid() {
        // B2FH$ — B=blocked, 2=B2, F=FBB, H=hierarchical, $=MBL
        let flags = parse_sid("[WL2K-4.0-B2FH$]").unwrap();
        assert!(flags.fbb_compressed);
        assert!(flags.hierarchical);
        assert!(flags.fbb_blocked);
        assert!(flags.b2);
        assert!(flags.mbl_compat);
    }

    #[test]
    fn parse_b1_sid() {
        let flags = parse_sid("[TestBBS-1.0-FHB1$]").unwrap();
        assert!(flags.fbb_compressed);
        assert!(flags.hierarchical);
        assert!(flags.fbb_blocked);
        assert!(flags.b1_lzh);
        assert!(flags.mbl_compat);
    }

    #[test]
    fn missing_brackets_returns_none() {
        assert!(parse_sid("ubpq-5.0.0-FHB$").is_none());
        assert!(parse_sid("[ubpq-5.0.0-FHB$").is_none());
        assert!(parse_sid("ubpq-5.0.0-FHB$]").is_none());
        assert!(parse_sid("").is_none());
    }

    #[test]
    fn empty_brackets() {
        let flags = parse_sid("[]").unwrap();
        assert_eq!(flags, SidFlags::default());
    }

    #[test]
    fn roundtrip() {
        let flags = SidFlags {
            fbb_compressed: true,
            hierarchical: true,
            fbb_blocked: true,
            mbl_compat: true,
            b1_lzh: false,
            b2: false,
            didadit: false,
        };
        let sid = generate_sid("ubpq", "2.0.0", &flags);
        assert_eq!(sid, "[ubpq-2.0.0-FHB$]");

        let parsed = parse_sid(&sid).unwrap();
        assert_eq!(parsed, flags);
    }

    #[test]
    fn roundtrip_all_flags() {
        let flags = SidFlags {
            fbb_compressed: true,
            hierarchical: true,
            fbb_blocked: true,
            mbl_compat: true,
            b1_lzh: true,
            b2: true,
            didadit: true,
        };
        let sid = generate_sid("Test", "1.0", &flags);
        assert_eq!(sid, "[Test-1.0-FHB12D$]");

        let parsed = parse_sid(&sid).unwrap();
        assert_eq!(parsed, flags);
    }

    #[test]
    fn generate_no_flags() {
        let flags = SidFlags::default();
        let sid = generate_sid("Bare", "0.1", &flags);
        assert_eq!(sid, "[Bare-0.1-]");
    }

    #[test]
    fn parse_with_whitespace() {
        let flags = parse_sid("  [FBB-7.0.10-FHB$]  ").unwrap();
        assert!(flags.fbb_compressed);
        assert!(flags.hierarchical);
        assert!(flags.fbb_blocked);
    }

    #[test]
    fn parse_didadit_sid() {
        let flags = parse_sid("[ubpq-1.0-FHBD$]").unwrap();
        assert!(flags.fbb_compressed);
        assert!(flags.hierarchical);
        assert!(flags.fbb_blocked);
        assert!(flags.didadit);
        assert!(flags.mbl_compat);
        assert!(!flags.b2);
    }

    #[test]
    fn generate_didadit_flag() {
        let flags = SidFlags {
            fbb_compressed: true,
            hierarchical: true,
            fbb_blocked: true,
            didadit: true,
            ..Default::default()
        };
        let sid = generate_sid("Test", "1.0", &flags);
        assert!(sid.contains('D'));
        assert_eq!(sid, "[Test-1.0-FHBD]");
    }

    #[test]
    fn roundtrip_with_didadit() {
        let flags = SidFlags {
            fbb_compressed: true,
            hierarchical: true,
            fbb_blocked: true,
            didadit: true,
            mbl_compat: true,
            ..Default::default()
        };
        let sid = generate_sid("UBPQ64", "0.1", &flags);
        assert_eq!(sid, "[UBPQ64-0.1-FHBD$]");

        let parsed = parse_sid(&sid).unwrap();
        assert_eq!(parsed, flags);
    }
}
