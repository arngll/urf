// SPDX-License-Identifier: ISC

pub(crate) const REFERENCE: &str = include_str!("../../docs/stationd/config.md");

/// The fenced `kdl` examples in the reference, those whose fence is
/// tagged `tag` (`kdl station`), or every one of them for an empty tag.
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
    use crate::{schema, testing};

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

    fn whole(example: &str) -> String {
        if example.lines().any(|l| l.starts_with("station {")) {
            example.to_owned()
        } else {
            format!(
                "{example}\nstation {{ id \"N7LEM\"; storage \"/var/lib/urf\"; sockets \"/run/urf\" }}\n"
            )
        }
    }

    #[test]
    fn every_example_in_the_reference_is_accepted() {
        let examples = tagged(REFERENCE);
        assert_eq!(examples.len(), 11);
        for (_, example) in examples {
            if let Err(e) = testing::parse(&whole(&example)) {
                panic!("{e}\n{example}");
            }
        }
    }

    fn accepted() -> Vec<String> {
        schema::inventory()
    }

    #[test]
    fn the_reference_says_that_a_station_must_name_its_storage() {
        let row = REFERENCE.lines().find(|line| line.starts_with("| `station.storage` |")).unwrap();
        let columns: Vec<&str> = row.split('|').map(str::trim).collect();
        assert_eq!(columns[1..4], ["`station.storage`", "path", "required"]);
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

    fn design_documents() -> Vec<std::path::PathBuf> {
        let docs = concat!(env!("CARGO_MANIFEST_DIR"), "/../docs");
        let mut found = Vec::new();
        for project in std::fs::read_dir(docs).expect("docs") {
            let design = project.expect("a project's documents").path().join("design");
            let Ok(documents) = std::fs::read_dir(design) else {
                continue;
            };
            let paths = documents.map(|document| document.expect("a design document").path());
            found.extend(paths.filter(|path| path.extension().is_some_and(|e| e == "md")));
        }
        found
    }

    #[test]
    fn every_whole_config_in_a_design_document_is_accepted() {
        let mut checked = 0;
        for path in design_documents() {
            let text = std::fs::read_to_string(&path).expect("read");
            for example in fenced(&text, "") {
                if !example.lines().any(|l| l.starts_with("station {")) {
                    continue;
                }
                checked += 1;
                if let Err(e) = testing::parse(&example) {
                    panic!("{}: {e}\n{example}", path.display());
                }
            }
        }
        assert!(checked > 0, "no design document offers a whole config to check");
    }
}
