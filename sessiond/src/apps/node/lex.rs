// SPDX-License-Identifier: MIT
// Copyright (C) 2026 The ubpq-rs authors
// Portions derived from LinBPQ/BPQ32, Copyright 2000-2026 John Wiseman (G8BPQ)

//! Command lexer using [`logos`].
//!
//! Resolves case-insensitive abbreviated command keywords into unambiguous
//! [`Token`] variants.  Priority attributes ensure that overlapping prefixes
//! (e.g. PORTS vs PORTVAL, MH* family) are disambiguated at lex time rather
//! than in the parser.  Value tokens (`Ident`, `Digits`, `Comma`) pass
//! through to the parser for argument extraction.
//!
//! The single entry point is [`lex`], which tokenises a full command line.

use logos::Logos;

/// Tokens produced by the command lexer.
///
/// Command keywords are matched case-insensitively with minimum-prefix
/// rules encoded as regex alternations.  The `priority` attribute resolves
/// ties when two patterns could match the same span.
#[derive(Logos, Debug, Clone, PartialEq)]
#[logos(skip r"[ \t]+")]
pub enum Token {
    // ── Value tokens ────────────────────────────────────────────────
    /// A bare identifier (callsign, parameter name, etc.).
    /// Matched last — any keyword takes priority.
    #[regex(r"[A-Za-z0-9][A-Za-z0-9/\-]*", |lex| lex.slice().to_owned(), priority = 1)]
    Ident(String),

    /// A run of decimal digits, kept as typed.
    #[regex(r"[0-9]+", |lex| lex.slice().to_owned(), priority = 2)]
    Digits(String),

    /// Comma separator (used in LISTEN port lists, digi paths, etc.).
    #[token(",")]
    Comma,

    /// Question mark (alias for HELP).
    #[token("?")]
    Question,

    // ── Sub-command keywords ────────────────────────────────────────
    /// SET sub-command (ROUTES SET, etc.).
    #[regex(r"(?i:SET)", priority = 5)]
    Set,

    /// LOCK sub-command (ROUTES LOCK).
    #[regex(r"(?i:LOCK)", priority = 5)]
    Lock,

    /// CLEAR sub-command (ROUTES CLEAR).
    #[regex(r"(?i:CLEAR)", priority = 5)]
    Clear,

    /// RESET sub-command (LINKS RESET).
    #[regex(r"(?i:RESET)", priority = 5)]
    Reset,

    /// OFF sub-command (LISTEN OFF).
    #[regex(r"(?i:OFF)", priority = 5)]
    Off,

    /// VIA keyword (CONNECT ... VIA, UNPROTO ... VIA).
    #[regex(r"(?i:VIA)", priority = 5)]
    Via,

    /// ADD sub-command.
    #[regex(r"(?i:ADD)", priority = 5)]
    Add,

    /// DEL sub-command.
    #[regex(r"(?i:DEL)", priority = 5)]
    Del,

    // ── Command keywords ────────────────────────────────────────────
    //
    // Ordered by priority to resolve prefix collisions.
    // Higher priority numbers win when two patterns match the same length.

    // --- S* family: longest first to avoid shadows ---
    /// STARTPORT command (min 6: STARTP..STARTPORT).
    #[regex(r"(?i:STARTP(?:O(?:R(?:T)?)?)?)", priority = 12)]
    StartPort,

    /// STARTCMS command (exact match).
    #[regex(r"(?i:STARTCMS)", priority = 13)]
    StartCms,

    /// STOPPORT command (min 5: STOPP..STOPPORT).
    #[regex(r"(?i:STOPP(?:O(?:R(?:T)?)?)?)", priority = 12)]
    StopPort,

    /// STOPCMS command (exact match).
    #[regex(r"(?i:STOPCMS)", priority = 13)]
    StopCms,

    /// SWITCHVAL command (min 3: SWI..SWITCHVAL).
    #[regex(r"(?i:SWI(?:T(?:C(?:H(?:V(?:A(?:L)?)?)?)?)?)?)", priority = 10)]
    SwitchVal,

    /// SAVENODES command (min 5: SAVEN..SAVENODES).
    #[regex(r"(?i:SAVEN(?:O(?:D(?:E(?:S)?)?)?)?)", priority = 12)]
    SaveNodes,

    /// SAVEMH command (min 5: SAVEM..SAVEMH).
    #[regex(r"(?i:SAVEM(?:H)?)", priority = 12)]
    SaveMheard,

    /// SENDNODES command (min 5: SENDN..SENDNODES).
    #[regex(r"(?i:SENDN(?:O(?:D(?:E(?:S)?)?)?)?)", priority = 12)]
    SendNodes,

    /// SENDRIF command (min 5: SENDR..SENDRIF).
    #[regex(r"(?i:SENDR(?:I(?:F)?)?)", priority = 12)]
    SendRif,

    /// STATS command (min 2: ST..STATS).
    #[regex(r"(?i:ST(?:A(?:T(?:S)?)?)?)", priority = 8)]
    Stats,

    // --- P* family ---
    /// PORTVAL command (min 5: PORTV..PORTVAL).
    #[regex(r"(?i:PORTV(?:A(?:L)?)?)", priority = 12)]
    PortVal,

    /// POLLNODES command (min 5: POLLN..POLLNODES).
    #[regex(r"(?i:POLLN(?:O(?:D(?:E(?:S)?)?)?)?)", priority = 12)]
    PollNodes,

    /// PORTS command (min 1: P..PORTS, but not PORTV/POLLN/PACL/PASS/PING).
    /// This matches P, PO, POR, PORT, PORTS — but logos priority ensures
    /// longer specific matches (PORTVAL, POLLNODES, etc.) win.
    #[regex(r"(?i:P(?:O(?:R(?:T(?:S)?)?)?)?)", priority = 6)]
    Ports,

    /// PACLEN command (min 3: PAC..PACLEN).
    #[regex(r"(?i:PAC(?:L(?:E(?:N)?)?)?)", priority = 10)]
    Paclen,

    /// PASSWORD command (min 4: PASS..PASSWORD).
    #[regex(r"(?i:PASS(?:W(?:O(?:R(?:D)?)?)?)?)", priority = 11)]
    Password,

    /// PING command (min 3: PIN..PING).
    #[regex(r"(?i:PIN(?:G)?)", priority = 10)]
    Ping,

    // --- R* family ---
    /// RESTARTTNC command (min 8: RESTARTT..RESTARTTNC).
    #[regex(r"(?i:RESTARTT(?:N(?:C)?)?)", priority = 15)]
    RestartTnc,

    /// RESTART command (min 4: REST..RESTART, but not RESTARTTNC).
    #[regex(r"(?i:REST(?:A(?:R(?:T)?)?)?)", priority = 11)]
    Restart,

    /// REBOOT command (min 3: REB..REBOOT).
    #[regex(r"(?i:REB(?:O(?:O(?:T)?)?)?)", priority = 10)]
    Reboot,

    /// RIGRECONFIG command (min 6: RIGREC..RIGRECONFIG).
    #[regex(r"(?i:RIGREC(?:O(?:N(?:F(?:I(?:G)?)?)?)?)?)", priority = 13)]
    RigReconfig,

    /// RADIO command (min 5: RADIO).
    #[regex(r"(?i:RADIO)", priority = 12)]
    Radio,

    /// RESPTIME command (min 4: RESP..RESPTIME).
    #[regex(r"(?i:RESP(?:T(?:I(?:M(?:E)?)?)?)?)", priority = 11)]
    RespTime,

    /// RETRIES command (min 3: RET..RETRIES).
    #[regex(r"(?i:RET(?:R(?:I(?:E(?:S)?)?)?)?)", priority = 10)]
    Retries,

    /// ROUTES command (min 1: R..ROUTES, but not REST/REB/RIG/RAD/RESP/RET).
    #[regex(r"(?i:R(?:O(?:U(?:T(?:E(?:S)?)?)?)?)?)", priority = 6)]
    Routes,

    // --- N* family ---
    /// NODES command (min 1: N..NODES).
    #[regex(r"(?i:N(?:O(?:D(?:E(?:S)?)?)?)?)", priority = 6)]
    Nodes,

    /// NRR command (exact match).
    #[regex(r"(?i:NRR)", priority = 10)]
    Nrr,

    /// NAT command (min 3: NAT).
    #[regex(r"(?i:NAT)", priority = 10)]
    Nat,

    /// NC command (exact match, alias for CONNECT).
    #[regex(r"(?i:NC)", priority = 10)]
    Nc,

    // --- C* family ---
    /// CONNECT command (min 1: C..CONNECT, but not CH/CMS/CAL/CQ).
    #[regex(r"(?i:C(?:O(?:N(?:N(?:E(?:C(?:T)?)?)?)?)?)?)", priority = 6)]
    Connect,

    /// CHAT command (min 2: CH..CHAT).
    #[regex(r"(?i:CH(?:A(?:T)?)?)", priority = 8)]
    Chat,

    /// CMS command (exact match).
    #[regex(r"(?i:CMS)", priority = 10)]
    Cms,

    /// CAL command (exact match).
    #[regex(r"(?i:CAL)", priority = 10)]
    Cal,

    /// CQ command (exact match).
    #[regex(r"(?i:CQ)", priority = 10)]
    Cq,

    // --- B* family ---
    /// BYE command (min 1: B..BYE).
    #[regex(r"(?i:B(?:Y(?:E)?)?)", priority = 6)]
    Bye,

    /// BBS command (min 2: BB..BBS).
    #[regex(r"(?i:BB(?:S)?)", priority = 8)]
    Bbs,

    // --- MH* family (resolved by priority) ---
    /// MHUV command (exact prefix).
    #[regex(r"(?i:MHUV)", priority = 14)]
    MheardUidVerbose,

    /// MHLV command (exact prefix).
    #[regex(r"(?i:MHLV)", priority = 14)]
    MheardLocalVerbose,

    /// MHU command (3 chars, not MHUV).
    #[regex(r"(?i:MHU)", priority = 12)]
    MheardUid,

    /// MHL command (3 chars, not MHLV).
    #[regex(r"(?i:MHL)", priority = 12)]
    MheardLocal,

    /// MHV command (3 chars).
    #[regex(r"(?i:MHV)", priority = 12)]
    MheardVerbose,

    /// MHEARD command (min 2: MH..MHEARD).
    #[regex(r"(?i:MH(?:E(?:A(?:R(?:D)?)?)?)?)", priority = 8)]
    Mheard,

    // --- L* family ---
    /// LINKED command (min 6: LINKED).
    #[regex(r"(?i:LINKED)", priority = 13)]
    Linked,

    /// LISTEN command (min 3: LIS..LISTEN).
    #[regex(r"(?i:LIS(?:T(?:E(?:N)?)?)?)", priority = 10)]
    Listen,

    /// LINKS command (min 2: LI..LINKS, but not LIS).
    #[regex(r"(?i:LI(?:N(?:K(?:S)?)?)?)", priority = 8)]
    Links,

    // --- E* family ---
    /// EXTRESTART command (min 7: EXTRESTA..EXTRESTART).
    #[regex(r"(?i:EXTRESTA(?:R(?:T)?)?)", priority = 14)]
    ExtRestart,

    /// EXCLUDE command (min 3: EXC..EXCLUDE).
    #[regex(r"(?i:EXC(?:L(?:U(?:D(?:E)?)?)?)?)", priority = 10)]
    Exclude,

    // --- T* family ---
    /// TELRECONFIG command (min 6: TELREC..TELRECONFIG).
    #[regex(r"(?i:TELREC(?:O(?:N(?:F(?:I(?:G)?)?)?)?)?)", priority = 13)]
    TelReconfig,

    /// TELSTATUS command (min 4: TELS..TELSTATUS).
    #[regex(r"(?i:TELS(?:T(?:A(?:T(?:U(?:S)?)?)?)?)?)", priority = 11)]
    TelStatus,

    /// TXDELAY command (min 3: TXD..TXDELAY).
    #[regex(r"(?i:TXD(?:E(?:L(?:A(?:Y)?)?)?)?)", priority = 10)]
    TxDelay,

    // --- Single-keyword commands (no collision) ---
    /// USERS command (min 1: U..USERS).
    #[regex(r"(?i:U(?:S(?:E(?:R(?:S)?)?)?)?)", priority = 6)]
    Users,

    /// INFO command (min 1: I..INFO).
    #[regex(r"(?i:I(?:N(?:F(?:O)?)?)?)", priority = 6)]
    Info,

    /// HELP command (min 1: H..HELP).
    #[regex(r"(?i:H(?:E(?:L(?:P)?)?)?)", priority = 6)]
    Help,

    /// QUIT command (min 1: Q..QUIT, but not QTSM).
    #[regex(r"(?i:Q(?:U(?:I(?:T)?)?)?)", priority = 6)]
    Quit,

    /// MAIL command (min 2: MA..MAIL, alias for BBS).
    #[regex(r"(?i:MA(?:I(?:L)?)?)", priority = 8)]
    Mail,

    /// WP command (min 2: WP).
    #[regex(r"(?i:WP)", priority = 8)]
    Wp,

    /// MAINT command (min 2: MAINT — needs higher than MAIL).
    #[regex(r"(?i:MAINT)", priority = 10)]
    Maint,

    /// FWDSTAT command (min 4: FWDS..FWDSTAT).
    #[regex(r"(?i:FWDS(?:T(?:A(?:T)?)?)?)", priority = 11)]
    FwdStat,

    /// APRS command (min 2: AP..APRS).
    #[regex(r"(?i:AP(?:R(?:S)?)?)", priority = 8)]
    Aprs,

    /// VERSION command (min 3: VER..VERSION).
    #[regex(r"(?i:VER(?:S(?:I(?:O(?:N)?)?)?)?)", priority = 10)]
    Version,

    /// IDLETIME command (min 4: IDLE..IDLETIME).
    #[regex(r"(?i:IDLE(?:T(?:I(?:M(?:E)?)?)?)?)", priority = 11)]
    IdleTime,

    /// AGWSTATUS command (min 4: AGWS..AGWSTATUS).
    #[regex(r"(?i:AGWS(?:T(?:A(?:T(?:U(?:S)?)?)?)?)?)", priority = 11)]
    AgwStatus,

    /// FINDBUFFS command (min 4: FIND..FINDBUFFS).
    #[regex(r"(?i:FIND(?:B(?:U(?:F(?:F(?:S)?)?)?)?)?)", priority = 11)]
    FindBuffs,

    /// IPROUTE command (min 3: IPR..IPROUTE).
    #[regex(r"(?i:IPR(?:O(?:U(?:T(?:E)?)?)?)?)", priority = 10)]
    IpRoute,

    /// ARP command (min 3: ARP).
    #[regex(r"(?i:ARP)", priority = 10)]
    Arp,

    /// ATTACH command (min 6: ATTACH).
    #[regex(r"(?i:ATTACH)", priority = 13)]
    Attach,

    /// AXRESOLVER command (min 5: AXRES..AXRESOLVER).
    #[regex(r"(?i:AXRES(?:O(?:L(?:V(?:E(?:R)?)?)?)?)?)", priority = 12)]
    AxResolver,

    /// AXMHEARD command (min 4: AXMH..AXMHEARD).
    #[regex(r"(?i:AXMH(?:E(?:A(?:R(?:D)?)?)?)?)", priority = 11)]
    AxMheard,

    /// FLMSG command (exact match).
    #[regex(r"(?i:FLMSG)", priority = 12)]
    Flmsg,

    /// UNPROTO command (min 3: UNP..UNPROTO).
    #[regex(r"(?i:UNP(?:R(?:O(?:T(?:O)?)?)?)?)", priority = 10)]
    Unproto,

    /// DUMP command (min 4: DUMP).
    #[regex(r"(?i:DUMP)", priority = 11)]
    Dump,

    /// GETPORTCTEXT command (min 8: GETPORTC..GETPORTCTEXT).
    #[regex(r"(?i:GETPORTC(?:T(?:E(?:X(?:T)?)?)?)?)", priority = 15)]
    GetPortCtext,

    /// MONTOFILE command (min 5: MONTO..MONTOFILE).
    #[regex(r"(?i:MONTO(?:F(?:I(?:L(?:E)?)?)?)?)", priority = 12)]
    MonToFile,

    /// MAXFRAME command (min 4: MAXF..MAXFRAME).
    #[regex(r"(?i:MAXF(?:R(?:A(?:M(?:E)?)?)?)?)", priority = 11)]
    MaxFrame,

    /// FRACK command (min 3: FRA..FRACK).
    #[regex(r"(?i:FRA(?:C(?:K)?)?)", priority = 10)]
    Frack,

    /// KISS command (min 4: KISS).
    #[regex(r"(?i:KISS)", priority = 11)]
    Kiss,

    /// UZ7HO command (min 5: UZ7HO).
    #[regex(r"(?i:UZ7HO)", priority = 12)]
    Uz7ho,

    /// QTSM command (min 4: QTSM).
    #[regex(r"(?i:QTSM)", priority = 11)]
    Qtsm,

    /// WL2KSYSOP command (min 5: WL2KS..WL2KSYSOP).
    #[regex(r"(?i:WL2KS(?:Y(?:S(?:O(?:P)?)?)?)?)", priority = 12)]
    Wl2kSysop,

    /// VALIDCALLS command (min 6: VALIDC..VALIDCALLS).
    #[regex(r"(?i:VALIDC(?:A(?:L(?:L(?:S)?)?)?)?)", priority = 13)]
    ValidCalls,

    // --- KISS sub-parameter keywords ---
    /// PERSIST keyword (used inside KISS parameter lists).
    #[regex(r"(?i:PERSIST)", priority = 14)]
    KissPersist,

    /// SLOTTIME keyword (used inside KISS parameter lists).
    #[regex(r"(?i:SLOTTIME)", priority = 14)]
    KissSlottime,

    /// TXTAIL keyword (used inside KISS parameter lists).
    #[regex(r"(?i:TXTAIL)", priority = 14)]
    KissTxtail,
}

impl Token {
    /// Converts this token to its canonical string representation.
    ///
    /// Keyword tokens return their uppercase name, [`Ident`](Token::Ident)
    /// returns the stored value, and [`Digits`](Token::Digits) returns a
    /// decimal string.  Returns `None` for punctuation tokens
    /// ([`Comma`](Token::Comma), [`Question`](Token::Question)).
    pub fn to_ident(&self) -> Option<String> {
        match self {
            Token::Ident(s) => Some(s.clone()),
            Token::Digits(d) => Some(d.clone()),
            Token::Set => Some("SET".into()),
            Token::Lock => Some("LOCK".into()),
            Token::Clear => Some("CLEAR".into()),
            Token::Reset => Some("RESET".into()),
            Token::Off => Some("OFF".into()),
            Token::Via => Some("VIA".into()),
            Token::Add => Some("ADD".into()),
            Token::Del => Some("DEL".into()),
            Token::StartPort => Some("STARTPORT".into()),
            Token::StartCms => Some("STARTCMS".into()),
            Token::StopPort => Some("STOPPORT".into()),
            Token::StopCms => Some("STOPCMS".into()),
            Token::SwitchVal => Some("SWITCHVAL".into()),
            Token::SaveNodes => Some("SAVENODES".into()),
            Token::SaveMheard => Some("SAVEMH".into()),
            Token::SendNodes => Some("SENDNODES".into()),
            Token::SendRif => Some("SENDRIF".into()),
            Token::Stats => Some("STATS".into()),
            Token::PortVal => Some("PORTVAL".into()),
            Token::PollNodes => Some("POLLNODES".into()),
            Token::Ports => Some("PORTS".into()),
            Token::Paclen => Some("PACLEN".into()),
            Token::Password => Some("PASSWORD".into()),
            Token::Ping => Some("PING".into()),
            Token::RestartTnc => Some("RESTARTTNC".into()),
            Token::Restart => Some("RESTART".into()),
            Token::Reboot => Some("REBOOT".into()),
            Token::RigReconfig => Some("RIGRECONFIG".into()),
            Token::Radio => Some("RADIO".into()),
            Token::RespTime => Some("RESPTIME".into()),
            Token::Retries => Some("RETRIES".into()),
            Token::Routes => Some("ROUTES".into()),
            Token::Nodes => Some("NODES".into()),
            Token::Nrr => Some("NRR".into()),
            Token::Nat => Some("NAT".into()),
            Token::Nc => Some("NC".into()),
            Token::Connect => Some("CONNECT".into()),
            Token::Chat => Some("CHAT".into()),
            Token::Cms => Some("CMS".into()),
            Token::Cal => Some("CAL".into()),
            Token::Cq => Some("CQ".into()),
            Token::Bye => Some("BYE".into()),
            Token::Bbs => Some("BBS".into()),
            Token::MheardUidVerbose => Some("MHUV".into()),
            Token::MheardLocalVerbose => Some("MHLV".into()),
            Token::MheardUid => Some("MHU".into()),
            Token::MheardLocal => Some("MHL".into()),
            Token::MheardVerbose => Some("MHV".into()),
            Token::Mheard => Some("MHEARD".into()),
            Token::Linked => Some("LINKED".into()),
            Token::Listen => Some("LISTEN".into()),
            Token::Links => Some("LINKS".into()),
            Token::ExtRestart => Some("EXTRESTART".into()),
            Token::Exclude => Some("EXCLUDE".into()),
            Token::TelReconfig => Some("TELRECONFIG".into()),
            Token::TelStatus => Some("TELSTATUS".into()),
            Token::TxDelay => Some("TXDELAY".into()),
            Token::Users => Some("USERS".into()),
            Token::Info => Some("INFO".into()),
            Token::Help => Some("HELP".into()),
            Token::Quit => Some("QUIT".into()),
            Token::Mail => Some("MAIL".into()),
            Token::Wp => Some("WP".into()),
            Token::Maint => Some("MAINT".into()),
            Token::FwdStat => Some("FWDSTAT".into()),
            Token::Aprs => Some("APRS".into()),
            Token::Version => Some("VERSION".into()),
            Token::IdleTime => Some("IDLETIME".into()),
            Token::AgwStatus => Some("AGWSTATUS".into()),
            Token::FindBuffs => Some("FINDBUFFS".into()),
            Token::IpRoute => Some("IPROUTE".into()),
            Token::Arp => Some("ARP".into()),
            Token::Attach => Some("ATTACH".into()),
            Token::AxResolver => Some("AXRESOLVER".into()),
            Token::AxMheard => Some("AXMHEARD".into()),
            Token::Flmsg => Some("FLMSG".into()),
            Token::Unproto => Some("UNPROTO".into()),
            Token::Dump => Some("DUMP".into()),
            Token::GetPortCtext => Some("GETPORTCTEXT".into()),
            Token::MonToFile => Some("MONTOFILE".into()),
            Token::MaxFrame => Some("MAXFRAME".into()),
            Token::Frack => Some("FRACK".into()),
            Token::Kiss => Some("KISS".into()),
            Token::Uz7ho => Some("UZ7HO".into()),
            Token::Qtsm => Some("QTSM".into()),
            Token::Wl2kSysop => Some("WL2KSYSOP".into()),
            Token::ValidCalls => Some("VALIDCALLS".into()),
            Token::KissPersist => Some("PERSIST".into()),
            Token::KissSlottime => Some("SLOTTIME".into()),
            Token::KissTxtail => Some("TXTAIL".into()),
            Token::Comma | Token::Question => None,
        }
    }
}

/// Tokenise a command line into a vector of tokens.
///
/// Unrecognised characters produce lexer errors which are silently
/// skipped — the parser will report missing expected tokens instead.
pub fn lex(input: &str) -> Vec<Token> {
    Token::lexer(input).filter_map(|r| r.ok()).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bye_single_letter() {
        assert_eq!(lex("B"), vec![Token::Bye]);
        assert_eq!(lex("b"), vec![Token::Bye]);
    }

    #[test]
    fn bbs_requires_two() {
        assert_eq!(lex("BB"), vec![Token::Bbs]);
        assert_eq!(lex("BBS"), vec![Token::Bbs]);
    }

    #[test]
    fn a_callsign_that_begins_with_a_digit_is_one_identifier() {
        assert_eq!(lex("4X1ABC"), vec![Token::Ident("4X1ABC".into())]);
        assert_eq!(lex("2E0ABC"), vec![Token::Ident("2E0ABC".into())]);
        assert_eq!(lex("9A1AA-7"), vec![Token::Ident("9A1AA-7".into())]);
        assert_eq!(lex("2043651001"), vec![Token::Digits("2043651001".into())]);
        assert_eq!(lex("4"), vec![Token::Digits("4".into())]);
        assert_eq!(
            lex("C 4 4X1ABC"),
            vec![Token::Connect, Token::Digits("4".into()), Token::Ident("4X1ABC".into())]
        );
    }

    #[test]
    fn connect_abbreviations() {
        assert_eq!(lex("C"), vec![Token::Connect]);
        assert_eq!(lex("CO"), vec![Token::Connect]);
        assert_eq!(lex("CONNECT"), vec![Token::Connect]);
    }

    #[test]
    fn chat_requires_two() {
        assert_eq!(lex("CH"), vec![Token::Chat]);
        assert_eq!(lex("CHAT"), vec![Token::Chat]);
    }

    #[test]
    fn ports_vs_portval() {
        // "PORTS" (5 chars) must match Ports, not PortVal.
        assert_eq!(lex("P"), vec![Token::Ports]);
        assert_eq!(lex("PORT"), vec![Token::Ports]);
        assert_eq!(lex("PORTS"), vec![Token::Ports]);

        // "PORTV" and beyond match PortVal.
        assert_eq!(lex("PORTV"), vec![Token::PortVal]);
        assert_eq!(lex("PORTVAL"), vec![Token::PortVal]);
    }

    #[test]
    fn mh_family_disambiguation() {
        assert_eq!(lex("MH"), vec![Token::Mheard]);
        assert_eq!(lex("MHEARD"), vec![Token::Mheard]);
        assert_eq!(lex("MHU"), vec![Token::MheardUid]);
        assert_eq!(lex("MHL"), vec![Token::MheardLocal]);
        assert_eq!(lex("MHV"), vec![Token::MheardVerbose]);
        assert_eq!(lex("MHUV"), vec![Token::MheardUidVerbose]);
        assert_eq!(lex("MHLV"), vec![Token::MheardLocalVerbose]);
    }

    #[test]
    fn startport_vs_stats() {
        assert_eq!(lex("ST"), vec![Token::Stats]);
        assert_eq!(lex("STATS"), vec![Token::Stats]);
        assert_eq!(lex("STARTP"), vec![Token::StartPort]);
        assert_eq!(lex("STARTPORT"), vec![Token::StartPort]);
    }

    #[test]
    fn stopport_vs_stopcms() {
        assert_eq!(lex("STOPP"), vec![Token::StopPort]);
        assert_eq!(lex("STOPPORT"), vec![Token::StopPort]);
        assert_eq!(lex("STOPCMS"), vec![Token::StopCms]);
    }

    #[test]
    fn restart_vs_restarttnc() {
        assert_eq!(lex("REST"), vec![Token::Restart]);
        assert_eq!(lex("RESTART"), vec![Token::Restart]);
        assert_eq!(lex("RESTARTT"), vec![Token::RestartTnc]);
        assert_eq!(lex("RESTARTTNC"), vec![Token::RestartTnc]);
    }

    #[test]
    fn routes_abbreviations() {
        assert_eq!(lex("R"), vec![Token::Routes]);
        assert_eq!(lex("ROUTES"), vec![Token::Routes]);
    }

    #[test]
    fn nodes_abbreviations() {
        assert_eq!(lex("N"), vec![Token::Nodes]);
        assert_eq!(lex("NODES"), vec![Token::Nodes]);
    }

    #[test]
    fn links_vs_listen_vs_linked() {
        assert_eq!(lex("LI"), vec![Token::Links]);
        assert_eq!(lex("LINKS"), vec![Token::Links]);
        assert_eq!(lex("LIS"), vec![Token::Listen]);
        assert_eq!(lex("LISTEN"), vec![Token::Listen]);
        assert_eq!(lex("LINKED"), vec![Token::Linked]);
    }

    #[test]
    fn case_insensitive() {
        assert_eq!(lex("nodes"), lex("NODES"));
        assert_eq!(lex("NoDeS"), lex("NODES"));
        assert_eq!(lex("connect N0CALL"), vec![Token::Connect, Token::Ident("N0CALL".into())]);
    }

    #[test]
    fn number_token() {
        assert_eq!(lex("STOPPORT 5"), vec![Token::StopPort, Token::Digits("5".into())]);
    }

    #[test]
    fn comma_token() {
        assert_eq!(
            lex("LISTEN 1,2,3"),
            vec![
                Token::Listen,
                Token::Digits("1".into()),
                Token::Comma,
                Token::Digits("2".into()),
                Token::Comma,
                Token::Digits("3".into()),
            ]
        );
    }

    #[test]
    fn question_mark() {
        assert_eq!(lex("?"), vec![Token::Question]);
    }

    #[test]
    fn help_abbreviation() {
        assert_eq!(lex("H"), vec![Token::Help]);
        assert_eq!(lex("HELP"), vec![Token::Help]);
    }

    #[test]
    fn nc_alias() {
        assert_eq!(lex("NC"), vec![Token::Nc]);
    }

    #[test]
    fn kiss_params() {
        assert_eq!(
            lex("KISS 1 TXDELAY 200 PERSIST 63"),
            vec![
                Token::Kiss,
                Token::Digits("1".into()),
                Token::TxDelay,
                Token::Digits("200".into()),
                Token::KissPersist,
                Token::Digits("63".into()),
            ]
        );
    }

    #[test]
    fn routes_set_subcommand() {
        assert_eq!(
            lex("ROUTES SET 200 1 N0CALL N1CALL"),
            vec![
                Token::Routes,
                Token::Set,
                Token::Digits("200".into()),
                Token::Digits("1".into()),
                Token::Ident("N0CALL".into()),
                Token::Ident("N1CALL".into()),
            ]
        );
    }

    #[test]
    fn connect_via() {
        assert_eq!(
            lex("C N0CALL VIA N1CALL"),
            vec![
                Token::Connect,
                Token::Ident("N0CALL".into()),
                Token::Via,
                Token::Ident("N1CALL".into()),
            ]
        );
    }

    #[test]
    fn exclude_vs_extrestart() {
        assert_eq!(lex("EXC"), vec![Token::Exclude]);
        assert_eq!(lex("EXCLUDE"), vec![Token::Exclude]);
        assert_eq!(lex("EXTRESTA"), vec![Token::ExtRestart]);
        assert_eq!(lex("EXTRESTART"), vec![Token::ExtRestart]);
    }

    #[test]
    fn switchval_abbreviation() {
        assert_eq!(lex("SWI"), vec![Token::SwitchVal]);
        assert_eq!(lex("SWITCHVAL"), vec![Token::SwitchVal]);
    }

    #[test]
    fn fwdstat_abbreviation() {
        assert_eq!(lex("FWDS"), vec![Token::FwdStat]);
        assert_eq!(lex("FWDSTAT"), vec![Token::FwdStat]);
        assert_eq!(lex("fwdst"), vec![Token::FwdStat]);
    }

    #[test]
    fn idletime_abbreviation() {
        assert_eq!(lex("IDLE"), vec![Token::IdleTime]);
        assert_eq!(lex("IDLETIME"), vec![Token::IdleTime]);
    }

    #[test]
    fn version_abbreviation() {
        assert_eq!(lex("VER"), vec![Token::Version]);
        assert_eq!(lex("VERSION"), vec![Token::Version]);
    }

    #[test]
    fn unproto_with_args() {
        // "CQ" is always lexed as Token::Cq (a keyword), even in
        // argument position.  The parser uses token_as_string() to
        // convert it back to a string when needed.
        assert_eq!(
            lex("UNPROTO 1 CQ VIA N0CALL,N1CALL"),
            vec![
                Token::Unproto,
                Token::Digits("1".into()),
                Token::Cq,
                Token::Via,
                Token::Ident("N0CALL".into()),
                Token::Comma,
                Token::Ident("N1CALL".into()),
            ]
        );
    }

    #[test]
    fn empty_input() {
        assert_eq!(lex(""), Vec::<Token>::new());
        assert_eq!(lex("   "), Vec::<Token>::new());
    }

    #[test]
    fn portval_shortcut_txdelay() {
        assert_eq!(
            lex("TXDELAY 1 200"),
            vec![Token::TxDelay, Token::Digits("1".into()), Token::Digits("200".into())]
        );
    }

    #[test]
    fn portval_shortcut_maxframe() {
        assert_eq!(lex("MAXFRAME 1"), vec![Token::MaxFrame, Token::Digits("1".into())]);
    }

    #[test]
    fn portval_shortcut_frack() {
        assert_eq!(
            lex("FRACK 2 5000"),
            vec![Token::Frack, Token::Digits("2".into()), Token::Digits("5000".into())]
        );
    }

    #[test]
    fn digits_are_kept_as_typed() {
        assert_eq!(lex("C 0000000001"), vec![Token::Connect, Token::Digits("0000000001".into())]);
        assert_eq!(lex("C 0000000001")[1].to_ident(), Some("0000000001".to_owned()));
        assert_eq!(lex("C 2043651001")[1].to_ident(), Some("2043651001".to_owned()));
        assert_eq!(Token::Digits("0001".into()).to_ident(), Some("0001".to_owned()));
    }

    #[test]
    fn digits_above_u32_are_a_token() {
        assert_eq!(lex("C 9999999999"), vec![Token::Connect, Token::Digits("9999999999".into())]);
        let tokens = lex("C 99999999999 N0CALL");
        assert_eq!(
            tokens,
            vec![
                Token::Connect,
                Token::Digits("99999999999".into()),
                Token::Ident("N0CALL".into())
            ]
        );
        assert_eq!(tokens[1].to_ident(), Some("99999999999".to_owned()));
        assert_eq!(
            lex("PACLEN 99999999999999999999"),
            vec![Token::Paclen, Token::Digits("99999999999999999999".into())]
        );
    }
}
