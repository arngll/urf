// SPDX-License-Identifier: ISC

//! Macros: named procedures that the user defines at the prompt.  The `def`
//! line gives the macro's signature, and the lines after it are the body.
//! Each line of the body is read when the macro is defined, against the
//! stack and the macro's own parameters, and again whenever it runs.  Each
//! parameter is a command in the body's scope, called as `[name]`.  Calling
//! a macro evaluates its body in that scope.
//!
//! Design: [command-definitions](/docs/ubbnode/design/command-definitions.md)

use std::collections::BTreeMap;

use bstr::{BStr, BString, ByteSlice};
use urf_mail::octets;

use super::eval::Expansion;
use crate::definitions::HelpEntry;
use crate::definitions::read::{self, Defined, Named};
use crate::definitions::{
    Check, Command, Definitions, Diagnostic, Invocation, Param, Qual, ValueType, is_special_form,
};

/// A defined macro: the command that a call to it resolves to, and its
/// body.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Macro {
    pub verb: Command,
    pub body: Vec<BString>,
}

/// A definition in progress: the signature from the `def` line, and the
/// body lines read so far.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Definition {
    verb: Command,
    scope: Definitions,
    body: Vec<BString>,
}

/// The result of adding a line to a definition.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Step {
    More,
    Done(Box<Macro>),
}

/// Why a definition, or a line of one, was refused.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Error(pub BString);

impl From<BString> for Error {
    fn from(why: BString) -> Self {
        Self(why)
    }
}

impl From<String> for Error {
    fn from(why: String) -> Self {
        Self(why.into())
    }
}

/// The macros defined in a session.
#[derive(Debug, Clone, Default)]
pub(crate) struct Macros {
    definitions: Definitions,
    bodies: BTreeMap<String, Vec<BString>>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Unreadable {
    pub name: String,
    pub why: Diagnostic,
}

struct Scoped<'a> {
    inner: &'a [Command],
    outer: &'a dyn Defined,
}

impl Defined for Scoped<'_> {
    fn named(&self, word: &BStr) -> Option<Named> {
        let inner = self.inner.iter().find(|command| command.answers_to(word));
        inner.cloned().map(Named::Command).or_else(|| self.outer.named(word))
    }
}

fn ascii(name: &[u8]) -> Result<&str, Error> {
    let ascii = std::str::from_utf8(name).ok().filter(|name| name.is_ascii());
    ascii.ok_or_else(|| octets::between("", name, " is not a name in ASCII").into())
}

/// Split a name at the `*` that marks its least truncation.
fn named(name: &str) -> Result<(String, usize), Error> {
    if is_special_form(&name.replace('*', "")) {
        return Err(format!("{name} is a special form").into());
    }
    crate::definitions::truncated(name)
        .ok_or_else(|| format!("{name} needs a * at its least truncation").into())
}

impl Definition {
    /// Start a definition from the text after `def`: the name with its
    /// least truncation marked, then `name:type[=default]` for each
    /// positional parameter and `/name[:type][=default]` for each
    /// qualifier.  A qualifier with no type is a bool.
    pub(crate) fn start(signature: impl AsRef<[u8]>) -> Result<Self, Error> {
        let words = signature.as_ref().split(u8::is_ascii_whitespace);
        let mut items = words.filter(|word| !word.is_empty());
        let name = items.next().ok_or_else(|| Error("def needs a name".into()))?;
        let (name, least) = named(ascii(name)?)?;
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
        let scope = Definitions::from_commands(in_scope).map_err(|e| e.to_string())?;
        Ok(Self { verb, scope, body: Vec::new() })
    }

    /// The name being defined.
    pub(crate) fn name(&self) -> &str {
        &self.verb.name
    }

    /// Add one line to the definition.  `end` finishes it, and the macro
    /// returns what its last line returns.  Any other line is read at once,
    /// looking names up in the parameters and the macro itself before
    /// `outer`.
    pub(crate) fn line(
        &mut self,
        line: impl AsRef<[u8]>,
        outer: &dyn Defined,
    ) -> Result<Step, Diagnostic> {
        let line = line.as_ref().trim_ascii();
        if line.eq_ignore_ascii_case(b"end") {
            let defined = Macro { verb: self.verb.clone(), body: self.body.clone() };
            return Ok(Step::Done(Box::new(defined)));
        }
        if line.is_empty() {
            return Ok(Step::More);
        }
        let form = read::read(line, &Scoped { inner: self.scope.commands(), outer })?;
        self.verb.returns = form.returns();
        self.body.push(line.into());
        Ok(Step::More)
    }
}

/// Add one signature item to `verb`.  `name:type[=default]` is a positional
/// parameter and `/name[:type][=default]` is a qualifier, which is a bool
/// if it has no type.
fn arg(verb: &mut Command, item: &[u8]) -> Result<(), Error> {
    let (spec, default) = match item.split_once_str(b"=") {
        Some((spec, default)) => (spec, Some(BString::from(default))),
        None => (item, None),
    };
    let spec = ascii(spec)?;
    let (name, ty) = match spec.split_once(':') {
        Some((n, t)) => (n, Some(t)),
        None => (spec, None),
    };
    let ty = match ty {
        None => None,
        Some(t) => Some(ValueType::named(t).ok_or_else(|| format!("{name} has no type \"{t}\""))?),
    };
    if let (Some(ty), Some(d)) = (ty, &default)
        && !d.starts_with(b"[")
        && ty.parse(d).is_none()
    {
        let takes = format!("{name} takes {}, not \"", ty.expected());
        return Err(octets::between(&takes, d, "\"").into());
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
        let ty = ty.ok_or_else(|| format!("{name} needs a type"))?;
        verb.params.push(Param {
            name: name.to_owned(),
            ty,
            default,
            min: 1,
            max: 1,
            check: Check::default(),
            spcvals: Vec::new(),
            help: None,
        });
    }
    Ok(())
}

/// The parameters of `verb` as commands.  Each has no arguments and returns
/// a value of the parameter's type.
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
    /// Add `macro_`, replacing any macro with the same name.
    pub(crate) fn define(&mut self, macro_: Macro) -> Result<(), Error> {
        let mut verbs: Vec<Command> = self
            .definitions
            .commands()
            .iter()
            .filter(|v| v.name != macro_.verb.name)
            .cloned()
            .collect();
        verbs.push(macro_.verb.clone());
        self.definitions = Definitions::from_commands(verbs).map_err(|e| e.to_string())?;
        self.bodies.insert(macro_.verb.name.clone(), macro_.body);
        Ok(())
    }

    /// The macro that `word` names, if there is one.
    pub(crate) fn command(&self, word: impl AsRef<[u8]>) -> Option<&Command> {
        self.definitions.command(word)
    }

    /// The body of the macro that `bound` calls, with the scope to evaluate
    /// it in, where each parameter is a command that returns the value
    /// given in the call.
    pub(crate) fn expansion(&self, bound: &Invocation<'_>) -> Option<Expansion> {
        let body = self.bodies.get(&bound.verb.name)?;
        let params =
            bound.verb.params.iter().enumerate().map(|(i, _)| bound.params.get(i).cloned());
        let quals = bound.verb.quals.iter().map(|q| bound.quals.get(&q.name).cloned());
        let scope = parameters(bound.verb).into_iter().zip(params.chain(quals)).collect();
        Some(Expansion { body: body.clone(), scope })
    }

    fn returned(
        &self,
        verb: &Command,
        stack: &dyn Defined,
    ) -> Result<Option<ValueType>, Diagnostic> {
        let scope = parameters(verb);
        let mut returned = None;
        for line in self.bodies.get(&verb.name).into_iter().flatten() {
            returned = read::read(line, &Scoped { inner: &scope, outer: stack })?.returns();
        }
        Ok(returned)
    }

    pub(crate) fn unreadable(&self, stack: &dyn Defined) -> Vec<Unreadable> {
        let commands = self.definitions.commands().iter();
        commands
            .filter_map(|verb| {
                let why = self.returned(verb, stack).err()?;
                Some(Unreadable { name: verb.name.clone(), why })
            })
            .collect()
    }

    pub(crate) fn changed_returns(&self, stack: &dyn Defined) -> Vec<(String, Option<ValueType>)> {
        let commands = self.definitions.commands().iter();
        commands
            .filter_map(|verb| {
                let returned = self.returned(verb, stack).ok()?;
                (returned != verb.returns).then(|| (verb.name.clone(), returned))
            })
            .collect()
    }

    pub(crate) fn set_returns(&mut self, name: &str, returns: Option<ValueType>) {
        self.definitions.set_returns(name, returns);
    }

    pub(crate) fn names(&self) -> Vec<String> {
        self.definitions.commands().iter().map(|c| c.name.clone()).collect()
    }

    /// Help entries for the macros, in the Macros category.
    pub(crate) fn help(&self) -> Vec<HelpEntry> {
        self.definitions.help()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::definitions::Value;
    use crate::definitions::read::{Arg, Form};
    use urf::station;
    use urf_mail::message;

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

    fn numbers(typed: &str) -> Value {
        Value::Numbers(message::Numbers::parse(typed).unwrap())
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

    fn body_read(m: &Macro) -> Vec<Form> {
        let outer = outer();
        let scope = parameters(&m.verb);
        let scoped = Scoped { inner: &scope, outer: &outer };
        m.body.iter().map(|line| read::read(line, &scoped).unwrap()).collect()
    }

    fn shown(arg: &Arg) -> String {
        match arg {
            Arg::Value(v) => v.to_bstring().to_string(),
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
            m.body,
            ["list [range] /days=[days] /mine=[mine]", "kill [list /days=[days]] [range]"]
        );
        let body = body_read(&m);
        assert_eq!(
            shape(&body[0]),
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
            shape(&body[1]),
            ("KILL".to_string(), vec!["[LIST]".to_string(), "[RANGE]".to_string()], vec![])
        );
        let Form::Call(first) = &body[0] else { panic!("a call") };
        let Arg::Call(range) = &first.params[0] else { panic!("a call") };
        let Form::Call(range) = &**range else { panic!("a call") };
        assert_eq!(range.verb.returns, Some(ValueType::MsgList));
        assert_eq!(range.verb.usage(), "RANGE");
        assert_eq!(range.verb.help, "range of SWEEP");
    }

    #[test]
    fn a_body_line_may_be_a_computed_form() {
        let outer = outer();
        let mut d = Definition::start("ch*oose which:word range:msglist").unwrap();
        assert_eq!(d.line("[pick [which]] [range]", &outer).unwrap(), Step::More);
        let Step::Done(m) = d.line("end", &outer).unwrap() else { panic!("done") };
        let Form::Computed(computed) = &body_read(&m)[0] else { panic!("computed") };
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
            shape(&body_read(&m)[0]),
            (
                "LIST".to_string(),
                vec!["[RANGE]".to_string()],
                vec![("MINE".to_string(), "yes".to_string())]
            )
        );
    }

    #[test]
    fn a_signature_or_a_line_the_definition_cannot_take_is_refused() {
        let refused = |signature: &str| Definition::start(signature).unwrap_err().0;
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
            d.line("nosuch [range]", &outer).unwrap_err().to_bstring(),
            "*** Unknown command: nosuch"
        );
        assert_eq!(
            d.line("list [who]", &outer).unwrap_err().to_bstring(),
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
        let k1abc = "K1ABC".parse::<station::Id>().unwrap();
        let bound = Invocation {
            given: Vec::new(),
            verb: macros.command("sw").unwrap(),
            params: vec![numbers("1-5"), Value::Station(k1abc)],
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
                ("RANGE".to_string(), Some(ValueType::MsgList), Some(numbers("1-5"))),
                ("WHO".to_string(), Some(ValueType::Station), Some(Value::Station(k1abc))),
                ("DAYS".to_string(), Some(ValueType::Int), Some(Value::Int(14))),
                ("MINE".to_string(), Some(ValueType::Bool), Some(Value::Bool(true))),
            ]
        );
        let bare = Invocation {
            given: Vec::new(),
            verb: macros.command("sweep").unwrap(),
            params: vec![numbers("7")],
            quals: BTreeMap::new(),
        };
        let values: Vec<Option<Value>> =
            macros.expansion(&bare).unwrap().scope.into_iter().map(|(_, v)| v).collect();
        assert_eq!(values, vec![Some(numbers("7")), None, None, None]);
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
            macros.define(*again).unwrap_err().0,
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
        assert_eq!(body, ["bye"]);
    }
}
