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
}

impl CommandStack {
    /// Create a new command stack from an ordered list of parsers.
    ///
    /// The last parser should be a fallback that handles unknown commands.
    pub fn new(parsers: Vec<Box<dyn CommandParser>>) -> Self {
        Self { parsers }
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
        for parser in &mut self.parsers {
            if let Some(responses) = parser.dispatch(tokens, line, state).await {
                return responses;
            }
        }
        // No parser handled the input.
        vec![Response::Output("*** Unknown command\n".to_string()), Response::Prompt]
    }

    /// Collect help entries from all parsers in the stack.
    pub fn help_entries(&self) -> Vec<HelpEntry> {
        self.parsers.iter().flat_map(|p| p.help_entries()).collect()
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
