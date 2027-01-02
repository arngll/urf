// SPDX-License-Identifier: ISC

use super::*;

fn numbers(typed: &str) -> Value {
    Value::Numbers(message::Numbers::parse(typed).unwrap())
}

const MAIL: &str = r#"
command "l*ist" category="Mail" help="List messages" {
    args {
        param "range" type="msglist" default="1"
        qual "si*nce" type="date"
        qual "fr*om" type="station"
        qual "mi*ne" type="bool"
        qual "pa*ge" type="int" default=1500
    }
}
command "r*ead" category="Mail" help="Read messages" {
    args {
        param "range" type="msglist"
    }
}
command "k*ill" category="Mail" help="Kill messages" {
    args {
        param "range" type="msglist" max=16
    }
}
command "s*end" category="Mail" help="Send a message" {
    args {
        param "to" type="station"
        param "subject" type="text"
    }
}
"#;

fn mail() -> Definitions {
    Definitions::parse(MAIL).unwrap()
}

fn call(s: &str) -> station::Id {
    s.parse().unwrap()
}

#[test]
fn a_definitions_file_is_commands_with_declared_truncations() {
    let t = mail();
    let list = &t.commands()[0];
    assert_eq!((list.name.as_str(), list.least), ("LIST", 1));
    assert_eq!(list.short(), "L[IST]");
    assert_eq!(list.params.len(), 1);
    assert_eq!(
        list.quals.iter().map(|q| (q.name.as_str(), q.least)).collect::<Vec<_>>(),
        [("SINCE", 2), ("FROM", 2), ("MINE", 2), ("PAGE", 2)]
    );
    assert_eq!(
        list.usage(),
        "L[IST] [range] [/SI[NCE]=date] [/FR[OM]=station] [/MI[NE]] [/PA[GE]=int]"
    );
    assert_eq!(t.commands()[1].usage(), "R[EAD] range");
    assert_eq!(t.commands()[2].usage(), "K[ILL] range...");
    assert_eq!(t.commands()[3].usage(), "S[END] to subject");
}

#[test]
fn a_name_without_a_star_is_required_whole() {
    for spelling in ["ddu", "ddu*"] {
        let t =
            Definitions::parse(&format!("command \"{spelling}\" category=\"Files\" help=\"a\""))
                .unwrap();
        assert_eq!(t.resolve("ddu").unwrap().verb.name, "DDU", "{spelling}");
        assert_eq!(t.resolve("DDU").unwrap().verb.name, "DDU", "{spelling}");
        assert_eq!(t.resolve("dd").unwrap_err().to_bstring(), "*** Unknown command: dd");
        assert_eq!(t.resolve("ddux").unwrap_err().to_bstring(), "*** Unknown command: ddux");
    }
    assert_eq!(bracketed("DDU", 3), "DDU");
}

#[test]
fn a_command_answers_to_its_truncations_and_nothing_else() {
    let t = mail();
    for word in ["l", "LI", "lis", "List"] {
        assert_eq!(t.resolve(word).unwrap().verb.name, "LIST", "{word}");
    }
    assert_eq!(t.resolve("lisx").unwrap_err().to_bstring(), "*** Unknown command: lisx");
    assert_eq!(t.resolve("lists 1").unwrap_err().to_bstring(), "*** Unknown command: lists");
}

#[test]
fn parameters_and_qualifiers_are_typed_and_defaulted() {
    let t = mail();
    let full = t.resolve("l 42 /si=0901 /fr=k1abc /mi /pa=500").unwrap();
    assert_eq!(full.params, vec![numbers("42")]);
    assert_eq!(
        full.quals,
        BTreeMap::from([
            ("SINCE".to_string(), Value::Date(DateSpec { year: None, month: 9, day: 1 })),
            ("FROM".to_string(), Value::Station(call("K1ABC"))),
            ("MINE".to_string(), Value::Bool(true)),
            ("PAGE".to_string(), Value::Int(500)),
        ])
    );
    let bare = t.resolve("l").unwrap();
    assert_eq!(bare.params, vec![numbers("1")]);
    assert_eq!(
        bare.quals,
        BTreeMap::from([
            ("MINE".to_string(), Value::Bool(false)),
            ("PAGE".to_string(), Value::Int(1500)),
        ]),
        "a flag not given is false"
    );
    let dated = t.resolve("l /since=20260901").unwrap();
    assert_eq!(dated.quals["SINCE"], Value::Date(DateSpec { year: Some(2026), month: 9, day: 1 }));
    let many = t.resolve("k 1 2 3").unwrap();
    assert_eq!(many.params, vec![numbers("1"), numbers("2"), numbers("3")]);
}

#[test]
fn a_text_parameter_takes_the_rest_of_the_line() {
    let t = mail();
    let sent = t.resolve("s k1abc hello / world [[x]]  ").unwrap();
    assert_eq!(
        sent.params,
        vec![Value::Station(call("K1ABC")), Value::Text("hello / world [[x]]".into())]
    );
}

#[test]
fn a_line_that_does_not_fit_its_command_shows_the_usage() {
    let t = mail();
    let usage =
        "*** Usage: L[IST] [range] [/SI[NCE]=date] [/FR[OM]=station] [/MI[NE]] [/PA[GE]=int]";
    assert_eq!(t.resolve("l /sx=1").unwrap_err().to_bstring(), usage);
    assert_eq!(t.resolve("l 1 2").unwrap_err().to_bstring(), usage);
    assert_eq!(t.resolve("l /s=0901").unwrap_err().to_bstring(), usage);
    assert_eq!(t.resolve("r").unwrap_err().to_bstring(), "*** Usage: R[EAD] range");
    assert_eq!(
        t.resolve("l /pa=lots").unwrap_err().to_bstring(),
        "*** LIST: /PAGE takes an integer, not \"lots\""
    );
    assert_eq!(
        t.resolve("l /fr=not-a-call").unwrap_err().to_bstring(),
        "*** LIST: /FROM takes a station ID, not \"not-a-call\""
    );
    assert_eq!(
        t.resolve("l /si=0931").unwrap_err().to_bstring(),
        "*** LIST: /SINCE takes a date, MMDD or YYYYMMDD, not \"0931\""
    );
    assert_eq!(
        t.resolve("s toolongcall x").unwrap_err().to_bstring(),
        "*** SEND: to takes a station ID, not \"toolongcall\""
    );
}

#[test]
fn help_is_the_commands() {
    let t = mail();
    assert_eq!(
        t.help()
            .iter()
            .map(|e| format!("{} {} {}", e.category, e.command, e.description))
            .collect::<Vec<_>>(),
        [
            "Mail L[IST] List messages",
            "Mail R[EAD] Read messages",
            "Mail K[ILL] Kill messages",
            "Mail S[END] Send a message"
        ]
    );
}

#[test]
fn a_definitions_file_that_does_not_hold_together_is_refused() {
    let ambiguous = "command \"l*ist\" category=\"Mail\" help=\"a\"\ncommand \"l*oad\" category=\"Mail\" help=\"b\"\n";
    assert_eq!(
        Definitions::parse(ambiguous).unwrap_err().to_string(),
        "commands LIST and LOAD both answer to L"
    );
    assert_eq!(
            Definitions::parse(
                "command \"l*ist\" help=\"a\" { args { param \"a\" type=\"int\" max=2; param \"b\" type=\"int\" } }"
            )
            .unwrap_err()
            .to_string(),
            "command LIST: a repeating parameter must be last"
        );
    assert_eq!(
        Definitions::parse("command \"l*ist\" help=\"a\" { args { param \"a\" type=\"blob\" } }")
            .unwrap_err()
            .to_string(),
        "command LIST: parameter a has no type \"blob\""
    );
}

const SETTLED: &str = r#"
command "l*ist" returns="msglist" help="List messages" {
    args {
        param "range" type="msglist" default="1" help="Which messages"
        qual "si*nce" type="date" help="Only since this date"
        qual "fr*om" type="station"
        qual "mi*ne" type="bool" default=#false
        qual "pa*ge" type="int" default=1500 range="0..65535"
    }
}

command "s*end" returns=#null {
    help "Send a message to a station, or a bulletin to a category"
    args {
        param "to" type="station" help="The station, or the bulletin category"
        param "subject" type="text"
        exclusive {
            qual "pe*rsonal" type="bool" default=#true
            qual "bu*lletin" type="bool" default=#false
            qual "tr*affic" type="bool" default=#false
        }
    }
}

command "k*ill" help="Kill messages" {
    args {
        param "range" type="msglist" min=1 max=3
    }
}

command "w*hat" help="Say a kind" {
    args {
        param "which" type="word" { values "personal" "bulletin" }
    }
}

command "b*ye" help="Leave" exits=#true
"#;

fn settled() -> Definitions {
    Definitions::parse(SETTLED).unwrap()
}

#[test]
fn a_definitions_file_is_the_settled_shape() {
    let d = settled();
    let list = d.command("list").unwrap();
    assert_eq!(list.help, "List messages");
    assert_eq!(list.returns, Some(ValueType::MsgList));
    assert_eq!(list.params[0].help.as_deref(), Some("Which messages"));
    let send = d.command("send").unwrap();
    assert_eq!(send.help, "Send a message to a station, or a bulletin to a category");
    assert_eq!(send.returns, None);
    assert_eq!(
        send.quals.iter().map(|q| q.name.as_str()).collect::<Vec<_>>(),
        ["PERSONAL", "BULLETIN", "TRAFFIC"]
    );
    assert_eq!(send.exclusive, vec![vec!["PERSONAL", "BULLETIN", "TRAFFIC"]]);
    assert!(!send.exits && d.command("bye").unwrap().exits);
    assert_eq!(
        list.usage(),
        "L[IST] [range] [/SI[NCE]=date] [/FR[OM]=station] [/MI[NE]] [/PA[GE]=int]"
    );
    assert_eq!(d.command("kill").unwrap().usage(), "K[ILL] range...");
    assert_eq!(send.usage(), "S[END] to subject [/PE[RSONAL]] [/BU[LLETIN]] [/TR[AFFIC]]");
}

#[test]
fn a_boolean_qualifier_is_given_denied_or_negated() {
    let d = settled();
    let given = d.resolve("l /mine").unwrap();
    assert_eq!(given.quals["MINE"], Value::Bool(true));
    let denied = d.resolve("l /mine=no").unwrap();
    assert_eq!(denied.quals["MINE"], Value::Bool(false));
    let negated = d.resolve("l /nomine").unwrap();
    assert_eq!(negated.quals["MINE"], Value::Bool(false));
    let short = d.resolve("l /nomi").unwrap();
    assert_eq!(short.quals["MINE"], Value::Bool(false));
    let bare = d.resolve("l").unwrap();
    assert_eq!(bare.quals["MINE"], Value::Bool(false), "the default");
    assert_eq!(
        d.resolve("l /mine=maybe").unwrap_err().to_bstring(),
        "*** LIST: /MINE takes yes or no, not \"maybe\""
    );
    assert_eq!(
        d.resolve("l /nopage").unwrap_err().to_bstring(),
        "*** Usage: L[IST] [range] [/SI[NCE]=date] [/FR[OM]=station] [/MI[NE]] [/PA[GE]=int]"
    );
}

#[test]
fn a_qualifier_that_needs_no_value_has_an_empty_word_when_nothing_follows_its_sign() {
    let t = Definitions::parse(
        r#"
command "ho*me" help="Home" returns="word" {
    args {
        param "bbs" type="word" min=0
        qual "h*ier" type="word" min=0
        qual "a*t" type="word"
    }
}
command "e*cho" help="Echo" { args { param "what" type="word" } }
"#,
    )
    .unwrap();
    let hier = |line: &str| t.resolve(line).unwrap().quals.get("HIER").cloned();
    assert_eq!(hier("ho"), None);
    assert_eq!(hier("ho /hier"), None, "without the sign there is no value");
    assert_eq!(hier("ho /hier=kz2x.eu"), Some(Value::Word("kz2x.eu".into())));
    assert_eq!(hier("ho /hier="), Some(Value::Word("".into())));
    assert_eq!(hier("ho w1aw /hier="), Some(Value::Word("".into())));

    let followed = t.resolve("ho /hier= /at=w1aw").unwrap();
    assert_eq!(followed.quals["HIER"], Value::Word("".into()));
    assert_eq!(followed.quals["AT"], Value::Word("w1aw".into()));
    assert!(read::read("echo [ho /hier=]", &t).is_ok(), "the ] ends the call");

    const USAGE: &str = "*** Usage: HO[ME] [bbs] [/H[IER]=word] [/A[T]=word]";
    assert_eq!(t.resolve("ho /at=").unwrap_err().to_bstring(), USAGE);
}

#[test]
fn the_rules_a_definition_declares_are_held() {
    let d = settled();
    assert_eq!(
        d.resolve("s /personal /bulletin k1abc hi").unwrap_err().to_bstring(),
        "*** SEND: only one of /PERSONAL, /BULLETIN, /TRAFFIC"
    );
    assert!(d.resolve("s /bulletin k1abc hi").is_ok());
    assert_eq!(
        d.resolve("l /page=70000").unwrap_err().to_bstring(),
        "*** LIST: /PAGE takes 0..65535, not \"70000\""
    );
    assert_eq!(
        d.resolve("what other").unwrap_err().to_bstring(),
        "*** WHAT: which takes one of personal, bulletin, not \"other\""
    );
    assert_eq!(d.resolve("what bulletin").unwrap().params[0], Value::Word("bulletin".into()));
    assert_eq!(d.resolve("k 1 2 3").unwrap().params.len(), 3);
    assert_eq!(d.resolve("k 1 2 3 4").unwrap_err().to_bstring(), "*** Usage: K[ILL] range...");
    assert_eq!(d.resolve("k").unwrap_err().to_bstring(), "*** Usage: K[ILL] range...");
}

#[test]
fn a_definitions_file_that_does_not_hold_together_is_refused_in_its_own_terms() {
    assert_eq!(
        Definitions::parse("command \"l*ist\" help=\"a\" { param \"a\" type=\"int\" }")
            .unwrap_err()
            .to_string(),
        "command LIST: params and quals go inside args"
    );
    assert_eq!(
        Definitions::parse(
            "command \"l*ist\" help=\"a\" { args { param \"a\" type=\"int\" min=2 max=1 } }"
        )
        .unwrap_err()
        .to_string(),
        "command LIST: parameter a has min 2 above max 1"
    );
    assert_eq!(
        Definitions::parse(
            "command \"l*ist\" help=\"a\" { args { exclusive { param \"a\" type=\"int\" } } }"
        )
        .unwrap_err()
        .to_string(),
        "command LIST: exclusive groups qualifiers, not a param"
    );
    assert_eq!(
        Definitions::parse("command \"l*ist\" help=\"a\" returns=\"blob\"")
            .unwrap_err()
            .to_string(),
        "command LIST: returns no type \"blob\""
    );
    assert_eq!(
        Definitions::parse("command \"if\" help=\"a\"").unwrap_err().to_string(),
        "if is a special form and cannot be a command"
    );
    assert_eq!(
        Definitions::parse("command \"d*ef\" help=\"a\"").unwrap_err().to_string(),
        "def is a special form and cannot be a command"
    );
}

#[test]
fn a_command_is_a_value() {
    assert_eq!(ValueType::named("command"), Some(ValueType::Command));
    assert_eq!(ValueType::Command.expected(), "a command");
    assert_eq!(ValueType::Command.parse("list"), Some(Value::Command("LIST".into())));
    assert_eq!(Value::Command("LIST".into()).to_bstring(), "LIST");
    assert_eq!(Value::Command("LIST".into()).ty(), ValueType::Command);
    assert_eq!(Value::Int(7).widen(ValueType::MsgList), Some(numbers("7")));
    assert_eq!(Value::Word("hi".into()).widen(ValueType::Text), Some(Value::Text("hi".into())));
    assert_eq!(Value::Word("hi".into()).widen(ValueType::Command), None);
    let t = Definitions::parse(
        "command \"r*un\" help=\"Run\" { args { param \"what\" type=\"command\" } }",
    )
    .unwrap();
    assert_eq!(t.resolve("run list").unwrap().params, vec![Value::Command("LIST".into())]);
}

#[test]
fn an_argument_is_the_octets_typed_and_a_name_is_matched_without_regard_to_case() {
    let t = mail();
    let sent = t.resolve(b"seND k1abc Tr\xE8s  [[bien]]\xA0").unwrap();
    assert_eq!(sent.verb.name, "SEND");
    assert_eq!(sent.params[1], Value::Text(b"Tr\xE8s  [[bien]]\xA0".into()));
    assert_eq!(
        t.resolve(b"s J\xD6RG hi").unwrap_err().to_bstring(),
        b"*** SEND: to takes a station ID, not \"J\xD6RG\""
    );
    assert_eq!(t.resolve(b"\xE8").unwrap_err().to_bstring(), b"*** Unknown command: \xE8");
}

#[test]
fn an_integer_no_message_has_does_not_widen_to_a_message_list() {
    for n in [0, -1, i64::from(u32::MAX) + 1] {
        assert_eq!(Value::Int(n).widen(ValueType::MsgList), None, "{n}");
    }
}

#[test]
fn an_area_is_a_value_of_its_own_type() {
    let named = ValueType::Area.parse("/n7lem/sent").unwrap();
    let area = urf_mail::message::testing::area("N7LEM/SENT");
    assert_eq!(named, Value::Area(message::TypedArea::Named(area)));
    assert_eq!(ValueType::Area.parse("sent"), Some(Value::Area(message::TypedArea::OwnSent)));
    assert_eq!(ValueType::Area.parse("WX/"), None);
    assert_eq!(named.to_bstring(), "/N7LEM/SENT");
    assert_eq!(named.ty(), ValueType::Area);
    assert_eq!(ValueType::named("area"), Some(ValueType::Area));
    assert_eq!(ValueType::Area.name(), "area");
    assert_eq!(ValueType::Area.expected(), "an area's name");
}

#[test]
fn numbers_are_placed_in_the_current_area_and_every_other_value_is_as_it_was() {
    use urf_mail::message::testing::{area, selected};
    let user = urf::station::testing::who("KZ2X");
    let placed = |value: Value| value.placed(&area("WX"), &user);
    assert_eq!(placed(numbers("1-3")), Value::MsgList(selected("WX/1-3")));
    assert_eq!(placed(numbers("dx/7")), Value::MsgList(selected("DX/7")));
    assert_eq!(placed(numbers("SENT/7")), Value::MsgList(selected("KZ2X/SENT/7")));
    let new = Value::MsgList(message::Selection::New);
    assert_eq!(placed(new.clone()), new);
    assert_eq!(placed(Value::Int(3)), Value::Int(3));
}

#[test]
fn abbreviations_are_loaded_checked_and_listed() {
    let t = Definitions::parse(
        r#"
command "l*ist" help="List" returns="msglist" {
    args {
        param "range" type="msglist" default="[new]"
        qual "mi*ne" type="bool"
    }
}
abbrev "LM" "list /mine"
abbrev "sp" "send /personal"
"#,
    )
    .unwrap();
    assert_eq!(t.abbrev("lm").unwrap().expansion, "list /mine");
    assert_eq!(t.abbrev("SP").unwrap().expansion, "send /personal");
    assert_eq!(t.abbrev("l"), None, "an abbreviation is matched whole");
    assert_eq!(t.abbrev("s"), None);
    let help = t.help();
    let listed: Vec<(&str, &str, &str)> = help
        .iter()
        .map(|e| (e.category.as_ref(), e.command.as_ref(), e.description.as_ref()))
        .collect();
    assert_eq!(
        listed,
        vec![
            ("", "L[IST]", "List"),
            ("Abbreviations", "LM", "list /mine"),
            ("Abbreviations", "SP", "send /personal"),
        ]
    );
    let refused = |kdl: &str| Definitions::parse(kdl).unwrap_err().to_string();
    assert_eq!(
        refused("command \"l*ist\" help=\"List\"\nabbrev \"L\" \"list [new]\""),
        "abbreviation L and command LIST both answer to L"
    );
    assert_eq!(
        refused("abbrev \"SP\" \"send\"\nabbrev \"sp\" \"send /personal\""),
        "abbreviation SP is defined twice"
    );
    assert_eq!(refused("abbrev \"end\" \"bye\""), "end is a special form and cannot be a command");
    assert_eq!(refused("abbrev \"SP\""), "abbrev SP needs what it stands for");
    assert_eq!(refused("abbrev \"S P\" \"send\""), "abbrev \"S P\" is not one word");
}

#[test]
fn message_lists_are_read_whole_one_or_from_a_parameter_on() {
    use urf_mail::message::testing::{area, selected};
    let t = mail();
    let placed = |line: &str| {
        let mut call = t.resolve(line).unwrap();
        let user = urf::station::testing::who("KZ2X");
        call.params =
            call.params.into_iter().map(|value| value.placed(&area("WX"), &user)).collect();
        call
    };
    assert_eq!(placed("r 3").msg_list("range"), Ok(selected("WX/3")));
    assert_eq!(placed("k 3 dx/4").msg_lists("range"), Ok(vec![selected("WX/3"), selected("DX/4")]));
    let sent = t.resolve("s KZ2X hello").unwrap();
    assert_eq!(
        sent.msg_list_opt("to").unwrap_err().to_bstring(),
        "*** SEND: to takes a message list, not \"KZ2X\""
    );
}

#[test]
fn an_integer_is_narrowed_to_the_type_its_operation_takes() {
    let t = Definitions::parse(
        r#"command "o*lder" category="Mail" help="Older than" {
    args {
        param "days" type="int" range="-36500..36500"
        param "page" type="int" min=0
    }
}"#,
    )
    .unwrap();
    let older = t.resolve("older 30 7").unwrap();
    assert_eq!(older.int_as::<u32>("days"), Ok(30));
    assert_eq!(older.int_opt_as::<u16>("page"), Ok(Some(7)));
    assert_eq!(t.resolve("older 30").unwrap().int_opt_as::<u16>("page"), Ok(None));
    assert_eq!(
        t.resolve("older -1").unwrap().int_as::<u32>("days").unwrap_err().to_bstring(),
        "*** OLDER: days takes -36500..36500, not \"-1\""
    );
    assert_eq!(
        t.resolve("older 1 -1").unwrap().int_opt_as::<u16>("page").unwrap_err().to_bstring(),
        "*** OLDER: page takes an integer, not \"-1\""
    );
}

#[test]
fn the_schema_describes_what_the_loader_reads() {
    let schema: kdl::KdlDocument =
        include_str!("../../../docs/stationd/schema/command-definitions.kdl").parse().unwrap();
    let document = schema.get("document").expect("a KDL schema is one document node");
    let nodes: Vec<&str> = document
        .children()
        .unwrap()
        .nodes()
        .iter()
        .filter(|n| n.name().value() == "node")
        .filter_map(|n| n.get(0).and_then(KdlValue::as_string))
        .collect();
    assert_eq!(nodes, ["command", "abbrev", "binds"]);
}

mod laws {
    use super::*;
    use proptest::prelude::*;

    fn definition_files(dir: &std::path::Path, found: &mut Vec<std::path::PathBuf>) {
        for entry in std::fs::read_dir(dir).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                definition_files(&path, found);
            } else if path.extension().is_some_and(|e| e == "kdl")
                && path.parent().is_some_and(|p| p.ends_with("definitions"))
            {
                found.push(path);
            }
        }
    }

    fn every_definitions_file() -> &'static [(String, Definitions)] {
        static FILES: std::sync::LazyLock<Vec<(String, Definitions)>> =
            std::sync::LazyLock::new(|| {
                let mut found = Vec::new();
                definition_files(
                    &std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src"),
                    &mut found,
                );
                found.sort();
                found
                    .into_iter()
                    .map(|path| {
                        let text = std::fs::read_to_string(&path).unwrap();
                        let parsed = Definitions::parse(&text)
                            .unwrap_or_else(|e| panic!("{}: {e:?}", path.display()));
                        (path.display().to_string(), parsed)
                    })
                    .collect()
            });
        &FILES
    }

    #[test]
    fn every_definitions_file_is_read() {
        assert_eq!(every_definitions_file().len(), 21);
    }

    proptest! {
        #![proptest_config(ProptestConfig::with_cases(1024))]

        #[test]
        fn every_command_resolves_uniquely_from_every_abbreviation_it_accepts(
            file in any::<prop::sample::Index>(),
            command in any::<prop::sample::Index>(),
            length in any::<prop::sample::Index>(),
            case in any::<u64>(),
        ) {
            let files = every_definitions_file();
            let (path, definitions) = &files[file.index(files.len())];
            let command = &definitions.commands()[command.index(definitions.commands().len())];
            let least = command.least;
            prop_assert!(0 < least && least <= command.name.len(), "{} in {}", command.name, path);
            prop_assert!(!command.answers_to(&command.name[..least - 1]), "{} in {}", command.name, path);
            let length = least + length.index(command.name.len() - least + 1);
            let word: String = command.name[..length]
                .chars()
                .enumerate()
                .map(|(n, c)| if (case >> (n % 64)) & 1 == 1 { c.to_ascii_lowercase() } else { c })
                .collect();
            let answering: Vec<&str> = definitions
                .commands()
                .iter()
                .filter(|c| c.answers_to(&word))
                .map(|c| c.name.as_str())
                .collect();
            prop_assert_eq!(answering, vec![command.name.as_str()], "{} in {}", word, path);
            prop_assert_eq!(definitions.abbrev(&word), None, "{} in {}", word, path);
            prop_assert!(
                matches!(Defined::named(definitions, word.as_str().into()), Some(Named::Command(c)) if c == *command),
                "{} in {}",
                word,
                path
            );
        }
    }
}

#[test]
fn a_message_list_is_numbers_or_a_serial_after_a_number_sign() {
    let read = |text| ValueType::MsgList.parse(text);
    let serial = Value::MsgList(message::Selection::Serial(message::Id(1234)));
    assert_eq!(read("#1234"), Some(serial));
    assert_eq!(read("1234"), Some(numbers("1234")));
    for not_one in ["#", "#x", "#1-5", "#1,2", "#-1", "# 1", "##1", "WX/#1", "#4294967296"] {
        assert_eq!(read(not_one), None, "{not_one}");
    }
}
