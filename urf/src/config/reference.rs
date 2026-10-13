// SPDX-License-Identifier: ISC

pub(crate) const REFERENCE: &str = include_str!("../../../docs/sessiond/config.md");

/// The fenced `kdl` examples in the reference, those whose fence is
/// tagged `tag` (`kdl sessiond`), or every one of them for an empty tag.
pub fn examples(tag: &str) -> Vec<String> {
    fenced(REFERENCE, tag)
}

pub(crate) fn fenced(markdown: &str, tag: &str) -> Vec<String> {
    tagged(markdown)
        .into_iter()
        .filter(|(fence, _)| tag.is_empty() || fence == tag)
        .map(|(_, block)| block)
        .collect()
}

pub(crate) fn tagged(markdown: &str) -> Vec<(String, String)> {
    let mut out = Vec::new();
    let mut open: Option<(String, String)> = None;
    for line in markdown.lines() {
        match &mut open {
            Some(_) if line == "```" => {
                out.extend(open.take());
            }
            Some((_, block)) => {
                block.push_str(line);
                block.push('\n');
            }
            None => {
                let mut info = line.strip_prefix("```").unwrap_or("").split_whitespace();
                if info.next() == Some("kdl") {
                    open = Some((info.next().unwrap_or("").to_owned(), String::new()));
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
    use crate::config::{parse_kdl_station_config, parse_kdl_ttylinkd_config, schema};

    fn documented() -> BTreeSet<String> {
        let roots: BTreeSet<&str> = schema::STATION
            .keys
            .iter()
            .chain(schema::TTYLINKD.keys.iter())
            .map(|k| k.name)
            .collect();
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

    fn whole(example: &str) -> String {
        if example.lines().any(|l| l.starts_with("station {")) {
            example.to_owned()
        } else {
            format!("{example}\nstation {{ id \"N7LEM\" }}\n")
        }
    }

    #[test]
    fn every_example_in_the_reference_is_accepted() {
        let examples = tagged(REFERENCE);
        assert_eq!(examples.len(), 6);
        for (tag, example) in examples {
            let accepted = if tag == "ttylinkd" {
                parse_kdl_ttylinkd_config(&example).map(|_| ())
            } else {
                parse_kdl_station_config(&whole(&example)).map(|_| ())
            };
            if let Err(e) = accepted {
                panic!("{e}\n{example}");
            }
        }
    }

    fn accepted() -> Vec<String> {
        let mut keys = schema::inventory();
        keys.extend(schema::inventory_of(&schema::TTYLINKD));
        keys
    }

    #[test]
    fn every_key_the_schema_accepts_is_documented() {
        let documented = documented();
        let missing: Vec<String> =
            accepted().into_iter().filter(|p| !documented.contains(p)).collect();
        assert_eq!(missing, Vec::<String>::new());
    }

    #[test]
    fn every_key_the_reference_names_is_accepted() {
        let inventory: BTreeSet<String> = accepted().into_iter().collect();
        let unknown: Vec<String> = documented()
            .into_iter()
            .filter(|p| p.contains('.') && !inventory.contains(p))
            .collect();
        assert_eq!(unknown, Vec::<String>::new());
    }

    #[test]
    fn every_whole_config_in_a_design_document_is_accepted() {
        let mut checked = 0;
        for entry in
            std::fs::read_dir(concat!(env!("CARGO_MANIFEST_DIR"), "/../docs/sessiond/design"))
                .expect("docs/sessiond/design")
        {
            let path = entry.expect("a design document").path();
            if path.extension().is_none_or(|e| e != "md") {
                continue;
            }
            let text = std::fs::read_to_string(&path).expect("read");
            for example in fenced(&text, "") {
                if !example.lines().any(|l| l.starts_with("station {")) {
                    continue;
                }
                checked += 1;
                if let Err(e) = parse_kdl_station_config(&example) {
                    panic!("{}: {e}\n{example}", path.display());
                }
            }
        }
        assert!(checked > 0, "no design document offers a whole config to check");
    }
}
