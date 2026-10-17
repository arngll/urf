// SPDX-License-Identifier: ISC

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use proc_macro2::{TokenStream, TokenTree};
use syn::visit::Visit;

pub struct Crate {
    src: PathBuf,
    fixtures: &'static str,
}

impl Crate {
    #[must_use]
    pub fn new(manifest_dir: &str, fixtures: &'static str) -> Self {
        Self { src: Path::new(manifest_dir).join("src"), fixtures }
    }

    #[must_use]
    pub fn levels(&self) -> Vec<Vec<String>> {
        let text = std::fs::read_to_string(self.src.join("lib.rs")).expect("lib.rs");
        text.split("\n\n")
            .map(|group| group.lines().filter_map(declared).collect::<Vec<_>>())
            .filter(|level| !level.is_empty())
            .collect()
    }

    #[must_use]
    pub fn reached(&self, module: &str) -> BTreeSet<String> {
        let mut found = Vec::new();
        files(&self.src.join(module), &mut found);
        found.push(self.src.join(format!("{module}.rs")));
        let mut reached = BTreeSet::new();
        for file in found.iter().filter(|file| file.exists()) {
            let mut reach = Reach { at: self.module_path(file), reached: &mut reached };
            reach.visit_file(&parsed(file));
        }
        reached.remove(module);
        reached.remove(self.fixtures);
        reached
    }

    #[must_use]
    pub fn upward(&self) -> Vec<(String, String)> {
        let level: BTreeMap<String, usize> = self
            .levels()
            .into_iter()
            .enumerate()
            .flat_map(|(at, modules)| modules.into_iter().map(move |module| (module, at)))
            .collect();
        level
            .iter()
            .flat_map(|(module, at)| {
                self.reached(module)
                    .into_iter()
                    .filter(|other| level.get(other).is_some_and(|above| above > at))
                    .map(|other| (module.clone(), other))
                    .collect::<Vec<_>>()
            })
            .collect()
    }

    #[must_use]
    pub fn cycle(&self) -> Vec<String> {
        let modules: BTreeSet<String> = self.levels().into_iter().flatten().collect();
        let mut left: BTreeMap<String, BTreeSet<String>> = modules
            .iter()
            .map(|module| (module.clone(), &self.reached(module) & &modules))
            .collect();
        while let Some(free) =
            left.iter().find(|(_, reaches)| reaches.is_empty()).map(|(m, _)| m.clone())
        {
            left.remove(&free);
            left.values_mut().for_each(|reaches| {
                reaches.remove(&free);
            });
        }
        left.into_keys().collect()
    }

    fn module_path(&self, file: &Path) -> Vec<String> {
        let relative = file.strip_prefix(&self.src).expect("a file under src").with_extension("");
        let mut path: Vec<String> =
            relative.iter().map(|part| part.to_string_lossy().into_owned()).collect();
        if path.last().is_some_and(|last| last == "mod") {
            path.pop();
        }
        path
    }
}

fn parsed(path: &Path) -> syn::File {
    let text = std::fs::read_to_string(path).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
    syn::parse_file(&text).unwrap_or_else(|e| panic!("{}: {e}", path.display()))
}

fn declared(line: &str) -> Option<String> {
    let line = line.trim();
    let line = match line.strip_prefix("pub") {
        Some(rest) if rest.starts_with('(') => rest.split_once(") ")?.1,
        Some(rest) => rest.strip_prefix(' ')?,
        None => line,
    };
    Some(line.strip_prefix("mod ")?.strip_suffix(';')?.to_owned())
}

fn files(dir: &Path, found: &mut Vec<PathBuf>) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries {
        let path = entry.expect("a directory entry").path();
        if path.is_dir() {
            files(&path, found);
        } else if path.extension().is_some_and(|ext| ext == "rs") {
            found.push(path);
        }
    }
}

struct Reach<'a> {
    at: Vec<String>,
    reached: &'a mut BTreeSet<String>,
}

impl Reach<'_> {
    fn path(&mut self, segments: &[String]) {
        let mut at = self.at.clone();
        let mut rest = segments.iter().map(String::as_str);
        let mut relative = false;
        let top = loop {
            match rest.next() {
                Some("crate") => break rest.next().map(str::to_owned),
                Some("super") => {
                    at.pop();
                    relative = true;
                }
                Some("self") => relative = true,
                Some(next) if relative => {
                    break Some(at.first().cloned().unwrap_or_else(|| next.to_owned()));
                }
                _ => return,
            }
        };
        self.reached.extend(top);
    }

    fn tree(&mut self, prefix: &mut Vec<String>, tree: &syn::UseTree) {
        match tree {
            syn::UseTree::Path(path) => {
                prefix.push(path.ident.to_string());
                self.tree(prefix, &path.tree);
                prefix.pop();
            }
            syn::UseTree::Name(name) => self.named(prefix, &name.ident),
            syn::UseTree::Rename(rename) => self.named(prefix, &rename.ident),
            syn::UseTree::Glob(_) => self.path(prefix),
            syn::UseTree::Group(group) => {
                group.items.iter().for_each(|tree| self.tree(prefix, tree));
            }
        }
    }

    fn named(&mut self, prefix: &mut Vec<String>, ident: &syn::Ident) {
        prefix.push(ident.to_string());
        self.path(prefix);
        prefix.pop();
    }

    fn tokens(&mut self, tokens: TokenStream) {
        let mut words: Vec<String> = Vec::new();
        for token in tokens {
            match token {
                TokenTree::Group(group) => self.tokens(group.stream()),
                TokenTree::Ident(ident) => words.push(ident.to_string()),
                TokenTree::Punct(punct) => words.push(punct.as_char().to_string()),
                TokenTree::Literal(_) => words.push(String::new()),
            }
        }
        for window in words.windows(4) {
            if window[0] == "crate" && window[1] == ":" && window[2] == ":" {
                self.reached.insert(window[3].clone());
            }
        }
    }
}

impl<'ast> Visit<'ast> for Reach<'_> {
    fn visit_item_use(&mut self, item: &'ast syn::ItemUse) {
        self.tree(&mut Vec::new(), &item.tree);
    }

    fn visit_path(&mut self, path: &'ast syn::Path) {
        let segments: Vec<String> =
            path.segments.iter().map(|segment| segment.ident.to_string()).collect();
        self.path(&segments);
        syn::visit::visit_path(self, path);
    }

    fn visit_item_mod(&mut self, item: &'ast syn::ItemMod) {
        self.at.push(item.ident.to_string());
        syn::visit::visit_item_mod(self, item);
        self.at.pop();
    }

    fn visit_macro(&mut self, mac: &'ast syn::Macro) {
        self.tokens(mac.tokens.clone());
        syn::visit::visit_macro(self, mac);
    }
}
