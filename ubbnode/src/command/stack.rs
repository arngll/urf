// SPDX-License-Identifier: ISC

//! A stack of command parsers.
//!
//! Design: [composable-commands](/docs/ubbnode/design/composable-commands.md)
//!
//! [`CommandParser`] is the interface to a parser for one category of
//! commands (node, mail, sysop, etc.).  [`CommandStack`] tries its parsers
//! in order, and the first one that knows a command handles it.

use async_trait::async_trait;
use bstr::{BStr, BString};

use super::line::Response;
use crate::command::eval::BoxFuture;
use crate::command::eval::Control;
use crate::command::eval::Evaluated;
use crate::command::eval::Expansion;
use crate::command::eval::Outcome;
use crate::command::macros::Definition;
use crate::command::macros::Error;
use crate::command::macros::Macro;
use crate::command::macros::Macros;
use crate::command::macros::Step;
use crate::command::macros::Unreadable;
use crate::definitions::Abbrev;
use crate::definitions::Command;
use crate::definitions::Diagnostic;
use crate::definitions::HelpEntry;
use crate::definitions::Invocation;
use crate::definitions::Part;
use crate::definitions::Value;
use crate::definitions::ValueType;
use crate::definitions::listing;
use crate::definitions::read;
use crate::definitions::read::Arg;
use crate::definitions::read::Call;
use crate::definitions::read::Defined;
use crate::definitions::read::Form;
use crate::definitions::read::Named;
use crate::session;
use urf_mail::{message, octets};

/// A command parser that can attempt to handle a line of input.
///
/// Each parser owns a category of commands and the handles needed to
/// execute them.  Parsers are composed into a [`CommandStack`] at session
/// construction time, based on node configuration and authentication state.
#[async_trait]
pub(crate) trait CommandParser: Send + Sync {
    /// Help entries contributed by this parser.
    fn help_entries(&self) -> Vec<HelpEntry>;

    fn names(&self) -> Vec<String>;

    /// The command this parser has for `word`.
    fn command(&self, word: &BStr) -> Option<Command>;

    /// What `word` abbreviates in this parser's definitions.
    fn abbrev(&self, word: &BStr) -> Option<Abbrev>;

    fn area(&self) -> Option<message::Area>;

    /// Evaluate a call bound to one of this parser's commands.
    async fn evaluate(
        &mut self,
        bound: &Invocation<'_>,
        state: &mut session::State,
    ) -> Option<Result<Evaluated, Diagnostic>>;
}

/// A composed command parser built from a stack of sub-parsers.
///
/// Dispatch tries the parsers from top to bottom, and the first that
/// evaluates the invocation wins.  An invocation that no parser knows is
/// `Diagnostic::Unknown`.
pub(crate) struct CommandStack {
    parsers: Vec<Box<dyn CommandParser>>,
    macros: Macros,
    defining: Option<Definition>,
    scopes: Vec<Vec<(Command, Option<Value>)>>,
    /// Macro lines run so far for the line being dispatched.
    steps: usize,
}

/// The most macro lines that one typed line may run.
const STEP_LIMIT: usize = 64;

impl CommandStack {
    /// Create a new command stack from an ordered list of parsers.
    pub(crate) fn new(parsers: Vec<Box<dyn CommandParser>>) -> Self {
        Self { parsers, macros: Macros::default(), defining: None, scopes: Vec::new(), steps: 0 }
    }

    /// Push a parser to the front of the stack, ahead of every other.
    pub(crate) fn push_front(&mut self, parser: Box<dyn CommandParser>) {
        self.parsers.insert(0, parser);
    }

    fn define(&mut self, macro_: Macro) -> Result<Vec<Unreadable>, Error> {
        self.macros.define(macro_)?;
        for _ in self.macros.names() {
            let changed = self.macros.changed_returns(&*self);
            if changed.is_empty() {
                break;
            }
            for (name, returns) in changed {
                self.macros.set_returns(&name, returns);
            }
        }
        Ok(self.macros.unreadable(&*self))
    }

    pub(crate) fn defining(&self) -> bool {
        self.defining.is_some()
    }

    /// Read and evaluate `line`, and return the responses for the session
    /// to send and act on.
    pub(crate) async fn dispatch(
        &mut self,
        line: impl AsRef<[u8]>,
        state: &mut session::State,
    ) -> Vec<Response> {
        self.run(line, state).await.into_iter().flat_map(print).collect()
    }

    pub(crate) async fn run(
        &mut self,
        line: impl AsRef<[u8]>,
        state: &mut session::State,
    ) -> Vec<Result<Evaluated, Diagnostic>> {
        if let Some(mut definition) = self.defining.take() {
            return match definition.line(&line, &*self) {
                Ok(Step::More) => {
                    self.defining = Some(definition);
                    Vec::new()
                }
                Ok(Step::Done(defined)) => {
                    let name = defined.verb.name.clone();
                    let said = match self.define(*defined) {
                        Ok(unreadable) => {
                            let defined = format!("{name} defined\n").into();
                            let unread = unreadable.into_iter().map(|Unreadable { name, why }| {
                                let what = format!("{name} can no longer be read:\n");
                                octets::between(&what, why.to_bstring(), "\n")
                            });
                            bstr::concat(std::iter::once(defined).chain(unread)).into()
                        }
                        Err(Error(why)) => octets::between("*** ", why, "\n"),
                    };
                    vec![Ok(Evaluated::text(said))]
                }
                Err(e) => {
                    self.defining = Some(definition);
                    vec![Err(e)]
                }
            };
        }
        let trimmed = line.as_ref().trim_ascii();
        let end = trimmed.iter().position(u8::is_ascii_whitespace).unwrap_or(trimmed.len());
        let (word, rest) = trimmed.split_at(end);
        if word.eq_ignore_ascii_case(b"def") {
            return match Definition::start(rest) {
                Ok(definition) => {
                    let name = definition.name().to_owned();
                    self.defining = Some(definition);
                    vec![Ok(Evaluated::text(format!("Defining {name}; end ends it\n")))]
                }
                Err(Error(why)) => {
                    vec![Ok(Evaluated::text(octets::between("*** ", why, "\n")))]
                }
            };
        }
        if word.eq_ignore_ascii_case(b"end") {
            return vec![Ok(Evaluated::text("*** end outside a definition\n"))];
        }
        self.steps = 0;
        let form = match read::read(&line, &*self) {
            Ok(form) => form,
            Err(shown) => return vec![Err(shown)],
        };
        match self.eval_form(&form, state).await {
            Ok(Outcome::Expanded(expansion)) => self.expand(&form.name(), expansion, state).await,
            Ok(Outcome::Value(evaluated)) => vec![Ok(evaluated)],
            Err(shown) => vec![Err(shown)],
        }
    }

    fn eval_form<'a>(
        &'a mut self,
        form: &'a Form,
        state: &'a mut session::State,
    ) -> BoxFuture<'a, Result<Outcome, Diagnostic>> {
        Box::pin(async move {
            match form {
                Form::Call(call) => self.eval(call, state).await,
                Form::Computed(computed) => {
                    let got = self.evaluated(&computed.operator, state).await?;
                    if got.control.leaves() {
                        return Ok(Outcome::Value(got));
                    }
                    let name = match got.value {
                        Some(Value::Command(name)) => name,
                        other => {
                            return Err(Diagnostic::Malformed {
                                verb: form.name(),
                                what: format!(
                                    "gives {}, not a command",
                                    other.map_or("nothing", |v| v.ty().expected())
                                )
                                .into(),
                            });
                        }
                    };
                    let line = octets::between(&format!("{name} "), &computed.pieces, "");
                    let bound = read::read(&line, &*self)?;
                    self.eval_form(&bound, state).await
                }
            }
        })
    }

    fn evaluated<'a>(
        &'a mut self,
        form: &'a Form,
        state: &'a mut session::State,
    ) -> BoxFuture<'a, Result<Evaluated, Diagnostic>> {
        Box::pin(async move {
            match self.eval_form(form, state).await? {
                Outcome::Value(evaluated) => Ok(evaluated),
                Outcome::Expanded(expansion) => {
                    let mut steps = self.expand(&form.name(), expansion, state).await;
                    steps.pop().unwrap_or_else(|| Ok(Evaluated::nothing()))
                }
            }
        })
    }

    async fn eval(
        &mut self,
        call: &Call,
        state: &mut session::State,
    ) -> Result<Outcome, Diagnostic> {
        let mut params = Vec::with_capacity(call.params.len());
        for (i, arg) in call.params.iter().enumerate() {
            let param = call
                .verb
                .params
                .get(i)
                .or_else(|| call.verb.params.last())
                .ok_or_else(|| Diagnostic::Usage(call.verb.usage()))?;
            match self.value_of(arg, param.ty, &call.verb.name, &param.name, state).await? {
                Ok(value) => params.push(value),
                Err(left) => return Ok(Outcome::Value(left)),
            }
        }
        let mut quals = std::collections::BTreeMap::new();
        for (name, arg) in &call.quals {
            let Some(ty) = call.verb.quals.iter().find(|q| &q.name == name).map(|q| q.ty) else {
                continue;
            };
            let place = format!("/{name}");
            match self.value_of(arg, ty, &call.verb.name, &place, state).await? {
                Ok(value) => quals.insert(name.clone(), value),
                Err(left) => return Ok(Outcome::Value(left)),
            };
        }
        let bound = Invocation { verb: &call.verb, params, quals, given: call.given.clone() };
        if let Some((_, value)) = self.scoped(|(c, _)| c == bound.verb) {
            return Ok(Outcome::Value(Evaluated { value: value.clone(), control: Control::Stay }));
        }
        if let Some(expansion) = self.macros.expansion(&bound) {
            return Ok(Outcome::Expanded(expansion));
        }
        for parser in &mut self.parsers {
            if let Some(result) = parser.evaluate(&bound, state).await {
                return Ok(Outcome::Value(result?));
            }
        }
        Err(Diagnostic::unknown(&call.verb.name))
    }

    fn scoped(
        &self,
        is: impl Fn(&&(Command, Option<Value>)) -> bool,
    ) -> Option<&(Command, Option<Value>)> {
        self.scopes.last()?.iter().find(is)
    }

    fn placed(&self, value: Value, state: &session::State) -> Value {
        let user = state.id.operator();
        let current = self.parsers.iter().find_map(|parser| parser.area());
        value.placed(&current.unwrap_or_else(|| message::Area::of_user(user)), user)
    }

    /// The value of an argument.  A nested call is evaluated, and its value
    /// is converted to the type expected in that place.  If the call leaves
    /// the session the line ends there, and the inner `Err` holds its
    /// result.
    async fn value_of(
        &mut self,
        arg: &Arg,
        ty: ValueType,
        verb: &str,
        place: &str,
        state: &mut session::State,
    ) -> Result<Result<Value, Evaluated>, Diagnostic> {
        match arg {
            Arg::Value(value) => Ok(Ok(self.placed(value.clone(), state))),
            Arg::Call(form) | Arg::Widened(form, _) => {
                let got = self.evaluated(form, state).await?;
                if got.control.leaves() {
                    return Ok(Err(got));
                }
                let Some(value) = got.value else {
                    return Err(Diagnostic::BadValue {
                        verb: verb.to_owned(),
                        place: place.to_owned(),
                        expected: ty.expected().to_owned(),
                        got: "nothing".into(),
                    });
                };
                let shown = value.to_bstring();
                let widened = match arg {
                    Arg::Widened(..) => value.widen(ty),
                    _ => (value.ty() == ty).then_some(value),
                };
                widened.map(|value| Ok(self.placed(value, state))).ok_or_else(|| {
                    Diagnostic::BadValue {
                        verb: verb.to_owned(),
                        place: place.to_owned(),
                        expected: ty.expected().to_owned(),
                        got: shown,
                    }
                })
            }
        }
    }

    /// Evaluate a macro's body and return the result of each call.  It
    /// stops early if a call fails or leaves the session, or when
    /// [`STEP_LIMIT`] is reached.
    fn expand<'a>(
        &'a mut self,
        verb: &'a str,
        expansion: Expansion,
        state: &'a mut session::State,
    ) -> BoxFuture<'a, Vec<Result<Evaluated, Diagnostic>>> {
        Box::pin(async move {
            let scoped = Scoped::enter(self, expansion.scope);
            let mut steps = Vec::new();
            for line in &expansion.body {
                if scoped.stack.steps >= STEP_LIMIT {
                    steps.push(Err(Diagnostic::Stopped {
                        verb: verb.to_ascii_uppercase(),
                        lines: STEP_LIMIT,
                    }));
                    break;
                }
                scoped.stack.steps += 1;
                let form = match read::read(line, &*scoped.stack) {
                    Ok(form) => form,
                    Err(e) => {
                        steps.push(Err(e));
                        break;
                    }
                };
                match scoped.stack.eval_form(&form, state).await {
                    Ok(Outcome::Expanded(inner)) => {
                        let name = form.name();
                        steps.extend(scoped.stack.expand(&name, inner, state).await);
                    }
                    Ok(Outcome::Value(value)) => steps.push(Ok(value)),
                    Err(e) => steps.push(Err(e)),
                }
                if steps.last().is_some_and(leaves) {
                    break;
                }
            }
            steps
        })
    }

    pub(crate) fn names(&self) -> Vec<String> {
        let mut names = self.macros.names();
        names.extend(self.parsers.iter().flat_map(|p| p.names()));
        names
    }

    /// Collect help entries from the macros and all parsers in the stack.
    pub(crate) fn help_entries(&self) -> Vec<HelpEntry> {
        let mut entries = self.macros.help();
        entries.extend(self.parsers.iter().flat_map(|p| p.help_entries()));
        entries
    }
}

struct Scoped<'a> {
    stack: &'a mut CommandStack,
}

impl<'a> Scoped<'a> {
    fn enter(stack: &'a mut CommandStack, scope: Vec<(Command, Option<Value>)>) -> Self {
        stack.scopes.push(scope);
        Self { stack }
    }
}

impl Drop for Scoped<'_> {
    fn drop(&mut self) {
        self.stack.scopes.pop();
    }
}

fn leaves(step: &Result<Evaluated, Diagnostic>) -> bool {
    match step {
        Ok(evaluated) => evaluated.control.leaves(),
        Err(_) => true,
    }
}

pub(crate) fn print(step: Result<Evaluated, Diagnostic>) -> Vec<Response> {
    match step {
        Ok(Evaluated { value, control }) => {
            let mut out = Vec::new();
            if let Some(value) = value {
                out.extend(said(value));
            }
            match control {
                Control::Stay | Control::Compose(_) => {}
                Control::Exit => out.push(Response::Disconnect),
                Control::Transition(next) => out.push(Response::Transition(next)),
            }
            out
        }
        Err(Diagnostic::Partway { done, why }) => {
            let mut out = said(*done);
            out.extend(print(Err(*why)));
            out
        }
        Err(shown) => vec![Response::Output(shown.line())],
    }
}

fn said(value: Value) -> Vec<Response> {
    let Value::Parts(parts) = value else {
        return vec![Response::Output(printed(&value))];
    };
    let said = |Part { text, message }| match message {
        Some(name) => Response::Message(name, text),
        None => Response::Output(text),
    };
    parts.into_iter().map(said).collect()
}

impl Defined for CommandStack {
    fn named(&self, word: &BStr) -> Option<Named> {
        self.scoped(|(c, _)| c.answers_to(word))
            .map(|(c, _)| Named::Command(c.clone()))
            .or_else(|| self.macros.command(word).cloned().map(Named::Command))
            .or_else(|| {
                self.parsers.iter().find_map(|p| {
                    p.abbrev(word)
                        .map(Named::Abbrev)
                        .or_else(|| p.command(word).map(Named::Command))
                })
            })
    }
}

/// Category display order for help output.
///
/// Categories are displayed in this fixed order, with entries sorted
/// alphabetically within each category.  Categories not in this list
/// appear at the end in alphabetical order.
const CATEGORY_ORDER: &[&str] = &[
    "Session",
    "Info",
    "Networks",
    "Ports",
    "BBS",
    "Mail",
    "Traffic",
    "Selections",
    "Profile",
    "Files",
    "Services",
    "Sysop",
];

/// A value as text ending in one newline, for printing.
fn printed(value: &Value) -> BString {
    let mut text = match value {
        Value::MsgList(message::Selection::Listed(entries)) => listing::message_list(entries),
        value => value.to_bstring(),
    };
    if !text.ends_with(b"\n") {
        text.push(b'\n');
    }
    text
}

/// Format help entries for display, grouped by category and sorted
/// alphabetically within each.  Categories appear in the order given by
/// [`CATEGORY_ORDER`].
pub(crate) fn format_help(entries: &[HelpEntry]) -> String {
    use std::collections::BTreeMap;

    let mut categories: BTreeMap<&str, Vec<&HelpEntry>> = BTreeMap::new();
    for entry in entries {
        categories.entry(entry.category.as_ref()).or_default().push(entry);
    }

    for entries in categories.values_mut() {
        entries.sort_by(|a, b| a.command.cmp(&b.command));
    }

    let max_cmd_width = entries.iter().map(|e| e.command.len()).max().unwrap_or(0);

    let mut output = String::new();

    let mut emitted = std::collections::HashSet::new();
    for &category in CATEGORY_ORDER {
        if let Some(entries) = categories.get(category) {
            format_category(&mut output, category, entries, max_cmd_width);
            emitted.insert(category);
        }
    }

    // Emit any remaining categories (alphabetical, since BTreeMap).
    for (category, entries) in &categories {
        if !emitted.contains(*category) {
            format_category(&mut output, category, entries, max_cmd_width);
        }
    }

    output
}

pub(crate) fn help_on(word: &BStr, own: &dyn Defined, stack: &dyn Defined) -> BString {
    match own.named(word).or_else(|| stack.named(word)) {
        Some(Named::Command(command)) => {
            format!("{}\n  {}\n", command.usage(), command.help).into()
        }
        Some(Named::Abbrev(Abbrev { name, expansion })) => {
            format!("{name} stands for {expansion}\n").into()
        }
        None => Diagnostic::Unknown(word.into()).line(),
    }
}

pub(crate) fn format_names(mut names: Vec<String>) -> String {
    names.sort();
    names.dedup();
    let mut lines: Vec<String> = Vec::new();
    for name in names {
        match lines.last_mut() {
            Some(line) if line.len() + 1 + name.len() < 80 => {
                line.push(' ');
                line.push_str(&name);
            }
            _ => lines.push(name),
        }
    }
    lines.iter().flat_map(|line| [line.as_str(), "\n"]).collect()
}

fn format_category(
    output: &mut String,
    category: &str,
    entries: &[&HelpEntry],
    max_cmd_width: usize,
) {
    use std::fmt::Write;
    let _ = writeln!(output, "{category}:");
    for entry in entries {
        let _ = writeln!(
            output,
            "  {:<width$}  {}",
            entry.command,
            entry.description,
            width = max_cmd_width
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::command::eval::Commands;
    use crate::definitions::bind::Bound;
    use crate::definitions::bind::Reads;
    use crate::definitions::bind::Signature;
    use crate::test_util::test_state;

    use super::super::definitions_parser::DefinitionsParser;
    use crate::definitions::Definitions;

    /// The information commands the stack tests define.
    #[derive(Debug, Clone, PartialEq, Eq)]
    enum InfoSet {
        Me,
        Version,
        Bye,
        Pick(BString),
        Count,
    }

    const INFO_SIGNATURES: &[Signature] = &[
        Signature { operation: "me", params: &[], quals: &[] },
        Signature { operation: "version", params: &[], quals: &[] },
        Signature { operation: "bye", params: &[], quals: &[] },
        Signature {
            operation: "pick",
            params: &[Reads::required("which", ValueType::Word)],
            quals: &[],
        },
        Signature { operation: "count", params: &[], quals: &[] },
    ];

    const MAIL_SIGNATURES: &[Signature] = &[
        Signature {
            operation: "list",
            params: &[Reads::optional("range", ValueType::MsgList)],
            quals: &[Reads::optional("from", ValueType::Station)],
        },
        Signature { operation: "new", params: &[], quals: &[] },
        Signature {
            operation: "send",
            params: &[
                Reads::required("to", ValueType::Station),
                Reads::required("subject", ValueType::Text),
            ],
            quals: &[],
        },
    ];

    impl Bound for InfoSet {
        const NAME: &'static str = "InfoSet";

        fn signatures() -> &'static [Signature] {
            INFO_SIGNATURES
        }

        fn bind(operation: &str, bound: &Invocation<'_>) -> Result<Self, Diagnostic> {
            Ok(match operation {
                "me" => Self::Me,
                "version" => Self::Version,
                "bye" => Self::Bye,
                "pick" => Self::Pick(bound.word("which")?),
                "count" => Self::Count,
                other => return Err(Diagnostic::unknown(other)),
            })
        }
    }

    #[async_trait]
    impl Commands for InfoSet {
        type Context = ();

        async fn run(
            self,
            _context: &mut Self::Context,
            state: &mut session::State,
        ) -> Result<Evaluated, Diagnostic> {
            Ok(match self {
                Self::Me => Evaluated::value(Value::Station(state.id)),
                Self::Version => Evaluated::value(Value::Word("v1.0".into())),
                Self::Bye => Evaluated::then(Control::Exit),
                Self::Pick(which) => {
                    Evaluated::value(Value::Command(octets::lossy(&which).to_ascii_uppercase()))
                }
                Self::Count => Evaluated::value(Value::Int(3)),
            })
        }
    }

    /// The mail commands the stack tests define.
    #[derive(Debug, Clone, PartialEq, Eq)]
    enum MailSet {
        List { range: Value, from: Option<Value> },
        New,
        Send { to: Value, subject: Value },
    }

    impl Bound for MailSet {
        const NAME: &'static str = "MailSet";

        fn signatures() -> &'static [Signature] {
            MAIL_SIGNATURES
        }

        fn bind(operation: &str, bound: &Invocation<'_>) -> Result<Self, Diagnostic> {
            Ok(match operation {
                "list" => Self::List {
                    range: bound.required("range")?.clone(),
                    from: bound.qual("from")?.cloned(),
                },
                "new" => Self::New,
                "send" => Self::Send {
                    to: bound.required("to")?.clone(),
                    subject: bound.required("subject")?.clone(),
                },
                other => return Err(Diagnostic::unknown(other)),
            })
        }
    }

    #[async_trait]
    impl Commands for MailSet {
        type Context = ();

        async fn run(
            self,
            _context: &mut Self::Context,
            _state: &mut session::State,
        ) -> Result<Evaluated, Diagnostic> {
            Ok(match self {
                Self::List { range, from } => {
                    let from = from.map_or("-".into(), |from| from.to_bstring());
                    let list = octets::between("list ", range.to_bstring(), " from ");
                    Evaluated::text(bstr::concat([list, from]))
                }
                Self::New => Evaluated::value(Value::MsgList(urf_mail::message::Selection::New)),
                Self::Send { to, subject } => {
                    let to = octets::between("to ", to.to_bstring(), ": ");
                    let said = bstr::concat([to, subject.to_bstring()]);
                    Evaluated::value(Value::Word(said.into()))
                }
            })
        }
    }

    #[test]
    fn a_failure_partway_prints_what_was_done_and_then_why_it_stopped() {
        let name = urf_mail::message::testing::name("WX/1");
        let shown = Part { text: "rain\n".into(), message: Some(name.clone()) };
        let failed = Diagnostic::Partway {
            done: Box::new(Value::Parts(vec![
                shown,
                BString::from("Message /WX/2 not found.\n").into(),
            ])),
            why: Box::new(Diagnostic::Malformed {
                verb: "BBS".to_owned(),
                what: "system error, please try again".into(),
            }),
        };
        assert_eq!(
            print(Err(failed)),
            [
                Response::Message(name, "rain\n".into()),
                Response::Output("Message /WX/2 not found.\n".into()),
                Response::Output("*** BBS: system error, please try again\n".into()),
            ]
        );
    }

    /// A stack of two parsers, one for each set.
    fn repl() -> CommandStack {
        let info = Definitions::parse(
            "binds \"InfoSet\"\n\
             command \"m*e\" category=\"Info\" help=\"Who I am\" returns=\"station\"\n\
             command \"v*ersion\" category=\"Info\" help=\"Version\" returns=\"word\"\n\
             command \"b*ye\" category=\"Session\" help=\"Leave\"\n\
             command \"p*ick\" category=\"Info\" help=\"Pick\" returns=\"command\" {\n\
                 args {\n\
                 param \"which\" type=\"word\"\n\
                 }\n\
             }\n\
             command \"c*ount\" category=\"Info\" help=\"Count\" returns=\"int\"\n\
             abbrev \"L\" \"version\"",
        )
        .unwrap();
        let mail = Definitions::parse(
            "binds \"MailSet\"\n\
             command \"l*ist\" category=\"Mail\" help=\"List\" returns=\"text\" {\n\
                 args {\n\
                 param \"range\" type=\"msglist\" default=\"[new]\"\n\
                 qual \"fr*om\" type=\"station\"\n\
                 }\n\
             }\n\
             command \"n*ew\" category=\"Mail\" help=\"New\" returns=\"msglist\"\n\
             abbrev \"SN\" \"send [me]\"\n\
             command \"s*end\" category=\"Mail\" help=\"Send\" returns=\"word\" {\n\
                 args {\n\
                 param \"to\" type=\"station\"\n\
                 param \"subject\" type=\"text\"\n\
                 }\n\
             }",
        )
        .unwrap();
        let info = DefinitionsParser::<InfoSet>::new(info.bound().unwrap(), ());
        let mail = DefinitionsParser::<MailSet>::new(mail.bound().unwrap(), ());
        CommandStack::new(vec![Box::new(info), Box::new(mail)])
    }

    #[tokio::test]
    async fn a_computed_first_piece_is_bound_once_it_is_worth_a_command() {
        let mut stack = repl();
        let mut state = test_state();
        assert_eq!(
            stack.dispatch("[pick version]", &mut state).await,
            vec![Response::Output("v1.0\n".into())]
        );
        assert_eq!(
            stack.dispatch("[pick list] /from=[me]", &mut state).await,
            vec![Response::Output("list [new] from N7LEM\n".into())]
        );
        assert_eq!(
            stack.dispatch("send [me] [pick version]", &mut state).await,
            vec![Response::Output("to N7LEM: [pick version]\n".into())],
            "text is never evaluated"
        );
        assert_eq!(
            stack.dispatch("[version] x", &mut state).await,
            vec![Response::Output("*** [version]: gives a word, not a command\n".into())]
        );
        assert_eq!(
            stack.dispatch("[[pick me]] x", &mut state).await,
            vec![Response::Output("*** [[pick]]: gives a station ID, not a command\n".into())]
        );
        assert_eq!(
            stack.dispatch("[pick zz]", &mut state).await,
            vec![Response::Output("*** Unknown command: ZZ\n".into())]
        );
    }

    #[tokio::test]
    async fn an_int_in_a_msglist_place_is_the_one_message_list() {
        let mut stack = repl();
        let mut state = test_state();
        assert_eq!(
            stack.dispatch("list [count]", &mut state).await,
            vec![Response::Output("list /N7LEM/3 from -\n".into())]
        );
        assert_eq!(
            stack.dispatch("list [[pick count]]", &mut state).await,
            vec![Response::Output("list /N7LEM/3 from -\n".into())],
            "a computed form in a msglist place is widened once it has a value"
        );
        assert_eq!(
            stack.dispatch("list [[pick me]]", &mut state).await,
            vec![Response::Output("*** LIST: range takes a message list, not \"N7LEM\"\n".into())]
        );
    }

    #[tokio::test]
    async fn a_listing_is_printed_as_lines_and_named_by_number_inside_a_call() {
        let sent = urf_mail::message::Header {
            dst: urf_mail::message::Destination::Email("a@b.example".parse().unwrap()),
            ..urf_mail::message::testing::header(
                3,
                urf_mail::message::Type::Personal,
                "N7LEM",
                "K1ABC",
                "Hi",
                jiff::Timestamp::UNIX_EPOCH,
            )
        };
        let sent = urf_mail::message::testing::entry("N7LEM/SENT/3", sent);
        let listed = Value::MsgList(urf_mail::message::Selection::Listed(vec![sent]));
        assert_eq!(listed.to_bstring(), "/N7LEM/SENT/3");
        let header = "   ID Typ Stat From       To         Subject\n";
        assert_eq!(
            print(Ok(Evaluated::value(listed))),
            vec![Response::Output(
                format!("{header}    3 P   N    N7LEM      a@b.exampl Hi\n").into()
            )]
        );
    }

    #[tokio::test]
    async fn an_abbreviation_is_found_on_the_stack_like_a_command() {
        let mut stack = repl();
        let mut state = test_state();
        assert_eq!(
            stack.dispatch("sn hello", &mut state).await,
            vec![Response::Output("to N7LEM: hello\n".into())]
        );
        assert_eq!(
            stack.dispatch("l", &mut state).await,
            vec![Response::Output("v1.0\n".into())],
            "an abbreviation above shadows a command beneath"
        );
        assert_eq!(
            stack.dispatch("li", &mut state).await,
            vec![Response::Output("list [new] from -\n".into())]
        );
    }

    #[tokio::test]
    async fn a_value_is_printed_and_a_statement_prints_nothing() {
        let mut stack = repl();
        let mut state = test_state();
        assert_eq!(
            stack.dispatch("version", &mut state).await,
            vec![Response::Output("v1.0\n".into())]
        );
        assert_eq!(stack.dispatch("bye", &mut state).await, vec![Response::Disconnect]);
        assert_eq!(
            stack.dispatch("zz", &mut state).await,
            vec![Response::Output("*** Unknown command: zz\n".into())]
        );
    }

    #[tokio::test]
    async fn a_nested_call_is_evaluated_innermost_first_across_the_stack() {
        let mut stack = repl();
        let mut state = test_state();
        assert_eq!(
            stack.dispatch("list [new] /from=[me]", &mut state).await,
            vec![Response::Output("list [new] from N7LEM\n".into())]
        );
        assert_eq!(
            stack.dispatch("list", &mut state).await,
            vec![Response::Output("list [new] from -\n".into())],
            "the default is a call too"
        );
        assert_eq!(
            stack.dispatch("list 42", &mut state).await,
            vec![Response::Output("list /N7LEM/42 from -\n".into())],
            "an int is the one-message list"
        );
        assert_eq!(
            stack.dispatch("send [me] hi [me] there", &mut state).await,
            vec![Response::Output("to N7LEM: hi [me] there\n".into())],
            "text is raw"
        );
    }

    #[tokio::test]
    async fn the_innermost_failure_is_what_is_shown() {
        let mut stack = repl();
        let mut state = test_state();
        assert_eq!(
            stack.dispatch("list [version]", &mut state).await,
            vec![Response::Output(
                "*** LIST: range takes a message list, not \"[version]\"\n".into()
            )]
        );
        assert_eq!(
            stack.dispatch("list /from=[me x]", &mut state).await,
            vec![Response::Output("*** Usage: M[E]\n".into())]
        );
        assert_eq!(
            stack.dispatch("list [zz]", &mut state).await,
            vec![Response::Output("*** Unknown command: zz\n".into())]
        );
    }

    #[test]
    fn help_entries_collected_from_all_parsers() {
        let entries = repl().help_entries();
        let listed: Vec<(&str, &str)> =
            entries.iter().map(|e| (e.category.as_ref(), e.command.as_ref())).collect();
        assert_eq!(
            listed,
            [
                ("Info", "M[E]"),
                ("Info", "V[ERSION]"),
                ("Session", "B[YE]"),
                ("Info", "P[ICK]"),
                ("Info", "C[OUNT]"),
                ("Abbreviations", "L"),
                ("Mail", "L[IST]"),
                ("Mail", "N[EW]"),
                ("Mail", "S[END]"),
                ("Abbreviations", "SN"),
            ]
        );
    }

    #[tokio::test]
    async fn empty_stack_dispatches_to_unknown() {
        let mut stack = CommandStack::new(vec![]);
        assert_eq!(stack.help_entries(), Vec::<HelpEntry>::new());
        assert_eq!(
            stack.dispatch("version", &mut test_state()).await,
            vec![Response::Output("*** Unknown command: version\n".into())]
        );
    }
}
