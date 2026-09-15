// SPDX-License-Identifier: MIT
// Copyright (C) 2026 The ubpq-rs authors

pub const REFERENCE: &str = include_str!("../../docs/config.md");

/// The fenced `kdl` examples in the reference, those whose fence is
/// tagged `tag` (`kdl usrv`), or every one of them for an empty tag.
pub fn examples(tag: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut open: Option<String> = None;
    for line in REFERENCE.lines() {
        match &mut open {
            Some(block) if line == "```" => {
                out.push(std::mem::take(block));
                open = None;
            }
            Some(block) => {
                block.push_str(line);
                block.push('\n');
            }
            None => {
                let mut info = line.strip_prefix("```").unwrap_or("").split_whitespace();
                if info.next() == Some("kdl") && (tag.is_empty() || info.next() == Some(tag)) {
                    open = Some(String::new());
                }
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;

    use super::*;
    use crate::config::{parse_kdl_station_config, schema};

    fn documented() -> BTreeSet<String> {
        let roots: BTreeSet<&str> = schema::STATION.keys.iter().map(|k| k.name).collect();
        let mut out = BTreeSet::new();
        let mut fenced = false;
        for line in REFERENCE.lines() {
            if line.starts_with("```") {
                fenced = !fenced;
                continue;
            }
            if fenced {
                continue;
            }
            for span in line.split('`').skip(1).step_by(2) {
                let path = span.split('.').all(|part| {
                    part.starts_with(|c: char| c.is_ascii_lowercase())
                        && part
                            .chars()
                            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_')
                });
                if path && roots.contains(span.split('.').next().unwrap_or("")) {
                    out.insert(span.to_string());
                }
            }
        }
        out
    }

    #[test]
    #[ignore]
    fn every_example_in_the_reference_is_accepted() {
        let examples = examples("");
        assert_eq!(examples.len(), 4);
        for example in examples {
            if let Err(e) = parse_kdl_station_config(&example) {
                panic!("{e}\n{example}");
            }
        }
    }

    #[test]
    #[ignore]
    fn every_key_the_schema_accepts_is_documented() {
        let documented = documented();
        let missing: Vec<String> =
            schema::inventory().into_iter().filter(|p| !documented.contains(p)).collect();
        assert_eq!(missing, Vec::<String>::new());
    }

    #[test]
    #[ignore]
    fn every_key_the_reference_names_is_accepted() {
        let inventory: BTreeSet<String> = schema::inventory().into_iter().collect();
        let unknown: Vec<String> = documented()
            .into_iter()
            .filter(|p| p.contains('.') && !inventory.contains(p))
            .collect();
        assert_eq!(unknown, Vec::<String>::new());
    }
}
