// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 The ubpq-rs authors

//! BBS command lexer using [`logos`].
//!
//! Tokenises a BBS command line into typed tokens with case-insensitive
//! abbreviation resolution.  Each command keyword is a separate variant
//! with a minimum-prefix regex; logos priority attributes resolve
//! collisions when two patterns could match the same span.
//!
//! The token stream is consumed by the winnow-based dispatcher in
//! [`super::TextUi::dispatch`].

use logos::Logos;

/// BBS command tokens.
///
/// Command keywords are matched case-insensitively with minimum-prefix
/// rules encoded as regex alternations.  The `priority` attribute
/// resolves ties when two patterns could match the same span.
#[derive(Logos, Debug, Clone, PartialEq)]
#[logos(skip r"[ \t]+")]
pub(crate) enum Token {
    // ── Value tokens ────────────────────────────────────────────────
    /// A bare identifier (callsign, parameter name, filename, etc.).
    /// Matched last — any keyword takes priority.
    #[regex(r"[A-Za-z][A-Za-z0-9/\.\-]*", |lex| lex.slice().to_owned(), priority = 1)]
    Ident(String),

    /// An unsigned decimal number.
    #[regex(r"[0-9]+", |lex| lex.slice().parse::<u32>().ok(), priority = 2)]
    Number(u32),

    /// Question mark (alias for HELP).
    #[token("?")]
    Question,

    /// At-sign separator for BBS addressing (`S VK2DOT @ BBS`).
    #[token("@")]
    At,

    // ── Disconnect / Navigation ─────────────────────────────────────
    /// BYE command (min 1: B..BYE).
    #[regex(r"(?i:B(?:Y(?:E)?)?)", priority = 6)]
    Bye,

    /// QUIT command (min 1: Q..QUIT).
    #[regex(r"(?i:Q(?:U(?:I(?:T)?)?)?)", priority = 6)]
    Quit,

    /// HELP command (min 1: H..HELP).
    #[regex(r"(?i:H(?:E(?:L(?:P)?)?)?)", priority = 6)]
    Help,

    // ── Send family ─────────────────────────────────────────────────
    /// SP — Send Personal (explicit two-letter form).
    #[regex(r"(?i:SP)", priority = 8)]
    SendPersonal,

    /// SB — Send Bulletin.
    #[regex(r"(?i:SB)", priority = 8)]
    SendBulletin,

    /// ST — Send Traffic.
    #[regex(r"(?i:ST)", priority = 8)]
    SendTraffic,

    /// S alone — alias for Send Personal.
    #[regex(r"(?i:S)", priority = 6)]
    Send,

    // ── Read / Kill ─────────────────────────────────────────────────
    /// READ command (min 1: R..READ).
    #[regex(r"(?i:R(?:E(?:A(?:D)?)?)?)", priority = 6)]
    Read,

    /// KILL command (min 1: K..KILL).
    #[regex(r"(?i:K(?:I(?:L(?:L)?)?)?)", priority = 6)]
    Kill,

    // ── List family ─────────────────────────────────────────────────
    /// LM — List Mine.
    #[regex(r"(?i:LM)", priority = 8)]
    ListMine,

    /// LN — List New.
    #[regex(r"(?i:LN)", priority = 8)]
    ListNew,

    /// LB — List Bulletins.
    #[regex(r"(?i:LB)", priority = 8)]
    ListBulletins,

    /// LT — List To.
    #[regex(r"(?i:LT)", priority = 8)]
    ListTo,

    /// LIST command (min 1: L..LIST).
    #[regex(r"(?i:L(?:I(?:S(?:T)?)?)?)", priority = 6)]
    List,

    // ── Profile commands ────────────────────────────────────────────
    /// NAME command (min 2: NA..NAME).
    #[regex(r"(?i:NA(?:M(?:E)?)?)", priority = 8)]
    Name,

    /// HOMEBBS command (min 2: HO..HOMEBBS).
    #[regex(r"(?i:HO(?:M(?:E(?:B(?:B(?:S)?)?)?)?)?)", priority = 8)]
    HomeBbs,

    /// QTH command (min 2: QT..QTH).
    #[regex(r"(?i:QT(?:H)?)", priority = 8)]
    Qth,

    /// ZIP command (min 2: ZI..ZIP).
    #[regex(r"(?i:ZI(?:P)?)", priority = 8)]
    Zip,

    /// PASSWORD command (min 2: PA..PASSWORD).
    #[regex(r"(?i:PA(?:S(?:S(?:W(?:O(?:R(?:D)?)?)?)?)?)?)", priority = 8)]
    Password,

    /// PROFILE command (min 2: PR..PROFILE).
    #[regex(r"(?i:PR(?:O(?:F(?:I(?:L(?:E)?)?)?)?)?)", priority = 8)]
    Profile,

    // ── DIDADIT file transfer ───────────────────────────────────────
    /// DDU — DIDADIT upload.
    #[regex(r"(?i:DDU)", priority = 10)]
    DidaditUpload,

    /// DD — DIDADIT download.
    #[regex(r"(?i:DD)", priority = 8)]
    DidaditDownload,
}

/// Tokenise a BBS command line.
///
/// Unrecognised characters produce lexer errors which are silently
/// skipped — the dispatcher reports unknown commands instead.
pub(crate) fn lex(input: &str) -> Vec<Token> {
    Token::lexer(input).filter_map(|r| r.ok()).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Helper: lex and return the first token.
    fn first(input: &str) -> Token {
        let tokens = lex(input);
        assert!(!tokens.is_empty(), "no tokens for {input:?}");
        tokens.into_iter().next().unwrap()
    }

    // ── Disconnect / navigation ─────────────────────────────────────

    #[test]
    fn bye_abbreviations() {
        assert_eq!(first("B"), Token::Bye);
        assert_eq!(first("BY"), Token::Bye);
        assert_eq!(first("BYE"), Token::Bye);
        assert_eq!(first("bye"), Token::Bye);
    }

    #[test]
    fn quit_abbreviations() {
        assert_eq!(first("Q"), Token::Quit);
        assert_eq!(first("QU"), Token::Quit);
        assert_eq!(first("QUIT"), Token::Quit);
        assert_eq!(first("quit"), Token::Quit);
    }

    #[test]
    fn help_abbreviations() {
        assert_eq!(first("H"), Token::Help);
        assert_eq!(first("HE"), Token::Help);
        assert_eq!(first("HELP"), Token::Help);
        assert_eq!(first("help"), Token::Help);
    }

    #[test]
    fn question_mark() {
        assert_eq!(first("?"), Token::Question);
    }

    // ── Send family ─────────────────────────────────────────────────

    #[test]
    fn send_alone() {
        assert_eq!(first("S"), Token::Send);
        assert_eq!(first("s"), Token::Send);
    }

    #[test]
    fn send_personal() {
        assert_eq!(first("SP"), Token::SendPersonal);
        assert_eq!(first("sp"), Token::SendPersonal);
    }

    #[test]
    fn send_bulletin() {
        assert_eq!(first("SB"), Token::SendBulletin);
        assert_eq!(first("sb"), Token::SendBulletin);
    }

    #[test]
    fn send_traffic() {
        assert_eq!(first("ST"), Token::SendTraffic);
        assert_eq!(first("st"), Token::SendTraffic);
    }

    #[test]
    fn s_does_not_shadow_sp_sb_st() {
        // S alone matches Send; SP/SB/ST match their specific tokens
        // because logos picks the longest match.
        assert_eq!(first("S"), Token::Send);
        assert_eq!(first("SP"), Token::SendPersonal);
        assert_eq!(first("SB"), Token::SendBulletin);
        assert_eq!(first("ST"), Token::SendTraffic);
    }

    // ── Read / Kill ─────────────────────────────────────────────────

    #[test]
    fn read_abbreviations() {
        assert_eq!(first("R"), Token::Read);
        assert_eq!(first("RE"), Token::Read);
        assert_eq!(first("REA"), Token::Read);
        assert_eq!(first("READ"), Token::Read);
        assert_eq!(first("read"), Token::Read);
    }

    #[test]
    fn kill_abbreviations() {
        assert_eq!(first("K"), Token::Kill);
        assert_eq!(first("KI"), Token::Kill);
        assert_eq!(first("KIL"), Token::Kill);
        assert_eq!(first("KILL"), Token::Kill);
        assert_eq!(first("kill"), Token::Kill);
    }

    // ── List family ─────────────────────────────────────────────────

    #[test]
    fn list_abbreviations() {
        assert_eq!(first("L"), Token::List);
        assert_eq!(first("LI"), Token::List);
        assert_eq!(first("LIS"), Token::List);
        assert_eq!(first("LIST"), Token::List);
    }

    #[test]
    fn list_mine() {
        assert_eq!(first("LM"), Token::ListMine);
        assert_eq!(first("lm"), Token::ListMine);
    }

    #[test]
    fn list_new() {
        assert_eq!(first("LN"), Token::ListNew);
    }

    #[test]
    fn list_bulletins() {
        assert_eq!(first("LB"), Token::ListBulletins);
    }

    #[test]
    fn list_to() {
        assert_eq!(first("LT"), Token::ListTo);
    }

    #[test]
    fn list_does_not_shadow_subcommands() {
        assert_eq!(first("L"), Token::List);
        assert_eq!(first("LM"), Token::ListMine);
        assert_eq!(first("LN"), Token::ListNew);
        assert_eq!(first("LB"), Token::ListBulletins);
        assert_eq!(first("LT"), Token::ListTo);
    }

    // ── Profile commands ────────────────────────────────────────────

    #[test]
    fn name_abbreviations() {
        assert_eq!(first("NA"), Token::Name);
        assert_eq!(first("NAM"), Token::Name);
        assert_eq!(first("NAME"), Token::Name);
    }

    #[test]
    fn homebbs_abbreviations() {
        assert_eq!(first("HO"), Token::HomeBbs);
        assert_eq!(first("HOM"), Token::HomeBbs);
        assert_eq!(first("HOME"), Token::HomeBbs);
        assert_eq!(first("HOMEBBS"), Token::HomeBbs);
    }

    #[test]
    fn help_vs_homebbs() {
        // H → Help (HO requires two chars for HomeBbs).
        assert_eq!(first("H"), Token::Help);
        assert_eq!(first("HO"), Token::HomeBbs);
    }

    #[test]
    fn qth_abbreviations() {
        assert_eq!(first("QT"), Token::Qth);
        assert_eq!(first("QTH"), Token::Qth);
    }

    #[test]
    fn zip_abbreviations() {
        assert_eq!(first("ZI"), Token::Zip);
        assert_eq!(first("ZIP"), Token::Zip);
    }

    #[test]
    fn password_abbreviations() {
        assert_eq!(first("PA"), Token::Password);
        assert_eq!(first("PAS"), Token::Password);
        assert_eq!(first("PASS"), Token::Password);
        assert_eq!(first("PASSWORD"), Token::Password);
    }

    #[test]
    fn profile_abbreviations() {
        assert_eq!(first("PR"), Token::Profile);
        assert_eq!(first("PRO"), Token::Profile);
        assert_eq!(first("PROFILE"), Token::Profile);
    }

    #[test]
    fn password_vs_profile() {
        // PA → Password, PR → Profile — no collision.
        assert_eq!(first("PA"), Token::Password);
        assert_eq!(first("PR"), Token::Profile);
    }

    // ── DIDADIT ─────────────────────────────────────────────────────

    #[test]
    fn didadit_download() {
        assert_eq!(first("DD"), Token::DidaditDownload);
        assert_eq!(first("dd"), Token::DidaditDownload);
    }

    #[test]
    fn didadit_upload() {
        assert_eq!(first("DDU"), Token::DidaditUpload);
        assert_eq!(first("ddu"), Token::DidaditUpload);
    }

    #[test]
    fn dd_vs_ddu() {
        assert_eq!(first("DD"), Token::DidaditDownload);
        assert_eq!(first("DDU"), Token::DidaditUpload);
    }

    // ── Value tokens ────────────────────────────────────────────────

    #[test]
    fn ident_token() {
        assert_eq!(first("VK2DOT"), Token::Ident("VK2DOT".into()));
    }

    #[test]
    fn ident_with_dots() {
        // Hierarchical BBS addresses.
        assert_eq!(first("vk2rza.nsw.aus.oc"), Token::Ident("vk2rza.nsw.aus.oc".into()));
    }

    #[test]
    fn number_token() {
        assert_eq!(first("42"), Token::Number(42));
    }

    #[test]
    fn at_token() {
        assert_eq!(first("@"), Token::At);
    }

    // ── Multi-token sequences ───────────────────────────────────────

    #[test]
    fn send_with_at_bbs() {
        let tokens = lex("S VK2DOT @ vk2rza.nsw.aus.oc");
        assert_eq!(
            tokens,
            vec![
                Token::Send,
                Token::Ident("VK2DOT".into()),
                Token::At,
                Token::Ident("vk2rza.nsw.aus.oc".into()),
            ]
        );
    }

    #[test]
    fn read_with_number() {
        let tokens = lex("R 42");
        assert_eq!(tokens, vec![Token::Read, Token::Number(42)]);
    }

    #[test]
    fn name_multi_word() {
        let tokens = lex("NAME John Smith");
        assert_eq!(
            tokens,
            vec![Token::Name, Token::Ident("John".into()), Token::Ident("Smith".into()),]
        );
    }

    #[test]
    fn list_with_count() {
        let tokens = lex("L 10");
        assert_eq!(tokens, vec![Token::List, Token::Number(10)]);
    }

    #[test]
    fn unknown_word_is_ident() {
        // Words that don't match any command pattern become Ident.
        assert_eq!(first("XYZZY"), Token::Ident("XYZZY".into()));
    }

    #[test]
    fn case_insensitive() {
        assert_eq!(first("help"), Token::Help);
        assert_eq!(first("HELP"), Token::Help);
        assert_eq!(first("Help"), Token::Help);
    }
}
