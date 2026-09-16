// SPDX-License-Identifier: MIT
// Copyright (C) 2026 The ubpq-rs authors

//! Macros: a named procedure whose body is command lines, whose
//! `&args` line is a table row, and whose call is resolved by that
//! row like a builtin's, the typed values then spelled into the body
//! where `%name%` stands.  A call to a macro is worth its lines run.
//!
//! Design: [command-table](/docs/design/command-table.md)

use std::collections::BTreeMap;
use std::fmt;

use super::definitions::Check;
use super::definitions::{
    Command, Definitions, Diagnostic, Invocation, Param, Qual, Value, ValueType,
};
use crate::apps::node::command::HelpEntry;

/// A defined macro: the row its call is resolved by, and its lines.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Macro {
    pub verb: Command,
    pub body: Vec<String>,
}

/// A definition in progress: `def name`, then lines until `&end`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Definition {
    verb: Command,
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
    table: Definitions,
    bodies: BTreeMap<String, Vec<String>>,
}

/// A name with its least truncation marked, as a row takes it.
fn named(name: &str) -> Result<(String, usize), Error> {
    let star =
        name.find('*').ok_or_else(|| Error(format!("{name} needs a * at its least truncation")))?;
    if star == 0 || name[star + 1..].contains('*') {
        return Err(Error(format!("{name} needs a * at its least truncation")));
    }
    Ok((name.replace('*', "").to_ascii_uppercase(), star))
}

impl Definition {
    /// `def name`: the name with its least truncation marked.
    pub fn start(name: &str) -> Result<Self, Error> {
        let (name, least) = named(name)?;
        Ok(Self {
            verb: Command {
                name,
                least,
                category: "Macros".into(),
                help: "macro".into(),
                params: Vec::new(),
                quals: Vec::new(),
                exits: false,
                exclusive: Vec::new(),
                returns: None,
            },
            body: Vec::new(),
        })
    }

    /// The name being defined.
    pub fn name(&self) -> &str {
        &self.verb.name
    }

    /// One line of the definition: `&args` declares the row, `&end`
    /// finishes it, anything else is the body.
    pub fn line(&mut self, line: &str) -> Result<Step, Error> {
        let line = line.trim();
        let Some(directive) = line.strip_prefix('&') else {
            self.body.push(line.to_owned());
            return Ok(Step::More);
        };
        let (word, rest) = directive.split_once(char::is_whitespace).unwrap_or((directive, ""));
        match word.to_ascii_lowercase().as_str() {
            "end" => Ok(Step::Done(Macro { verb: self.verb.clone(), body: self.body.clone() })),
            "args" => {
                for item in rest.split_whitespace() {
                    self.arg(item)?;
                }
                Ok(Step::More)
            }
            other => Err(Error(format!("no & command \"&{other}\""))),
        }
    }

    /// One `&args` item: `name:type[=default]` is a positional
    /// parameter, `-name[:type][=default]` a qualifier, a flag when it
    /// has no type.
    fn arg(&mut self, item: &str) -> Result<(), Error> {
        let (spec, default) = match item.split_once('=') {
            Some((s, d)) => (s, Some(d.to_owned())),
            None => (item, None),
        };
        let (name, ty) = match spec.split_once(':') {
            Some((n, t)) => (n, Some(t)),
            None => (spec, None),
        };
        let ty = match ty {
            None => None,
            Some(t) => Some(
                ValueType::named(t)
                    .ok_or_else(|| Error(format!("&args: {name} has no type \"{t}\"")))?,
            ),
        };
        if let (Some(ty), Some(d)) = (ty, &default)
            && !d.starts_with('[')
            && ty.parse(d).is_none()
        {
            return Err(Error(format!("&args: {name} takes {}, not \"{d}\"", ty.expected())));
        }
        if let Some(qual) = name.strip_prefix('-') {
            let (qname, least) = if qual.contains('*') {
                named(qual)?
            } else {
                (qual.to_ascii_uppercase(), qual.len())
            };
            self.verb.quals.push(Qual {
                name: qname,
                least,
                ty: ty.unwrap_or(ValueType::Bool),
                default,
                check: Check::default(),
                help: None,
            });
        } else {
            let ty = ty.ok_or_else(|| Error(format!("&args: {name} needs a type")))?;
            self.verb.params.push(Param {
                name: name.to_owned(),
                ty,
                default,
                min: 1,
                max: 1,
                check: Check::default(),
                help: None,
            });
        }
        Ok(())
    }
}

impl Macros {
    /// Keep `macro_`, in place of one of the same name.
    pub fn define(&mut self, macro_: Macro) -> Result<(), Error> {
        let mut verbs: Vec<Command> =
            self.table.commands().iter().filter(|v| v.name != macro_.verb.name).cloned().collect();
        verbs.push(macro_.verb.clone());
        self.table = Definitions::from_commands(verbs).map_err(|e| Error(e.to_string()))?;
        self.bodies.insert(macro_.verb.name.clone(), macro_.body);
        Ok(())
    }

    /// The row `word` names, when it is a macro's.
    pub fn command(&self, word: &str) -> Option<&Command> {
        self.table.command(word)
    }

    /// The lines `line` stands for, when it calls a macro: the body
    /// with each `%name%` spelled as the value the call gave it.
    pub fn expand(&self, line: &str) -> Result<Option<Vec<String>>, Diagnostic> {
        match self.table.resolve(line) {
            Ok(bound) => Ok(self.lines(&bound)),
            Err(Diagnostic::Unknown(_)) => Ok(None),
            Err(other) => Err(other),
        }
    }

    /// The lines a bound call to a macro stands for.
    pub fn lines(&self, bound: &Invocation<'_>) -> Option<Vec<String>> {
        let body = self.bodies.get(&bound.verb.name)?;
        let mut spellings: Vec<(String, String)> = Vec::new();
        for (param, value) in bound.verb.params.iter().zip(&bound.params) {
            spellings.push((param.name.to_ascii_lowercase(), spelled(value, None)));
        }
        for qual in &bound.verb.quals {
            let spelling = bound
                .quals
                .get(&qual.name)
                .map_or(String::new(), |value| spelled(value, Some(&qual.name)));
            spellings.push((qual.name.to_ascii_lowercase(), spelling));
        }
        Some(
            body.iter()
                .map(|line| {
                    let mut out = line.clone();
                    for (name, spelling) in &spellings {
                        out = out.replace(&format!("%{name}%"), spelling);
                    }
                    out
                })
                .collect(),
        )
    }

    /// The macros as help entries, under Macros.
    pub fn help(&self) -> Vec<HelpEntry> {
        self.table.help()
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
    match (value, qual) {
        (Value::Bool(true), Some(name)) => format!("/{name}"),
        (Value::Bool(false), Some(name)) => format!("/NO{name}"),
        (other, _) => other.to_string(),
    }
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
    fn a_definition_is_its_args_row_and_its_body() {
        let m = sweep();
        assert_eq!(m.verb.name, "SWEEP");
        assert_eq!(m.verb.usage(), "SW[EEP] range [who] [when] [/DAYS=int] [/MINE]");
        assert_eq!(m.body, ["read [and [to %who%] %range%]", "kill [older %days%] %mine% %when%"]);
    }

    #[test]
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
    fn a_macro_is_help_under_macros_and_a_clashing_name_is_refused() {
        let mut macros = Macros::default();
        macros.define(sweep()).unwrap();
        let entries = macros.help();
        assert_eq!(
            (entries[0].category.as_ref(), entries[0].command.as_ref()),
            ("Macros", "SW[EEP]")
        );
        let mut d = Definition::start("sw*ing").unwrap();
        let Step::Done(again) = d.line("&end").unwrap() else { panic!("done") };
        assert_eq!(
            macros.define(again).unwrap_err().to_string(),
            "commands SWEEP and SWING both answer to SW"
        );
        let mut d = Definition::start("sw*eep").unwrap();
        d.line("bye").unwrap();
        let Step::Done(replaced) = d.line("&end").unwrap() else { panic!("done") };
        macros.define(replaced).unwrap();
        assert_eq!(macros.expand("sw").unwrap(), Some(vec!["bye".to_string()]));
    }
}
