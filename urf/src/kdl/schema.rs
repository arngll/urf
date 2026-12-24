// SPDX-License-Identifier: ISC

use kdl::{KdlDocument, KdlNode};

// ── Key types ────────────────────────────────────────────────────

/// What a key takes.
///
/// This is the key's structure (a value, a block, a list).  The type of
/// the value itself is not checked here.
#[derive(Debug, Clone, Copy)]
pub enum Type {
    /// A value: `key "text"`, `key 10`, `key #true`.
    Value,
    /// A value that may repeat: `ax25 "N7LEM-1"` `ax25 "N7LEM-2"`.
    Values,
    /// Values, or children that form a section of their own.  This is for
    /// a setting with a serde spelling: `interval "24h"` can also be
    /// written as `interval { secs 86400 }`.
    ValueOrBlock(&'static Section),
    /// A block, which may appear once: `station { … }`.
    Block(&'static Section),
    /// A block that may repeat: `spawn "A" { … }` `spawn "B" { … }`.
    Blocks(&'static Section),
    Entries(&'static Section),
    /// Dash items with values: `bad_words { - "drat" }`.
    ValueItems,
    /// Dash items with blocks: `lifetime_from { - { call "N7LEM"; days 30 } }`.
    BlockItems(&'static Section),
    Addresses(&'static [Kind]),
    Table(Args),
}

#[derive(Debug, Clone, Copy)]
pub struct Kind {
    pub name: &'static str,
    pub values: usize,
    pub properties: &'static [&'static str],
    pub block: Option<&'static Section>,
    pub refused: Option<&'static str>,
}

pub const fn kind(name: &'static str, values: usize) -> Kind {
    Kind { name, values, properties: &[], block: None, refused: None }
}

pub const fn refused(name: &'static str, why: &'static str) -> Kind {
    Kind { refused: Some(why), ..kind(name, 0) }
}

pub static SERVICE_ADDRESS: [Kind; 2] = [kind("unix", 1), kind("url", 1)];

pub static SOCKET_ADDRESS: [Kind; 1] = [kind("unix", 1)];

#[derive(Debug, Clone, Copy)]
pub enum Positional {
    Exactly(usize),
    AtLeast(usize),
}

#[derive(Debug, Clone, Copy)]
pub struct Args {
    pub positional: Positional,
    pub properties: &'static [&'static str],
}

#[derive(Debug, Clone, Copy)]
pub struct Key {
    pub name: &'static str,
    pub ty: Type,
    pub args: Args,
}

pub const fn key(name: &'static str, ty: Type) -> Key {
    let positional = match ty {
        Type::Value | Type::Values | Type::ValueOrBlock(_) | Type::Entries(_) => {
            Positional::Exactly(1)
        }
        Type::Block(_)
        | Type::Blocks(_)
        | Type::ValueItems
        | Type::BlockItems(_)
        | Type::Table(_) => Positional::Exactly(0),
        Type::Addresses(_) => Positional::AtLeast(1),
    };
    Key { name, ty, args: Args { positional, properties: &[] } }
}

pub const fn with(name: &'static str, ty: Type, args: Args) -> Key {
    Key { name, ty, args }
}

pub const fn values(n: usize) -> Args {
    Args { positional: Positional::Exactly(n), properties: &[] }
}

pub const fn some_values() -> Args {
    Args { positional: Positional::AtLeast(1), properties: &[] }
}

/// One section of the configuration file.
#[derive(Debug)]
pub struct Section {
    /// The keys it accepts.
    pub keys: &'static [Key],
}

impl Section {
    /// The declared key named `key`, if this section accepts it.  The
    /// declaration is returned because it outlives the document being
    /// validated.
    pub(crate) fn key_named(&self, key: &str) -> Option<&'static Key> {
        self.keys.iter().find(|k| k.name == key)
    }
}

#[cfg(all(feature = "full", test))]
pub(crate) fn block(ty: Type) -> Option<&'static Section> {
    match ty {
        Type::ValueOrBlock(s)
        | Type::Block(s)
        | Type::Blocks(s)
        | Type::Entries(s)
        | Type::BlockItems(s) => Some(s),
        Type::Addresses(kinds) => kinds.iter().find_map(|k| k.block),
        Type::Value | Type::Values | Type::ValueItems | Type::Table(_) => None,
    }
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("configuration does not match the schema:\n  {}", .0.join("\n  "))]
pub struct Mismatches(pub Vec<String>);

#[derive(Debug, Clone, Copy)]
pub struct Elsewhere {
    pub is: fn(&str) -> bool,
    pub note: &'static str,
}

pub fn audit(source: &str, root: &KdlDocument, schema: &'static Section) -> Result<(), Mismatches> {
    Audit::new(source, None).run(root, schema)
}

pub fn audit_noting(
    source: &str,
    root: &KdlDocument,
    schema: &'static Section,
    elsewhere: Elsewhere,
) -> Result<(), Mismatches> {
    Audit::new(source, Some(elsewhere)).run(root, schema)
}

/// The 1-based line a node starts on.
pub(crate) fn line_of(source: &str, node: &KdlNode) -> usize {
    let offset = node.span().offset().min(source.len());
    source[..offset].matches('\n').count() + 1
}

struct Audit<'s> {
    source: &'s str,
    elsewhere: Option<Elsewhere>,
    path: Vec<&'static str>,
    errors: Vec<String>,
}

impl<'s> Audit<'s> {
    fn new(source: &'s str, elsewhere: Option<Elsewhere>) -> Self {
        Self { source, elsewhere, path: Vec::new(), errors: Vec::new() }
    }

    fn run(mut self, root: &KdlDocument, schema: &'static Section) -> Result<(), Mismatches> {
        self.walk(root, schema);
        if self.errors.is_empty() { Ok(()) } else { Err(Mismatches(self.errors)) }
    }

    fn place(&self) -> String {
        if self.path.is_empty() {
            "at the top level".to_string()
        } else {
            format!("in {}", self.path.join(" > "))
        }
    }

    fn walk(&mut self, doc: &KdlDocument, section: &'static Section) {
        let mut seen: Vec<&str> = Vec::new();
        for node in doc.nodes() {
            self.node(node, section, &mut seen);
        }
    }

    fn node<'d>(&mut self, node: &'d KdlNode, section: &'static Section, seen: &mut Vec<&'d str>) {
        let name = node.name().value();
        let line = line_of(self.source, node);
        let place = self.place();
        let Some(key) = section.key_named(name) else {
            let unknown = self.unknown_key(line, name, &place, section);
            self.errors.push(unknown);
            return;
        };
        if !matches!(key.ty, Type::Addresses(_)) {
            let block_instead =
                matches!(key.ty, Type::ValueOrBlock(_)) && node.children().is_some();
            let what = What::Key(name);
            audit_entries(line, node, what, &place, &key.args, block_instead, &mut self.errors);
        }
        if !matches!(key.ty, Type::Values | Type::Blocks(_) | Type::Entries(_) | Type::Addresses(_))
        {
            if seen.contains(&name) {
                let what = if matches!(key.ty, Type::Block(_)) { "configured" } else { "set" };
                self.errors.push(format!("line {line}: \"{name}\" is already {what} {place}"));
                return;
            }
            seen.push(name);
        }
        self.contents(node, key, line, &place);
    }

    fn contents(&mut self, node: &KdlNode, key: &'static Key, line: usize, place: &str) {
        let name = key.name;
        match key.ty {
            Type::Addresses(kinds) => self.address(node, line, name, place, kinds),
            Type::Value | Type::Values => self.value(node, line, name, place),
            Type::ValueOrBlock(sub) | Type::Entries(sub) => {
                if let Some(children) = node.children() {
                    self.descend(children, sub, name);
                }
            }
            Type::Block(sub) | Type::Blocks(sub) => match node.children() {
                Some(children) => self.descend(children, sub, name),
                None => self.errors.push(format!("line {line}: \"{name}\" {place} takes a block")),
            },
            Type::ValueItems => self.value_items(node, &format!("{place} > {name}")),
            Type::BlockItems(sub) => {
                self.block_items(node, sub, name, &format!("{place} > {name}"))
            }
            Type::Table(args) => self.table(node, &args, name),
        }
    }

    fn value(&mut self, node: &KdlNode, line: usize, name: &str, place: &str) {
        if node.children().is_some() {
            self.errors.push(format!("line {line}: \"{name}\" {place} takes a value, not a block"));
        }
    }

    fn descend(&mut self, children: &KdlDocument, sub: &'static Section, name: &'static str) {
        self.path.push(name);
        self.walk(children, sub);
        self.path.pop();
    }

    fn value_items(&mut self, node: &KdlNode, place: &str) {
        let Some(children) = node.children() else { return };
        for item in children.nodes() {
            let item_line = line_of(self.source, item);
            if item.name().value() != "-" {
                self.errors.push(format!(
                    "line {item_line}: \"{}\" {place}: this list takes `- \"value\"` items",
                    item.name().value()
                ));
            } else if item.children().is_some() {
                self.errors
                    .push(format!("line {item_line}: item {place} takes a value, not a block"));
            } else {
                audit_entries(
                    item_line,
                    item,
                    What::Item,
                    place,
                    &values(1),
                    false,
                    &mut self.errors,
                );
            }
        }
    }

    fn block_items(
        &mut self,
        node: &KdlNode,
        sub: &'static Section,
        name: &'static str,
        place: &str,
    ) {
        let Some(children) = node.children() else { return };
        self.path.push(name);
        for item in children.nodes() {
            let item_line = line_of(self.source, item);
            if item.name().value() != "-" {
                self.errors.push(format!(
                    "line {item_line}: \"{}\" {place}: this list takes `- {{ … }}` items",
                    item.name().value()
                ));
            } else if let Some(item_children) = item.children() {
                audit_entries(
                    item_line,
                    item,
                    What::Item,
                    place,
                    &values(0),
                    false,
                    &mut self.errors,
                );
                self.walk(item_children, sub);
            }
        }
        self.path.pop();
    }

    fn table(&mut self, node: &KdlNode, args: &Args, name: &'static str) {
        let Some(children) = node.children() else { return };
        self.path.push(name);
        let place = self.place();
        for entry in children.nodes() {
            let line = line_of(self.source, entry);
            let written = entry.name().value();
            audit_entries(line, entry, What::Key(written), &place, args, false, &mut self.errors);
            self.value(entry, line, written, &place);
        }
        self.path.pop();
    }

    fn address(
        &mut self,
        node: &KdlNode,
        line: usize,
        name: &'static str,
        place: &str,
        kinds: &'static [Kind],
    ) {
        let names: Vec<&str> =
            kinds.iter().filter(|k| k.refused.is_none()).map(|k| k.name).collect();
        let listed = match names.as_slice() {
            [one] => one.to_string(),
            [head @ .., last] => format!("{} or {last}", head.join(", ")),
            [] => String::new(),
        };
        let Some(first) = node.entries().iter().find(|e| e.name().is_none()) else {
            self.errors.push(format!("line {line}: \"{name}\" {place} takes a kind: {listed}"));
            return;
        };
        let Some(kind_name) = first.value().as_string() else {
            self.errors.push(format!("line {line}: \"{name}\" {place} takes a kind: {listed}"));
            return;
        };
        let Some(kind) = kinds.iter().find(|k| k.name == kind_name) else {
            let whose = match name {
                "address" => self.path.last().copied().unwrap_or("the"),
                named => named,
            };
            let hint = match nearest(kind_name, &names) {
                Some(near) => format!(" (did you mean \"{near}\"?)"),
                None => format!("; a {whose} address is {listed}"),
            };
            self.errors
                .push(format!("line {line}: unknown address kind \"{kind_name}\" {place}{hint}"));
            return;
        };
        self.address_of(node, line, name, place, kind);
    }

    fn address_of(
        &mut self,
        node: &KdlNode,
        line: usize,
        name: &'static str,
        place: &str,
        kind: &'static Kind,
    ) {
        let what = format!("\"{name} {}\"", kind.name);
        if let Some(why) = kind.refused {
            self.errors.push(format!("line {line}: {what} {place}: {why}"));
            return;
        }
        let positional = node.entries().iter().filter(|e| e.name().is_none()).count() - 1;
        if positional != kind.values {
            let takes = match kind.values {
                1 => "1 value".to_string(),
                n => format!("{n} values"),
            };
            self.errors
                .push(format!("line {line}: {what} {place} takes {takes}, got {positional}"));
        }
        audit_properties(line, node, &what, place, kind.properties, &mut self.errors);
        match (node.children(), kind.block) {
            (Some(children), Some(block)) => self.descend(children, block, name),
            (Some(_), None) => {
                self.errors.push(format!("line {line}: {what} {place} takes a value, not a block"));
            }
            (None, _) => {}
        }
    }

    /// The message for a key no section accepts.
    fn unknown_key(
        &self,
        line: usize,
        name: &str,
        place: &str,
        section: &'static Section,
    ) -> String {
        // A service written where services are not read is misplaced
        // rather than misspelled.
        if let Some(elsewhere) = self.elsewhere.filter(|elsewhere| (elsewhere.is)(name)) {
            return format!("line {line}: unknown key \"{name}\" {place} ({})", elsewhere.note);
        }
        let hint = match nearest_key(name, section) {
            Some(near) => format!(" (did you mean \"{near}\"?)"),
            None => String::new(),
        };
        format!("line {line}: unknown key \"{name}\" {place}{hint}")
    }
}

/// The subject of an audit message: a key by its name, or a dash item.
#[derive(Clone, Copy)]
enum What<'a> {
    Key(&'a str),
    Item,
}

impl std::fmt::Display for What<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            What::Key(name) => write!(f, "\"{name}\""),
            What::Item => f.write_str("item"),
        }
    }
}

fn audit_entries(
    line: usize,
    node: &KdlNode,
    what: What<'_>,
    place: &str,
    args: &Args,
    block_instead: bool,
    errors: &mut Vec<String>,
) {
    let positional = node.entries().iter().filter(|e| e.name().is_none()).count();
    let block_instead = block_instead && positional == 0;
    let fits = match args.positional {
        Positional::Exactly(n) => positional == n || block_instead,
        Positional::AtLeast(n) => positional >= n,
    };
    if !fits {
        let takes = match args.positional {
            Positional::Exactly(0) => "no values".to_string(),
            Positional::Exactly(1) => "1 value".to_string(),
            Positional::Exactly(n) => format!("{n} values"),
            Positional::AtLeast(1) => "at least 1 value".to_string(),
            Positional::AtLeast(n) => format!("at least {n} values"),
        };
        errors.push(format!("line {line}: {what} {place} takes {takes}, got {positional}"));
    }
    audit_properties(line, node, &what, place, args.properties, errors);
}

/// Report each named entry that `properties` does not list, suggesting
/// the nearest one that it does.
fn audit_properties(
    line: usize,
    node: &KdlNode,
    what: &dyn std::fmt::Display,
    place: &str,
    properties: &'static [&'static str],
    errors: &mut Vec<String>,
) {
    for entry in node.entries() {
        let Some(property) = entry.name() else { continue };
        let property = property.value();
        if properties.contains(&property) {
            continue;
        }
        if properties.is_empty() {
            errors.push(format!(
                "line {line}: {what} {place} takes no properties, got \"{property}\""
            ));
        } else {
            let hint = nearest(property, properties)
                .map(|near| format!(" (did you mean \"{near}\"?)"))
                .unwrap_or_default();
            errors.push(format!(
                "line {line}: unknown property \"{property}\" on {what} {place}{hint}"
            ));
        }
    }
}

/// The key most likely intended: one that the typed name is a prefix of
/// (or the reverse), or else the nearest spelling.
fn nearest_key(name: &str, section: &'static Section) -> Option<&'static str> {
    let candidates: Vec<&'static str> = section.keys.iter().map(|k| k.name).collect();
    nearest(name, &candidates)
}

fn nearest(name: &str, candidates: &[&'static str]) -> Option<&'static str> {
    let lower = name.to_ascii_lowercase();
    // A truncation or an extension of a real key: `telem` for
    // `telemetry`, `sqlite_data_dirs` for `sqlite_data_dir`.
    let completion = candidates
        .iter()
        .filter(|key| {
            let key = key.to_ascii_lowercase();
            !lower.is_empty()
                && lower.len() >= 3
                && (key.starts_with(&lower) || lower.starts_with(&key))
        })
        .min_by_key(|key| key.len().abs_diff(name.len()));
    if let Some(key) = completion {
        return Some(key);
    }
    candidates
        .iter()
        .map(|key| (strsim::osa_distance(&lower, &key.to_ascii_lowercase()), *key))
        .filter(|(d, _)| *d <= 2 && *d < name.len())
        .min()
        .map(|(_, key)| key)
}

#[cfg(test)]
mod tests;
