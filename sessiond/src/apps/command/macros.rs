// SPDX-License-Identifier: MIT
// Copyright (C) 2026 The ubpq-rs authors

//! Macros: a named procedure whose body is command lines, whose
//! `&args` line is a table row, and whose call is resolved by that
//! row like a builtin's, the typed values then spelled into the body
//! where `%name%` stands.
//!
//! Design: [command-table](/docs/design/command-table.md)

use std::collections::BTreeMap;
use std::fmt;

use super::table::{Diagnostic, Table, Value, Verb};
use crate::apps::node::command::HelpEntry;

/// A defined macro: the row its call is resolved by, and its lines.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Macro {
    pub verb: Verb,
    pub body: Vec<String>,
}

/// A definition in progress: `def name`, then lines until `&end`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Definition {
    verb: Verb,
    body: Vec<String>,
}

/// What a line did to a definition.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Step {
    More,
    Done(Macro),
}

/// Why a definition line, or a definition, is refused.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Error(pub String);

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for Error {}

/// The macros a session has, as a table and their bodies.
#[derive(Debug, Clone, Default)]
pub struct Macros {
    table: Table,
    bodies: BTreeMap<String, Vec<String>>,
}

impl Definition {
    /// `def name`: the name with its least truncation marked.
    pub fn start(name: &str) -> Result<Self, Error> {
        let _ = name;
        todo!()
    }

    /// One line of the definition: `&args` declares the row, `&end`
    /// finishes it, anything else is the body.
    pub fn line(&mut self, line: &str) -> Result<Step, Error> {
        let _ = line;
        todo!()
    }
}

impl Macros {
    /// Keep `macro_`, in place of one of the same name.
    pub fn define(&mut self, macro_: Macro) -> Result<(), Error> {
        let _ = macro_;
        todo!()
    }

    /// The lines `line` stands for, when it calls a macro: the body
    /// with each `%name%` spelled as the value the call gave it.
    pub fn expand(&self, line: &str) -> Result<Option<Vec<String>>, Diagnostic> {
        let _ = line;
        todo!()
    }

    /// The macros as help entries, under Macros.
    pub fn help(&self) -> Vec<HelpEntry> {
        self.table
            .help()
            .into_iter()
            .map(|entry| HelpEntry { category: "Macros".into(), ..entry })
            .collect()
    }

    /// The names of the macros defined, in order.
    pub fn names(&self) -> impl Iterator<Item = &str> {
        self.bodies.keys().map(String::as_str)
    }
}

/// How a value is written back into a line: the way the user could
/// have typed it.  A flag that was given is its own qualifier, and
/// one that was not is nothing.
pub fn spelled(value: &Value, qual: Option<&str>) -> String {
    let _ = (value, qual);
    todo!()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sweep() -> Macro {
        let mut d = Definition::start("sw*eep").unwrap();
        assert_eq!(
            d.line("&args range:msglist who:callsign=n7lem when:date=0901 -days:int=30 -mine")
                .unwrap(),
            Step::More
        );
        assert_eq!(d.line("read [and [to %who%] %range%]").unwrap(), Step::More);
        assert_eq!(d.line("kill [older %days%] %mine% %when%").unwrap(), Step::More);
        match d.line("&end").unwrap() {
            Step::Done(m) => m,
            Step::More => panic!("not done"),
        }
    }

    #[test]
    #[ignore]
    fn a_definition_is_its_args_row_and_its_body() {
        let m = sweep();
        assert_eq!(m.verb.name, "SWEEP");
        assert_eq!(m.verb.usage(), "SW[EEP] range [who] [when] [/DAYS=int] [/MINE]");
        assert_eq!(m.body, ["read [and [to %who%] %range%]", "kill [older %days%] %mine% %when%"]);
    }

    #[test]
    #[ignore]
    fn a_line_a_definition_cannot_take_is_refused() {
        assert_eq!(
            Definition::start("sweep").unwrap_err().to_string(),
            "sweep needs a * at its least truncation"
        );
        let mut d = Definition::start("sw*eep").unwrap();
        assert_eq!(d.line("&if x").unwrap_err().to_string(), "no & command \"&if\"");
        assert_eq!(d.line("&args days").unwrap_err().to_string(), "&args: days needs a type");
        assert_eq!(
            d.line("&args -x:blob").unwrap_err().to_string(),
            "&args: -x has no type \"blob\""
        );
        assert_eq!(
            d.line("&args a:int=x").unwrap_err().to_string(),
            "&args: a takes an integer, not \"x\""
        );
    }

    #[test]
    #[ignore]
    fn a_call_is_resolved_by_the_row_and_spelled_into_the_body() {
        let mut macros = Macros::default();
        macros.define(sweep()).unwrap();
        assert_eq!(
            macros.expand("sw 1-5 /days=14 /mine k1abc 20260901").unwrap(),
            Some(vec![
                "read [and [to K1ABC] 1-5]".to_string(),
                "kill [older 14] /MINE 20260901".to_string()
            ])
        );
        assert_eq!(
            macros.expand("SWEEP 7").unwrap(),
            Some(vec!["read [and [to N7LEM] 7]".to_string(), "kill [older 30]  0901".to_string()])
        );
        assert_eq!(macros.expand("list").unwrap(), None);
        assert_eq!(
            macros.expand("sw").unwrap_err().to_string(),
            "*** Usage: SW[EEP] range [who] [when] [/DAYS=int] [/MINE]"
        );
        assert_eq!(
            macros.expand("sw 1 /days=lots").unwrap_err().to_string(),
            "*** SWEEP: /DAYS takes an integer, not \"lots\""
        );
    }

    #[test]
    #[ignore]
    fn a_macro_is_help_under_macros_and_a_clashing_name_is_refused() {
        let mut macros = Macros::default();
        macros.define(sweep()).unwrap();
        let entries = macros.help();
        assert_eq!(
            (entries[0].category.as_ref(), entries[0].command.as_ref()),
            ("Macros", "SW[EEP]")
        );
        let mut d = Definition::start("s*weep").unwrap();
        let Step::Done(again) = d.line("&end").unwrap() else { panic!("done") };
        assert_eq!(
            macros.define(again).unwrap_err().to_string(),
            "verbs SWEEP and SWEEP both answer to S"
        );
        let mut d = Definition::start("sw*eep").unwrap();
        d.line("bye").unwrap();
        let Step::Done(replaced) = d.line("&end").unwrap() else { panic!("done") };
        macros.define(replaced).unwrap();
        assert_eq!(macros.expand("sw").unwrap(), Some(vec!["bye".to_string()]));
    }
}
