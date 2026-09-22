// SPDX-License-Identifier: MIT

//! Macros: a named procedure whose signature is on its `def` line, a
//! command definition, and whose body is command lines read when the
//! macro is defined, against the stack and its own parameters, each
//! a command in the body's scope that `[name]` calls.  A call to a
//! macro is worth its body evaluated in that scope.
//!
//! Design: [command-definitions](/docs/design/command-definitions.md)

use std::collections::BTreeMap;
use std::fmt;

use super::definitions::{
    Check, Command, Definitions, Diagnostic, Invocation, Param, Qual, ValueType, is_special_form,
};
use super::eval::Expansion;
use super::read::{self, Defined, Form, Named};
use crate::apps::node::command::HelpEntry;

/// A defined macro: the command its call is resolved by, and its body.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Macro {
    pub verb: Command,
    pub body: Vec<Form>,
}

/// A definition in progress: `def` with the signature, then lines
/// until `end`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Definition {
    verb: Command,
    scope: Definitions,
    body: Vec<Form>,
}

/// What a line did to a definition.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Step {
    More,
    Done(Box<Macro>),
}

/// Why a definition line, or a definition, is refused.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Error(pub String);

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for Error {}

/// The macros a session has, as definitions and their bodies.
#[derive(Debug, Clone, Default)]
pub(crate) struct Macros {
    definitions: Definitions,
    bodies: BTreeMap<String, Vec<Form>>,
}

struct Scoped<'a> {
    inner: &'a Definitions,
    outer: &'a dyn Defined,
}

impl Defined for Scoped<'_> {
    fn named(&self, word: &str) -> Option<Named> {
        self.inner.named(word).or_else(|| self.outer.named(word))
    }
}

/// A name with its least truncation marked, as a command takes it.
fn named(name: &str) -> Result<(String, usize), Error> {
    if is_special_form(&name.replace('*', "")) {
        return Err(Error(format!("{name} is a special form")));
    }
    let star =
        name.find('*').ok_or_else(|| Error(format!("{name} needs a * at its least truncation")))?;
    if star == 0 || name[star + 1..].contains('*') {
        return Err(Error(format!("{name} needs a * at its least truncation")));
    }
    Ok((name.replace('*', "").to_ascii_uppercase(), star))
}

impl Definition {
    /// `def name signature`: the name with its least truncation
    /// marked, then `name:type[=default]` per positional parameter
    /// and `/name[:type][=default]` per qualifier, a bool when it has
    /// no type.
    pub(crate) fn start(signature: &str) -> Result<Self, Error> {
        let mut items = signature.split_whitespace();
        let name = items.next().ok_or_else(|| Error("def needs a name".into()))?;
        let (name, least) = named(name)?;
        let mut verb = Command {
            bind: name.to_ascii_lowercase(),
            name,
            least,
            category: "Macros".into(),
            help: "macro".into(),
            params: Vec::new(),
            quals: Vec::new(),
            exits: false,
            exclusive: Vec::new(),
            returns: None,
        };
        for item in items {
            arg(&mut verb, item)?;
        }
        let mut in_scope = parameters(&verb);
        in_scope.push(verb.clone());
        let scope = Definitions::from_commands(in_scope).map_err(|e| Error(e.to_string()))?;
        Ok(Self { verb, scope, body: Vec::new() })
    }

    /// The name being defined.
    pub(crate) fn name(&self) -> &str {
        &self.verb.name
    }

    /// One line of the definition: `end` finishes it, the macro worth
    /// what its last line is; anything else is read now, against
    /// `outer` beneath the parameters and the macro itself.
    pub(crate) fn line(&mut self, line: &str, outer: &dyn Defined) -> Result<Step, Diagnostic> {
        let line = line.trim();
        if line.eq_ignore_ascii_case("end") {
            let mut verb = self.verb.clone();
            verb.returns = self.body.last().and_then(Form::returns);
            return Ok(Step::Done(Box::new(Macro { verb, body: self.body.clone() })));
        }
        if line.is_empty() {
            return Ok(Step::More);
        }
        let form = read::read(line, &Scoped { inner: &self.scope, outer })?;
        self.body.push(form);
        Ok(Step::More)
    }
}

/// One signature item: `name:type[=default]` is a positional
/// parameter, `/name[:type][=default]` a qualifier, a bool when it
/// has no type.
fn arg(verb: &mut Command, item: &str) -> Result<(), Error> {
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
        Some(t) => {
            Some(ValueType::named(t).ok_or_else(|| Error(format!("{name} has no type \"{t}\"")))?)
        }
    };
    if let (Some(ty), Some(d)) = (ty, &default)
        && !d.starts_with('[')
        && ty.parse(d).is_none()
    {
        return Err(Error(format!("{name} takes {}, not \"{d}\"", ty.expected())));
    }
    if let Some(qual) = name.strip_prefix('/') {
        let (qname, least) =
            if qual.contains('*') { named(qual)? } else { (qual.to_ascii_uppercase(), qual.len()) };
        verb.quals.push(Qual {
            name: qname,
            least,
            ty: ty.unwrap_or(ValueType::Bool),
            default,
            check: Check::default(),
            optional: false,
            help: None,
        });
    } else {
        let ty = ty.ok_or_else(|| Error(format!("{name} needs a type")))?;
        verb.params.push(Param {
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

/// The parameters of `verb` as commands: each takes nothing and is
/// worth a value of its type.
fn parameters(verb: &Command) -> Vec<Command> {
    let params = verb.params.iter().map(|p| (p.name.as_str(), p.ty));
    let quals = verb.quals.iter().map(|q| (q.name.as_str(), q.ty));
    params
        .chain(quals)
        .map(|(name, ty)| Command {
            name: name.to_ascii_uppercase(),
            bind: name.to_ascii_lowercase(),
            least: name.len(),
            category: "Macros".into(),
            help: format!("{} of {}", name.to_ascii_lowercase(), verb.name),
            params: Vec::new(),
            quals: Vec::new(),
            exits: false,
            exclusive: Vec::new(),
            returns: Some(ty),
        })
        .collect()
}

impl Macros {
    /// Keep `macro_`, in place of one of the same name.
    pub(crate) fn define(&mut self, macro_: Macro) -> Result<(), Error> {
        let mut verbs: Vec<Command> = self
            .definitions
            .commands()
            .iter()
            .filter(|v| v.name != macro_.verb.name)
            .cloned()
            .collect();
        verbs.push(macro_.verb.clone());
        self.definitions = Definitions::from_commands(verbs).map_err(|e| Error(e.to_string()))?;
        self.bodies.insert(macro_.verb.name.clone(), macro_.body);
        Ok(())
    }

    /// The command `word` names, when it is a macro's.
    pub(crate) fn command(&self, word: &str) -> Option<&Command> {
        self.definitions.command(word)
    }

    /// What a bound call to a macro is worth: its body, in the scope
    /// where each parameter is a command worth the value the call
    /// gave it.
    pub(crate) fn expansion(&self, bound: &Invocation<'_>) -> Option<Expansion> {
        let body = self.bodies.get(&bound.verb.name)?;
        let params =
            bound.verb.params.iter().enumerate().map(|(i, _)| bound.params.get(i).cloned());
        let quals = bound.verb.quals.iter().map(|q| bound.quals.get(&q.name).cloned());
        let scope = parameters(bound.verb).into_iter().zip(params.chain(quals)).collect();
        Some(Expansion { body: body.clone(), scope })
    }

    pub(crate) fn names(&self) -> Vec<String> {
        self.definitions.commands().iter().map(|c| c.name.clone()).collect()
    }

    /// The macros as help entries, under Macros.
    pub(crate) fn help(&self) -> Vec<HelpEntry> {
        self.definitions.help()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::apps::command::definitions::Value;
    use crate::apps::command::read::Arg;
    use crate::types::station;

    const OUTER: &str = r#"
command "l*ist" returns="msglist" help="List" {
    args {
        param "range" type="msglist" default="[new]"
        qual "da*ys" type="int"
        qual "mi*ne" type="bool" default=#false
    }
}
command "k*ill" help="Kill" {
    args {
        param "range" type="msglist" min=1 max=3
    }
}
command "n*ew" returns="msglist" help="New"
command "b*ye" help="Leave" exits=#true
abbrev "LM" "list /mine"
command "p*ick" returns="command" help="Pick" {
    args {
        param "which" type="word"
    }
}
"#;

    fn ids(v: &[u32]) -> Value {
        Value::MsgList(crate::types::message::Selection::Ids(
            v.iter().map(|n| crate::types::message::Id(*n)).collect(),
        ))
    }

    fn outer() -> Definitions {
        Definitions::parse(OUTER).unwrap()
    }

    fn sweep() -> Macro {
        let outer = outer();
        let mut d =
            Definition::start("sw*eep range:msglist who:station=n7lem /da*ys:int=30 /mi*ne:bool")
                .unwrap();
        assert_eq!(d.line("list [range] /days=[days] /mine=[mine]", &outer).unwrap(), Step::More);
        assert_eq!(d.line("", &outer).unwrap(), Step::More);
        assert_eq!(d.line("kill [list /days=[days]] [range]", &outer).unwrap(), Step::More);
        match d.line("END", &outer).unwrap() {
            Step::Done(m) => *m,
            Step::More => panic!("not done"),
        }
    }

    fn shown(arg: &Arg) -> String {
        match arg {
            Arg::Value(v) => v.to_string(),
            Arg::Call(f) | Arg::Widened(f, _) => format!("[{}]", f.name()),
        }
    }

    fn shape(form: &Form) -> (String, Vec<String>, Vec<(String, String)>) {
        let Form::Call(call) = form else { panic!("{}", form.name()) };
        (
            call.verb.name.clone(),
            call.params.iter().map(shown).collect(),
            call.quals.iter().map(|(k, v)| (k.clone(), shown(v))).collect(),
        )
    }

    #[test]
    fn a_definition_is_its_signature_and_its_body_read() {
        let m = sweep();
        assert_eq!(m.verb.name, "SWEEP");
        assert_eq!(m.verb.usage(), "SW[EEP] range [who] [/DA[YS]=int] [/MI[NE]]");
        assert_eq!(
            shape(&m.body[0]),
            (
                "LIST".to_string(),
                vec!["[RANGE]".to_string()],
                vec![
                    ("DAYS".to_string(), "[DAYS]".to_string()),
                    ("MINE".to_string(), "[MINE]".to_string())
                ]
            )
        );
        assert_eq!(
            shape(&m.body[1]),
            ("KILL".to_string(), vec!["[LIST]".to_string(), "[RANGE]".to_string()], vec![])
        );
        let Form::Call(first) = &m.body[0] else { panic!("a call") };
        let Arg::Call(range) = &first.params[0] else { panic!("a call") };
        let Form::Call(range) = &**range else { panic!("a call") };
        assert_eq!(range.verb.returns, Some(ValueType::MsgList));
        assert_eq!(range.verb.usage(), "RANGE");
        assert_eq!(range.verb.help, "range of SWEEP");
        assert_eq!(m.body.len(), 2);
    }

    #[test]
    fn a_body_line_may_be_a_computed_form() {
        let outer = outer();
        let mut d = Definition::start("ch*oose which:word range:msglist").unwrap();
        assert_eq!(d.line("[pick [which]] [range]", &outer).unwrap(), Step::More);
        let Step::Done(m) = d.line("end", &outer).unwrap() else { panic!("done") };
        let Form::Computed(computed) = &m.body[0] else { panic!("computed") };
        assert_eq!(computed.operator.name(), "PICK");
        assert_eq!(computed.pieces, "[range]");
        assert_eq!(
            m.verb.returns, None,
            "what a computed form gives is not known until it is evaluated"
        );
    }

    #[test]
    fn a_body_line_may_start_with_an_abbreviation() {
        let outer = outer();
        let mut d = Definition::start("mi*ne range:msglist").unwrap();
        assert_eq!(d.line("lm [range]", &outer).unwrap(), Step::More);
        let Step::Done(m) = d.line("end", &outer).unwrap() else { panic!("done") };
        assert_eq!(
            shape(&m.body[0]),
            (
                "LIST".to_string(),
                vec!["[RANGE]".to_string()],
                vec![("MINE".to_string(), "yes".to_string())]
            )
        );
    }

    #[test]
    fn a_signature_or_a_line_the_definition_cannot_take_is_refused() {
        let refused = |signature: &str| Definition::start(signature).unwrap_err().to_string();
        assert_eq!(refused(""), "def needs a name");
        assert_eq!(refused("sweep"), "sweep needs a * at its least truncation");
        assert_eq!(refused("if x:int"), "if is a special form");
        assert_eq!(refused("e*nd"), "e*nd is a special form");
        assert_eq!(refused("sw*eep days"), "days needs a type");
        assert_eq!(refused("sw*eep /x:blob"), "/x has no type \"blob\"");
        assert_eq!(refused("sw*eep a:int=x"), "a takes an integer, not \"x\"");
        assert_eq!(refused("sw*eep a:int a:int"), "commands A and A both answer to A");
        let outer = outer();
        let mut d = Definition::start("sw*eep range:msglist who:station").unwrap();
        assert_eq!(
            d.line("nosuch [range]", &outer).unwrap_err().to_string(),
            "*** Unknown command: nosuch"
        );
        assert_eq!(
            d.line("list [who]", &outer).unwrap_err().to_string(),
            "*** LIST: range takes a message list, not \"[who]\""
        );
        assert_eq!(d.line("list [range]", &outer).unwrap(), Step::More);
        let Step::Done(m) = d.line("end", &outer).unwrap() else { panic!("done") };
        assert_eq!(m.body.len(), 1);
    }

    #[test]
    fn a_call_is_worth_its_body_in_the_scope_of_its_parameters() {
        let mut macros = Macros::default();
        macros.define(sweep()).unwrap();
        let k1abc = station::Id::parse("K1ABC").unwrap();
        let bound = Invocation {
            given: Vec::new(),
            verb: macros.command("sw").unwrap(),
            params: vec![ids(&[1, 2, 3, 4, 5]), Value::Station(k1abc.clone())],
            quals: [("DAYS".to_string(), Value::Int(14)), ("MINE".to_string(), Value::Bool(true))]
                .into_iter()
                .collect(),
        };
        let expansion = macros.expansion(&bound).unwrap();
        assert_eq!(expansion.body, sweep().body);
        let scope: Vec<(String, Option<ValueType>, Option<Value>)> =
            expansion.scope.iter().map(|(c, v)| (c.name.clone(), c.returns, v.clone())).collect();
        assert_eq!(
            scope,
            vec![
                ("RANGE".to_string(), Some(ValueType::MsgList), Some(ids(&[1, 2, 3, 4, 5]))),
                ("WHO".to_string(), Some(ValueType::Station), Some(Value::Station(k1abc))),
                ("DAYS".to_string(), Some(ValueType::Int), Some(Value::Int(14))),
                ("MINE".to_string(), Some(ValueType::Bool), Some(Value::Bool(true))),
            ]
        );
        let bare = Invocation {
            given: Vec::new(),
            verb: macros.command("sweep").unwrap(),
            params: vec![ids(&[7])],
            quals: BTreeMap::new(),
        };
        let values: Vec<Option<Value>> =
            macros.expansion(&bare).unwrap().scope.into_iter().map(|(_, v)| v).collect();
        assert_eq!(values, vec![Some(ids(&[7])), None, None, None]);
        let list = outer();
        let not_a_macro = Invocation {
            given: Vec::new(),
            verb: list.command("list").unwrap(),
            params: vec![],
            quals: BTreeMap::new(),
        };
        assert_eq!(macros.expansion(&not_a_macro), None);
    }

    #[test]
    fn a_macro_is_help_under_macros_and_a_clashing_name_is_refused() {
        let outer = outer();
        let mut macros = Macros::default();
        macros.define(sweep()).unwrap();
        let entries = macros.help();
        assert_eq!(
            (entries[0].category.as_ref(), entries[0].command.as_ref()),
            ("Macros", "SW[EEP]")
        );
        let mut d = Definition::start("sw*ing").unwrap();
        let Step::Done(again) = d.line("end", &outer).unwrap() else { panic!("done") };
        assert_eq!(
            macros.define(*again).unwrap_err().to_string(),
            "commands SWEEP and SWING both answer to SW"
        );
        let mut d = Definition::start("sw*eep").unwrap();
        d.line("bye", &outer).unwrap();
        let Step::Done(replaced) = d.line("end", &outer).unwrap() else { panic!("done") };
        macros.define(*replaced).unwrap();
        let bound = Invocation {
            given: Vec::new(),
            verb: macros.command("sw").unwrap(),
            params: vec![],
            quals: BTreeMap::new(),
        };
        let body = macros.expansion(&bound).unwrap().body;
        assert_eq!(body.len(), 1);
        assert_eq!(body[0].name(), "BYE");
    }
}
