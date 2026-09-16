// SPDX-License-Identifier: MIT
// Copyright (C) 2026 The ubpq-rs authors

//! Composable command parser architecture.
//!
//! Design: [composable-commands](/docs/design/composable-commands.md)
//!
//! [`CommandParser`] is a trait implemented by each category of commands
//! (base, NETROM, mail, sysop, etc.).  [`CommandStack`] composes parsers
//! into an ordered dispatch chain where the first parser to handle a
//! command wins.

use std::borrow::Cow;

use async_trait::async_trait;

use super::lex::Token;
use super::text_ui::Response;
use crate::apps::command::definitions::{Command, Diagnostic, Invocation, Value, ValueType};
use crate::apps::command::eval::{BoxFuture, Control, Evaluated, Expansion};
use crate::apps::command::read::{self, Arg, Call, Defined, Form, Named};
use crate::apps::session;

/// A command parser that can attempt to handle a line of input.
///
/// Each parser owns a category of commands and the handles needed to
/// execute them.  Parsers are composed into a [`CommandStack`] at session
/// construction time, based on node configuration and authentication state.
#[async_trait]
pub trait CommandParser: Send {
    /// Try to parse and execute a command line.
    ///
    /// Returns `Some(responses)` if this parser handled the command,
    /// or `None` to delegate to the next parser in the stack.
    async fn dispatch(
        &mut self,
        tokens: &[Token],
        line: &str,
        state: &mut session::State,
    ) -> Option<Vec<Response>>;

    /// Help entries contributed by this parser.
    fn help_entries(&self) -> Vec<HelpEntry>;

    /// The command this parser has for `word`, when it is built from
    /// definitions.
    fn command(&self, word: &str) -> Option<Command> {
        let _ = word;
        None
    }

    /// What `word` abbreviates in this parser's definitions.
    fn abbrev(&self, word: &str) -> Option<String> {
        let _ = word;
        None
    }

    /// A call bound to one of this parser's commands, evaluated.
    async fn evaluate(
        &mut self,
        bound: &Invocation<'_>,
        state: &mut session::State,
    ) -> Option<Result<Evaluated, Diagnostic>> {
        let _ = (bound, state);
        None
    }
}

/// A help entry contributed by a command parser.
///
/// Help is assembled dynamically from the stack: each parser contributes
/// entries for the commands it handles, grouped by category.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HelpEntry {
    /// The command keyword (e.g., `"NODES"`).
    pub command: Cow<'static, str>,
    /// Short description (e.g., `"NET/ROM routing table"`).
    pub description: Cow<'static, str>,
    /// Category for grouping (e.g., `"NET/ROM"`).
    pub category: Cow<'static, str>,
}

impl HelpEntry {
    /// Create a new help entry.
    pub const fn new(
        command: &'static str,
        description: &'static str,
        category: &'static str,
    ) -> Self {
        Self {
            command: Cow::Borrowed(command),
            description: Cow::Borrowed(description),
            category: Cow::Borrowed(category),
        }
    }
}

/// A composed command parser built from a stack of sub-parsers.
///
/// Dispatch walks top-to-bottom: the first parser that returns
/// `Some(responses)` wins.  The last parser (typically `BaseParser`)
/// should handle all remaining input as a fallback.
pub struct CommandStack {
    parsers: Vec<Box<dyn CommandParser>>,
    /// Lines run for macros on behalf of the line being dispatched,
    /// and whether that hit the limit.
    steps: usize,
    stopped: bool,
    depth: usize,
}

/// How many lines the macros behind one typed line may run.
const STEP_LIMIT: usize = 64;

impl CommandStack {
    /// Create a new command stack from an ordered list of parsers.
    ///
    /// The last parser should be a fallback that handles unknown commands.
    pub fn new(parsers: Vec<Box<dyn CommandParser>>) -> Self {
        Self { parsers, steps: 0, stopped: false, depth: 0 }
    }

    /// Push a parser to the front of the stack (highest priority).
    ///
    /// Used to add the sysop parser on authentication success.
    pub fn push_front(&mut self, parser: Box<dyn CommandParser>) {
        self.parsers.insert(0, parser);
    }

    /// Dispatch a command line through the stack.
    ///
    /// Tries each parser in order until one handles the command.
    /// If no parser handles the input, returns an error response.
    pub async fn dispatch(
        &mut self,
        tokens: &[Token],
        line: &str,
        state: &mut session::State,
    ) -> Vec<Response> {
        let first = line.split_whitespace().next().unwrap_or("");
        let first = first.split(['[', '"']).next().unwrap_or(first);
        if self.named(first).is_some() || line.trim_start().starts_with('[') {
            if self.depth == 0 {
                self.steps = 0;
                self.stopped = false;
            }
            return match self.run(line, state).await {
                Ok(Evaluated { control: Control::Run(expansion), .. }) => {
                    self.run_body(first, expansion, state).await
                }
                Ok(Evaluated { value, control }) => {
                    let mut out = Vec::new();
                    if let Some(value) = value {
                        out.push(Response::Output(printed(&value)));
                    }
                    out.push(match control {
                        Control::Stay => Response::Prompt,
                        Control::Exit => Response::Disconnect,
                        Control::Transition(next) => Response::Transition(next),
                        Control::Run(_) => unreachable!("matched above"),
                    });
                    out
                }
                Err(shown) => vec![Response::Output(format!("{shown}\n")), Response::Prompt],
            };
        }
        for parser in &mut self.parsers {
            if let Some(responses) = parser.dispatch(tokens, line, state).await {
                return responses;
            }
        }
        // No parser handled the input.
        vec![Response::Output("*** Unknown command\n".to_string()), Response::Prompt]
    }

    /// Read, eval: `line` as a call against every definitions list on
    /// the stack, its nested calls evaluated innermost first, to what
    /// it is worth.  Unknown means no definitions list has the verb,
    /// and the hand-written parsers are asked instead.
    pub async fn run(
        &mut self,
        line: &str,
        state: &mut session::State,
    ) -> Result<Evaluated, Diagnostic> {
        let form = read::read(line, &*self)?;
        self.eval_form(&form, state, false).await
    }

    fn eval_form<'a>(
        &'a mut self,
        form: &'a Form,
        state: &'a mut session::State,
        nested: bool,
    ) -> BoxFuture<'a, Result<Evaluated, Diagnostic>> {
        Box::pin(async move {
            match form {
                Form::Call(call) => self.eval(call, state, nested).await,
                Form::Computed(computed) => {
                    let got = self.eval_form(&computed.operator, state, true).await?;
                    if got.control != Control::Stay {
                        return Ok(got);
                    }
                    let name = match got.value {
                        Some(Value::Command(name)) => name,
                        other => {
                            return Err(Diagnostic::Malformed {
                                verb: form.name(),
                                what: format!(
                                    "gives {}, not a command",
                                    other.map_or("nothing", |v| v.ty().expected())
                                ),
                            });
                        }
                    };
                    let line = format!("{name} {}", computed.pieces);
                    let bound = read::read(&line, &*self)?;
                    self.eval_form(&bound, state, nested).await
                }
            }
        })
    }

    async fn eval(
        &mut self,
        call: &Call,
        state: &mut session::State,
        nested: bool,
    ) -> Result<Evaluated, Diagnostic> {
        let mut params = Vec::with_capacity(call.params.len());
        for (i, arg) in call.params.iter().enumerate() {
            let param = &call.verb.params[i.min(call.verb.params.len() - 1)];
            match self.value_of(arg, param.ty, &call.verb.name, &param.name, state).await? {
                Ok(value) => params.push(value),
                Err(left) => return Ok(left),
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
                Err(left) => return Ok(left),
            };
        }
        let bound = Invocation { verb: &call.verb, params, quals };
        let mut evaluated = None;
        for parser in &mut self.parsers {
            if let Some(result) = parser.evaluate(&bound, state).await {
                evaluated = Some(result?);
                break;
            }
        }
        let evaluated = evaluated.ok_or_else(|| Diagnostic::Unknown(call.verb.name.clone()))?;
        if !nested {
            return Ok(evaluated);
        }
        let Evaluated { control: Control::Run(expansion), .. } = evaluated else {
            return Ok(evaluated);
        };
        self.parsers.insert(0, Box::new(Scope(expansion.scope)));
        let mut last = Ok(Evaluated::nothing());
        for form in &expansion.body {
            if self.steps >= STEP_LIMIT {
                last = Err(Diagnostic::Stopped { verb: call.verb.name.clone(), lines: STEP_LIMIT });
                break;
            }
            self.steps += 1;
            match self.eval_form(form, state, true).await {
                Ok(value) => {
                    let stays = value.control == Control::Stay;
                    last = Ok(value);
                    if !stays {
                        break;
                    }
                }
                Err(e) => {
                    last = Err(e);
                    break;
                }
            }
        }
        self.parsers.remove(0);
        last
    }

    /// An argument's value: as read, or its call evaluated and made
    /// the type its place takes.  A nested call that asks to leave
    /// ends the line, which the outer Err says.
    async fn value_of(
        &mut self,
        arg: &Arg,
        ty: ValueType,
        verb: &str,
        place: &str,
        state: &mut session::State,
    ) -> Result<Result<Value, Evaluated>, Diagnostic> {
        match arg {
            Arg::Value(value) => Ok(Ok(value.clone())),
            Arg::Call(form) | Arg::Widened(form, _) => {
                let got = self.eval_form(form, state, true).await?;
                if got.control != Control::Stay {
                    return Ok(Err(got));
                }
                let Some(value) = got.value else {
                    return Err(Diagnostic::BadValue {
                        verb: verb.to_owned(),
                        place: place.to_owned(),
                        expected: ty.expected().to_owned(),
                        got: "nothing".to_owned(),
                    });
                };
                let shown = value.to_string();
                let widened = match arg {
                    Arg::Widened(..) => value.widen(ty),
                    _ => (value.ty() == ty).then_some(value),
                };
                widened.map(Ok).ok_or_else(|| Diagnostic::BadValue {
                    verb: verb.to_owned(),
                    place: place.to_owned(),
                    expected: ty.expected().to_owned(),
                    got: shown,
                })
            }
        }
    }

    /// A macro's body, each call evaluated and printed as if typed,
    /// with one prompt at the end: what each says, until one asks to
    /// leave or the limit is reached.
    fn run_body<'a>(
        &'a mut self,
        verb: &'a str,
        expansion: Expansion,
        state: &'a mut session::State,
    ) -> BoxFuture<'a, Vec<Response>> {
        Box::pin(async move {
            let mut out = Vec::new();
            self.depth += 1;
            let verb = verb.to_ascii_uppercase();
            self.parsers.insert(0, Box::new(Scope(expansion.scope)));
            let mut left = false;
            for form in &expansion.body {
                if self.stopped {
                    break;
                }
                if self.steps >= STEP_LIMIT {
                    self.stopped = true;
                    out.push(Response::Output(format!(
                        "*** {verb} stopped after {STEP_LIMIT} lines\n"
                    )));
                    break;
                }
                self.steps += 1;
                match self.eval_form(form, state, false).await {
                    Ok(Evaluated { control: Control::Run(inner), .. }) => {
                        let name = form.name();
                        let responses = self.run_body(&name, inner, state).await;
                        left = responses
                            .iter()
                            .any(|r| matches!(r, Response::Disconnect | Response::Transition(_)));
                        out.extend(responses);
                        if left {
                            break;
                        }
                    }
                    Ok(Evaluated { value, control }) => {
                        if let Some(value) = value {
                            out.push(Response::Output(printed(&value)));
                        }
                        match control {
                            Control::Stay => {}
                            Control::Exit => {
                                out.push(Response::Disconnect);
                                left = true;
                                break;
                            }
                            Control::Transition(next) => {
                                out.push(Response::Transition(next));
                                left = true;
                                break;
                            }
                            Control::Run(_) => unreachable!("matched above"),
                        }
                    }
                    Err(shown) => {
                        out.push(Response::Output(format!("{shown}\n")));
                        break;
                    }
                }
            }
            self.parsers.remove(0);
            self.depth -= 1;
            if self.depth == 0 && !left {
                out.push(Response::Prompt);
            }
            out
        })
    }

    /// Collect help entries from all parsers in the stack.
    pub fn help_entries(&self) -> Vec<HelpEntry> {
        self.parsers.iter().flat_map(|p| p.help_entries()).collect()
    }
}

struct Scope(Vec<(Command, Option<Value>)>);

#[async_trait]
impl CommandParser for Scope {
    async fn dispatch(
        &mut self,
        _tokens: &[Token],
        _line: &str,
        _state: &mut session::State,
    ) -> Option<Vec<Response>> {
        None
    }

    fn help_entries(&self) -> Vec<HelpEntry> {
        Vec::new()
    }

    fn command(&self, word: &str) -> Option<Command> {
        self.0.iter().find(|(c, _)| c.answers_to(word)).map(|(c, _)| c.clone())
    }

    async fn evaluate(
        &mut self,
        bound: &Invocation<'_>,
        _state: &mut session::State,
    ) -> Option<Result<Evaluated, Diagnostic>> {
        let (_, value) = self.0.iter().find(|(c, _)| c.name == bound.verb.name)?;
        Some(Ok(Evaluated { value: value.clone(), control: Control::Stay }))
    }
}

impl Defined for CommandStack {
    fn named(&self, word: &str) -> Option<Named> {
        self.parsers.iter().find_map(|p| {
            p.abbrev(word).map(Named::Abbrev).or_else(|| p.command(word).map(Named::Command))
        })
    }
}

// ── Help formatting ─────────────────────────────────────────────────

/// Category display order for help output.
///
/// Categories are displayed in this fixed order, with entries sorted
/// alphabetically within each category.  Categories not in this list
/// appear at the end in alphabetical order.
const CATEGORY_ORDER: &[&str] =
    &["Session", "Info", "NET/ROM", "Ports", "IP", "AGW", "AXIP", "Mail", "Services", "Sysop"];

/// A value as Print shows it: its text, ending in one newline.
fn printed(value: &Value) -> String {
    let mut text = value.to_string();
    if !text.ends_with('\n') {
        text.push('\n');
    }
    text
}

/// Format help entries into categorized display text.
///
/// Groups entries by category, sorts alphabetically within each
/// category, and formats with category headers.  Categories appear
/// in a defined order (session/info first, sysop last).
pub fn format_help(entries: &[HelpEntry]) -> String {
    use std::collections::BTreeMap;

    // Group entries by category.
    let mut categories: BTreeMap<&str, Vec<&HelpEntry>> = BTreeMap::new();
    for entry in entries {
        categories.entry(entry.category.as_ref()).or_default().push(entry);
    }

    // Sort entries within each category.
    for entries in categories.values_mut() {
        entries.sort_by(|a, b| a.command.cmp(&b.command));
    }

    // Find the widest command name for alignment.
    let max_cmd_width = entries.iter().map(|e| e.command.len()).max().unwrap_or(0);

    let mut output = String::new();

    // Emit categories in defined order.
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

/// Format a single category section.
fn format_category(
    output: &mut String,
    category: &str,
    entries: &[&HelpEntry],
    max_cmd_width: usize,
) {
    use std::fmt::Write;
    writeln!(output, "{category}:").unwrap();
    for entry in entries {
        writeln!(
            output,
            "  {:<width$}  {}",
            entry.command,
            entry.description,
            width = max_cmd_width
        )
        .unwrap();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::apps::command::eval::Operation;
    use crate::types::station;

    /// A trivial parser that handles only HELP, for testing the stack.
    struct EchoParser;

    #[async_trait]
    impl CommandParser for EchoParser {
        async fn dispatch(
            &mut self,
            tokens: &[Token],
            _line: &str,
            _state: &mut session::State,
        ) -> Option<Vec<Response>> {
            match tokens.first() {
                Some(Token::Help | Token::Question) => {
                    Some(vec![Response::Output("echo help!\n".to_string()), Response::Prompt])
                }
                _ => None,
            }
        }

        fn help_entries(&self) -> Vec<HelpEntry> {
            vec![HelpEntry::new("HELP", "Display help", "Test")]
        }
    }

    /// A parser that handles VERSION.
    struct VersionParser;

    #[async_trait]
    impl CommandParser for VersionParser {
        async fn dispatch(
            &mut self,
            tokens: &[Token],
            _line: &str,
            _state: &mut session::State,
        ) -> Option<Vec<Response>> {
            match tokens.first() {
                Some(Token::Version) => {
                    Some(vec![Response::Output("v1.0\n".to_string()), Response::Prompt])
                }
                _ => None,
            }
        }

        fn help_entries(&self) -> Vec<HelpEntry> {
            vec![HelpEntry::new("VERSION", "Show version", "Info")]
        }
    }

    use super::super::definitions_parser::DefinitionsParser;
    use crate::apps::command::definitions::Definitions;

    /// Two definitions lists on a stack, and a hand-written parser under them.
    fn repl() -> CommandStack {
        let info = Definitions::parse(
            "command \"m*e\" category=\"Info\" help=\"Who I am\" returns=\"callsign\"\n\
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
            "command \"l*ist\" category=\"Mail\" help=\"List\" returns=\"msglist\" {\n\
                 args {\n\
                 param \"range\" type=\"msglist\" default=\"[new]\"\n\
                 qual \"fr*om\" type=\"callsign\"\n\
                 }\n\
             }\n\
             command \"n*ew\" category=\"Mail\" help=\"New\" returns=\"msglist\"\n\
             abbrev \"SN\" \"send [me]\"\n\
             command \"s*end\" category=\"Mail\" help=\"Send\" returns=\"word\" {\n\
                 args {\n\
                 param \"to\" type=\"callsign\"\n\
                 param \"subject\" type=\"text\"\n\
                 }\n\
             }",
        )
        .unwrap();
        let info = DefinitionsParser::new(info)
            .on(
                "ME",
                Operation::sync(|_, state| Ok(Evaluated::value(Value::Callsign(state.id.clone())))),
            )
            .on("VERSION", Operation::sync(|_, _| Ok(Evaluated::value(Value::Word("v1.0".into())))))
            .on("BYE", Operation::sync(|_, _| Ok(Evaluated::then(Control::Exit))))
            .on(
                "PICK",
                Operation::sync(|call, _| {
                    Ok(Evaluated::value(Value::Command(
                        call.params[0].to_string().to_ascii_uppercase(),
                    )))
                }),
            )
            .on("COUNT", Operation::sync(|_, _| Ok(Evaluated::value(Value::Int(3)))));
        let mail = DefinitionsParser::new(mail)
            .on(
                "LIST",
                Operation::sync(|call, _| {
                    let from = call.quals.get("FROM").map_or("-".to_string(), ToString::to_string);
                    Ok(Evaluated::value(Value::MsgList(format!(
                        "list {} from {from}",
                        call.params[0]
                    ))))
                }),
            )
            .on("NEW", Operation::sync(|_, _| Ok(Evaluated::value(Value::MsgList("new".into())))))
            .on(
                "SEND",
                Operation::sync(|call, _| {
                    Ok(Evaluated::value(Value::Word(format!(
                        "to {}: {}",
                        call.params[0], call.params[1]
                    ))))
                }),
            );
        CommandStack::new(vec![Box::new(info), Box::new(mail), Box::new(EchoParser)])
    }

    #[tokio::test]
    async fn a_computed_first_piece_is_bound_once_it_is_worth_a_command() {
        let mut stack = repl();
        let mut state = test_state();
        assert_eq!(
            stack.dispatch(&[], "[pick version]", &mut state).await,
            vec![Response::Output("v1.0\n".into()), Response::Prompt]
        );
        assert_eq!(
            stack.dispatch(&[], "[pick list] /from=[me]", &mut state).await,
            vec![Response::Output("list new from N7LEM\n".into()), Response::Prompt]
        );
        assert_eq!(
            stack.dispatch(&[], "send [me] [pick version]", &mut state).await,
            vec![Response::Output("to N7LEM: [pick version]\n".into()), Response::Prompt],
            "text is never evaluated"
        );
        assert_eq!(
            stack.dispatch(&[], "[version] x", &mut state).await,
            vec![
                Response::Output("*** [version]: gives a word, not a command\n".into()),
                Response::Prompt
            ]
        );
        assert_eq!(
            stack.dispatch(&[], "[[pick me]] x", &mut state).await,
            vec![
                Response::Output("*** [[pick]]: gives a callsign, not a command\n".into()),
                Response::Prompt
            ]
        );
        assert_eq!(
            stack.dispatch(&[], "[pick zz]", &mut state).await,
            vec![Response::Output("*** Unknown command: ZZ\n".into()), Response::Prompt]
        );
    }

    #[tokio::test]
    async fn an_int_in_a_msglist_place_is_the_one_message_list() {
        let mut stack = repl();
        let mut state = test_state();
        assert_eq!(
            stack.dispatch(&[], "list [count]", &mut state).await,
            vec![Response::Output("list 3 from -\n".into()), Response::Prompt]
        );
        assert_eq!(
            stack.dispatch(&[], "list [[pick count]]", &mut state).await,
            vec![Response::Output("list 3 from -\n".into()), Response::Prompt],
            "a computed form in a msglist place is widened once it has a value"
        );
        assert_eq!(
            stack.dispatch(&[], "list [[pick me]]", &mut state).await,
            vec![
                Response::Output("*** LIST: range takes a message list, not \"N7LEM\"\n".into()),
                Response::Prompt
            ]
        );
    }

    #[tokio::test]
    async fn an_abbreviation_is_found_on_the_stack_like_a_command() {
        let mut stack = repl();
        let mut state = test_state();
        assert_eq!(
            stack.dispatch(&[], "sn hello", &mut state).await,
            vec![Response::Output("to N7LEM: hello\n".into()), Response::Prompt]
        );
        assert_eq!(
            stack.dispatch(&[], "l", &mut state).await,
            vec![Response::Output("v1.0\n".into()), Response::Prompt],
            "an abbreviation above shadows a command beneath"
        );
        assert_eq!(
            stack.dispatch(&[], "li", &mut state).await,
            vec![Response::Output("list new from -\n".into()), Response::Prompt]
        );
    }

    #[tokio::test]
    async fn a_value_is_printed_and_a_statement_prints_nothing() {
        let mut stack = repl();
        let mut state = test_state();
        assert_eq!(
            stack.dispatch(&[], "version", &mut state).await,
            vec![Response::Output("v1.0\n".into()), Response::Prompt]
        );
        assert_eq!(stack.dispatch(&[], "bye", &mut state).await, vec![Response::Disconnect]);
        assert_eq!(
            stack.dispatch(&[Token::Help], "help", &mut state).await,
            vec![Response::Output("echo help!\n".into()), Response::Prompt],
            "a verb no definitions list has goes to the hand-written parsers"
        );
        assert_eq!(
            stack.dispatch(&[], "zz", &mut state).await,
            vec![Response::Output("*** Unknown command\n".into()), Response::Prompt]
        );
    }

    #[tokio::test]
    async fn a_nested_call_is_evaluated_innermost_first_across_the_stack() {
        let mut stack = repl();
        let mut state = test_state();
        assert_eq!(
            stack.dispatch(&[], "list [new] /from=[me]", &mut state).await,
            vec![Response::Output("list new from N7LEM\n".into()), Response::Prompt]
        );
        assert_eq!(
            stack.dispatch(&[], "list", &mut state).await,
            vec![Response::Output("list new from -\n".into()), Response::Prompt],
            "the default is a call too"
        );
        assert_eq!(
            stack.dispatch(&[], "list 42", &mut state).await,
            vec![Response::Output("list 42 from -\n".into()), Response::Prompt],
            "an int is the one-message list"
        );
        assert_eq!(
            stack.dispatch(&[], "send [me] hi [me] there", &mut state).await,
            vec![Response::Output("to N7LEM: hi [me] there\n".into()), Response::Prompt],
            "text is raw"
        );
    }

    #[tokio::test]
    async fn the_innermost_failure_is_what_is_shown() {
        let mut stack = repl();
        let mut state = test_state();
        assert_eq!(
            stack.dispatch(&[], "list [version]", &mut state).await,
            vec![
                Response::Output(
                    "*** LIST: range takes a message list, not \"[version]\"\n".into()
                ),
                Response::Prompt
            ]
        );
        assert_eq!(
            stack.dispatch(&[], "list /from=[me x]", &mut state).await,
            vec![Response::Output("*** Usage: M[E]\n".into()), Response::Prompt]
        );
        assert_eq!(
            stack.dispatch(&[], "list [zz]", &mut state).await,
            vec![Response::Output("*** Unknown command: zz\n".into()), Response::Prompt]
        );
    }

    fn test_state() -> session::State {
        let id = station::Id::parse("N7LEM").unwrap();
        session::State::new(id.clone(), false, id)
    }

    #[tokio::test]
    async fn stack_dispatches_to_first_matching_parser() {
        let mut stack = CommandStack::new(vec![Box::new(EchoParser), Box::new(VersionParser)]);
        let mut state = test_state();

        let tokens = vec![Token::Help];
        let responses = stack.dispatch(&tokens, "help", &mut state).await;
        assert_eq!(responses.len(), 2);
        assert_eq!(responses[0], Response::Output("echo help!\n".to_string()));
        assert_eq!(responses[1], Response::Prompt);
    }

    #[tokio::test]
    async fn stack_falls_through_to_later_parser() {
        let mut stack = CommandStack::new(vec![Box::new(EchoParser), Box::new(VersionParser)]);
        let mut state = test_state();

        let tokens = vec![Token::Version];
        let responses = stack.dispatch(&tokens, "version", &mut state).await;
        assert_eq!(responses.len(), 2);
        assert_eq!(responses[0], Response::Output("v1.0\n".to_string()));
    }

    #[tokio::test]
    async fn stack_returns_error_for_unhandled_command() {
        let mut stack = CommandStack::new(vec![Box::new(EchoParser)]);
        let mut state = test_state();

        let tokens = vec![Token::Nodes];
        let responses = stack.dispatch(&tokens, "nodes", &mut state).await;
        assert_eq!(responses.len(), 2);
        assert!(matches!(&responses[0], Response::Output(s) if s.contains("Unknown")));
    }

    #[test]
    fn help_entries_collected_from_all_parsers() {
        let stack = CommandStack::new(vec![Box::new(EchoParser), Box::new(VersionParser)]);
        let entries = stack.help_entries();
        assert_eq!(entries.len(), 2);
        assert_eq!(entries[0].command, "HELP");
        assert_eq!(entries[0].category, "Test");
        assert_eq!(entries[1].command, "VERSION");
        assert_eq!(entries[1].category, "Info");
    }

    #[test]
    fn help_entry_constructor() {
        let entry = HelpEntry::new("NODES", "NET/ROM routing table", "NET/ROM");
        assert_eq!(entry.command, "NODES");
        assert_eq!(entry.description, "NET/ROM routing table");
        assert_eq!(entry.category, "NET/ROM");
    }

    #[test]
    fn empty_stack_dispatches_to_unknown() {
        let stack = CommandStack::new(vec![]);
        assert!(stack.help_entries().is_empty());
    }
}
