// SPDX-License-Identifier: ISC

const MOST_RECALLED: usize = 1000;

#[derive(Debug, Default)]
pub(crate) struct Input {
    before: String,
    after: String,
    earlier: Vec<String>,
    recalled: Option<Recalled>,
}

#[derive(Debug)]
struct Recalled {
    at: usize,
    typed: String,
}

impl Input {
    pub(crate) fn is_empty(&self) -> bool {
        self.before.is_empty() && self.after.is_empty()
    }

    pub(crate) fn around_the_cursor(&self) -> (&str, &str) {
        (&self.before, &self.after)
    }

    pub(crate) fn insert(&mut self, ch: char) {
        self.before.push(ch);
    }

    pub(crate) fn delete_before(&mut self) {
        self.before.pop();
    }

    pub(crate) fn delete_after(&mut self) {
        if !self.after.is_empty() {
            self.after.remove(0);
        }
    }

    pub(crate) fn left(&mut self) {
        if let Some(ch) = self.before.pop() {
            self.after.insert(0, ch);
        }
    }

    pub(crate) fn right(&mut self) {
        if !self.after.is_empty() {
            self.before.push(self.after.remove(0));
        }
    }

    pub(crate) fn home(&mut self) {
        self.after.insert_str(0, &self.before);
        self.before.clear();
    }

    pub(crate) fn end(&mut self) {
        self.before.push_str(&self.after);
        self.after.clear();
    }

    pub(crate) fn clear(&mut self) {
        self.before.clear();
        self.after.clear();
        self.recalled = None;
    }

    fn line(&self) -> String {
        [self.before.as_str(), &self.after].concat()
    }

    fn set(&mut self, line: String) {
        self.before = line;
        self.after.clear();
    }

    pub(crate) fn enter(&mut self) -> String {
        let line = self.line();
        self.clear();
        if !line.is_empty() && self.earlier.last() != Some(&line) {
            self.earlier.push(line.clone());
        }
        if self.earlier.len() > MOST_RECALLED {
            self.earlier.remove(0);
        }
        line
    }

    pub(crate) fn recall_earlier(&mut self) {
        let from = self.recalled.as_ref().map_or(self.earlier.len(), |recalled| recalled.at);
        let Some(at) = from.checked_sub(1) else { return };
        let typed = self.recalled.take().map_or_else(|| self.line(), |recalled| recalled.typed);
        self.recalled = Some(Recalled { at, typed });
        self.set(self.earlier[at].clone());
    }

    pub(crate) fn recall_later(&mut self) {
        let Some(Recalled { at, typed }) = self.recalled.take() else { return };
        if let Some(line) = self.earlier.get(at + 1).cloned() {
            self.recalled = Some(Recalled { at: at + 1, typed });
            self.set(line);
        } else {
            self.set(typed);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn typed(text: &str) -> Input {
        let mut input = Input::default();
        text.chars().for_each(|ch| input.insert(ch));
        input
    }

    #[test]
    fn a_line_is_edited_at_the_cursor() {
        let mut input = typed("raed 1182");
        for _ in 0..7 {
            input.left();
        }
        input.delete_before();
        input.right();
        input.insert('a');
        assert_eq!(input.around_the_cursor(), ("rea", "d 1182"));
        input.home();
        input.delete_after();
        input.insert('R');
        assert_eq!(input.around_the_cursor(), ("R", "ead 1182"));
        input.end();
        input.insert('3');
        assert_eq!(input.enter(), "Read 11823");
        assert!(input.is_empty());
    }

    #[test]
    fn the_keys_do_nothing_past_either_end_of_the_line() {
        let mut input = typed("é");
        input.right();
        input.delete_after();
        input.left();
        input.left();
        input.delete_before();
        assert_eq!(input.around_the_cursor(), ("", "é"));
    }

    #[test]
    fn earlier_lines_are_recalled_and_the_line_being_typed_comes_back() {
        let mut input = typed("lm");
        input.enter();
        "read 1182".chars().for_each(|ch| input.insert(ch));
        input.enter();
        "b".chars().for_each(|ch| input.insert(ch));
        input.recall_earlier();
        assert_eq!(input.line(), "read 1182");
        input.recall_earlier();
        input.recall_earlier();
        assert_eq!(input.line(), "lm");
        input.recall_later();
        assert_eq!(input.line(), "read 1182");
        input.recall_later();
        assert_eq!(input.line(), "b");
        input.recall_later();
        assert_eq!(input.line(), "b");
    }

    #[test]
    fn a_line_sent_twice_is_recalled_once() {
        let mut input = typed("lm");
        input.enter();
        input.recall_earlier();
        input.enter();
        input.enter();
        assert_eq!(input.earlier, ["lm"]);
    }
}
