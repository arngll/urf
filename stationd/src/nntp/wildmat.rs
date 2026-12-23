// SPDX-License-Identifier: ISC

use wildmatch::WildMatch;

#[derive(Debug, Clone, PartialEq)]
struct Pattern {
    negated: bool,
    names: WildMatch,
}

impl Pattern {
    fn new(text: &str) -> Self {
        let text = text.to_ascii_lowercase();
        match text.strip_prefix('!') {
            Some(names) => Self { negated: true, names: WildMatch::new(names) },
            None => Self { negated: false, names: WildMatch::new(&text) },
        }
    }
}

/// Simple wildmat pattern matching for NNTP newsgroup names.
///
/// Supports `*` (match any sequence of characters) and `?` (match one character).
/// Matching is case-insensitive.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Wildmat(Vec<Pattern>);

impl Wildmat {
    pub(crate) fn new(text: &str) -> Self {
        Self(text.split(',').map(Pattern::new).collect())
    }

    pub(crate) fn any() -> Self {
        Self::new("*")
    }

    pub(crate) fn matches(&self, group: &str) -> bool {
        let group = group.to_ascii_lowercase();
        let last = self.0.iter().rev().find(|pattern| pattern.names.matches(&group));
        last.is_some_and(|pattern| !pattern.negated)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wildmat_star_matches_all() {
        assert!(Wildmat::new("*").matches("bbs.wx"));
        assert!(Wildmat::new("*").matches("anything.at.all"));
        assert!(Wildmat::new("*").matches(""));
    }

    #[test]
    fn wildmat_exact_match() {
        assert!(Wildmat::new("bbs.wx").matches("bbs.wx"));
        assert!(!Wildmat::new("bbs.wx").matches("bbs.dx"));
    }

    #[test]
    fn wildmat_prefix_star() {
        assert!(Wildmat::new("bbs.*").matches("bbs.wx"));
        assert!(Wildmat::new("bbs.*").matches("bbs.dx"));
        assert!(Wildmat::new("bbs.*").matches("bbs.emcomm"));
        assert!(!Wildmat::new("bbs.*").matches("alt.test"));
    }

    #[test]
    fn wildmat_question_mark() {
        assert!(Wildmat::new("bbs.w?").matches("bbs.wx"));
        assert!(!Wildmat::new("bbs.w?").matches("bbs.dx"));
        assert!(!Wildmat::new("bbs.w?").matches("bbs.wxx"));
    }

    #[test]
    fn wildmat_case_insensitive() {
        assert!(Wildmat::new("BBS.*").matches("bbs.wx"));
        assert!(Wildmat::new("bbs.*").matches("BBS.WX"));
    }

    #[test]
    fn wildmat_complex_pattern() {
        assert!(Wildmat::new("bbs.*.local").matches("bbs.wx.local"));
        assert!(!Wildmat::new("bbs.*.local").matches("bbs.wx.remote"));
    }

    #[test]
    fn a_wildmat_goes_by_the_last_of_its_patterns_that_matches() {
        let all_but_dx = Wildmat::new("bbs.*,!bbs.dx");
        assert!(all_but_dx.matches("bbs.wx"));
        assert!(!all_but_dx.matches("bbs.dx"));
        assert!(!all_but_dx.matches("alt.test"));
        let dx_after_all = Wildmat::new("bbs.*,!bbs.d*,bbs.dx");
        assert!(dx_after_all.matches("bbs.dx"));
        assert!(!dx_after_all.matches("bbs.digi"));
    }
}
