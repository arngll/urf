// SPDX-License-Identifier: ISC

use std::collections::VecDeque;

use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};

pub(crate) const MOST_LINES: usize = 10_000;
const LONGEST_LINE: usize = 4096;
const TAB: usize = 8;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) struct Row {
    line: u64,
    row: usize,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Page {
    pub(crate) width: usize,
    pub(crate) height: usize,
}

#[derive(Debug, Default)]
pub(crate) struct Lines {
    lines: VecDeque<String>,
    first: u64,
    unfinished: bool,
    after_return: bool,
}

impl Lines {
    pub(crate) fn line(&mut self, text: String) {
        self.unfinished = false;
        self.after_return = false;
        self.push(text);
    }

    pub(crate) fn text(&mut self, text: &str) {
        for ch in text.chars() {
            let after_return = std::mem::replace(&mut self.after_return, ch == '\r');
            match ch {
                '\n' if after_return => {}
                '\r' | '\n' => self.end_of_line(),
                '\t' => self.tab(),
                ch if ch.is_control() => {}
                ch => self.current().push(ch),
            }
        }
    }

    fn push(&mut self, text: String) {
        self.lines.push_back(text);
        if self.lines.len() > MOST_LINES {
            self.lines.pop_front();
            self.first += 1;
        }
    }

    fn end_of_line(&mut self) {
        if !self.unfinished {
            self.push(String::new());
        }
        self.unfinished = false;
    }

    fn tab(&mut self) {
        let line = self.current();
        let to_the_next_stop = TAB - line.width() % TAB;
        line.extend(std::iter::repeat_n(' ', to_the_next_stop));
    }

    fn current(&mut self) -> &mut String {
        let full = self.lines.back().is_some_and(|line| line.len() >= LONGEST_LINE);
        if !self.unfinished || full {
            self.push(String::new());
            self.unfinished = true;
        }
        let last = self.lines.len() - 1;
        &mut self.lines[last]
    }

    fn rows(&self, line: u64, width: usize) -> Vec<(Row, &str)> {
        let at = line.checked_sub(self.first).and_then(|at| usize::try_from(at).ok());
        let text = at.and_then(|at| self.lines.get(at));
        let rows = text.map(|text| wrapped(text, width)).unwrap_or_default();
        rows.into_iter().enumerate().map(|(row, text)| (Row { line, row }, text)).collect()
    }

    fn end(&self) -> u64 {
        self.first + self.lines.len() as u64
    }

    fn back_from(&self, from: Row, width: usize) -> impl Iterator<Item = (Row, &str)> {
        let lines = (self.first..self.end().min(from.line + 1)).rev();
        let rows = lines.flat_map(move |line| self.rows(line, width).into_iter().rev());
        rows.skip_while(move |(row, _)| *row > from)
    }

    fn forward_from(&self, from: Row, width: usize) -> impl Iterator<Item = (Row, &str)> {
        let lines = from.line.max(self.first)..self.end();
        let rows = lines.flat_map(move |line| self.rows(line, width));
        rows.skip_while(move |(row, _)| *row < from)
    }

    const LAST: Row = Row { line: u64::MAX - 1, row: usize::MAX };
    const FIRST: Row = Row { line: 0, row: 0 };

    pub(crate) fn page(&self, bottom: Option<Row>, page: Page) -> Vec<&str> {
        let bottom = bottom.map_or(Self::LAST, |row| row.max(self.top_page(page)));
        let rows = self.back_from(bottom, page.width).take(page.height);
        let mut rows: Vec<&str> = rows.map(|(_, text)| text).collect();
        rows.reverse();
        rows
    }

    fn top_page(&self, page: Page) -> Row {
        let mut rows = self.forward_from(Self::FIRST, page.width);
        rows.nth(page.height.saturating_sub(1)).map_or(Self::LAST, |(row, _)| row)
    }

    fn unless_last(&self, row: Row, width: usize) -> Option<Row> {
        self.forward_from(row, width).nth(1).map(|_| row)
    }

    pub(crate) fn page_up(&self, bottom: Option<Row>, page: Page) -> Option<Row> {
        let mut rows = self.back_from(bottom.unwrap_or(Self::LAST), page.width);
        let above = rows.nth(page.height).map_or(Self::FIRST, |(row, _)| row);
        self.unless_last(above.max(self.top_page(page)), page.width)
    }

    pub(crate) fn page_down(&self, bottom: Option<Row>, page: Page) -> Option<Row> {
        let mut rows = self.forward_from(bottom?, page.width);
        let (below, _) = rows.nth(page.height)?;
        self.unless_last(below, page.width)
    }
}

fn wrapped(text: &str, width: usize) -> Vec<&str> {
    let (mut rows, mut start, mut used) = (Vec::new(), 0, 0);
    for (at, ch) in text.char_indices() {
        let wide = ch.width().unwrap_or(0);
        if used + wide > width && at > start {
            rows.push(&text[start..at]);
            (start, used) = (at, 0);
        }
        used += wide;
    }
    rows.push(&text[start..]);
    rows
}

#[cfg(test)]
mod tests {
    use super::*;

    const PAGE: Page = Page { width: 10, height: 3 };

    fn after(arrivals: &[&str]) -> Lines {
        let mut lines = Lines::default();
        for text in arrivals {
            lines.text(text);
        }
        lines
    }

    fn all(lines: &Lines) -> Vec<&str> {
        lines.lines.iter().map(String::as_str).collect()
    }

    #[test]
    fn a_line_ends_with_a_return_a_line_feed_or_both() {
        assert_eq!(all(&after(&["a\rb\nc\r\nd"])), ["a", "b", "c", "d"]);
        assert_eq!(all(&after(&["a\r", "\nb"])), ["a", "b"]);
        assert_eq!(all(&after(&["a\r\rb\n\nc\r\n\r\nd"])), ["a", "", "b", "", "c", "", "d"]);
    }

    #[test]
    fn text_goes_on_where_the_last_arrival_ended() {
        assert_eq!(all(&after(&["N7L", "EM>"])), ["N7LEM>"]);
    }

    #[test]
    fn a_line_of_our_own_ends_the_line_before_it() {
        let mut lines = after(&["N7LEM>"]);
        lines.line("> lm".to_owned());
        lines.text("None.\rN7LEM>");
        assert_eq!(all(&lines), ["N7LEM>", "> lm", "None.", "N7LEM>"]);
    }

    #[test]
    fn a_tab_reaches_the_next_column_of_eight_and_other_control_characters_are_dropped() {
        assert_eq!(all(&after(&["a\tb\t\tc"])), ["a       b               c"]);
        assert_eq!(all(&after(&["\x1b[31mred\x07\x08\x00\u{9b}1m"])), ["[31mred1m"]);
    }

    #[test]
    fn a_line_longer_than_the_page_goes_on_in_the_next_row() {
        assert_eq!(wrapped("0123456789abc", 10), ["0123456789", "abc"]);
        assert_eq!(wrapped("0123456789", 10), ["0123456789"]);
        assert_eq!(wrapped("", 10), [""]);
        assert_eq!(wrapped("漢字漢字漢字", 5), ["漢字", "漢字", "漢字"]);
    }

    #[test]
    fn a_line_without_an_end_is_divided() {
        let lines = after(&[&"a".repeat(LONGEST_LINE + 1)]);
        assert_eq!(lines.lines.iter().map(String::len).collect::<Vec<_>>(), [4096, 1]);
    }

    #[test]
    fn the_last_rows_are_shown_until_the_operator_goes_back() {
        let lines = after(&["1\r2\r3\r4\r5\r6\r7\r8"]);
        assert_eq!(lines.page(None, PAGE), ["6", "7", "8"]);
        let up = lines.page_up(None, PAGE);
        assert_eq!(lines.page(up, PAGE), ["3", "4", "5"]);
        let top = lines.page_up(up, PAGE);
        assert_eq!(lines.page(top, PAGE), ["1", "2", "3"]);
        assert_eq!(lines.page_up(top, PAGE), top);
        let down = lines.page_down(top, PAGE);
        assert_eq!(lines.page(down, PAGE), ["4", "5", "6"]);
        assert_eq!(lines.page_down(down, PAGE), None);
    }

    #[test]
    fn a_page_that_holds_everything_has_no_page_above_it() {
        assert_eq!(after(&["1\r2\r3"]).page_up(None, PAGE), None);
        assert_eq!(after(&[]).page_up(None, PAGE), None);
        assert_eq!(after(&[]).page(None, PAGE), Vec::<&str>::new());
    }

    #[test]
    fn earlier_text_stays_where_it_is_while_more_arrives() {
        let mut lines = after(&["1\r2\r3\r4\r5\r6"]);
        let up = lines.page_up(None, PAGE);
        lines.text("\r7\r8\r9");
        assert_eq!(lines.page(up, PAGE), ["1", "2", "3"]);
    }

    #[test]
    fn a_long_line_is_passed_row_by_row() {
        let lines = after(&["first\r0123456789abcdefghijABCDEFGHIJ\rlast"]);
        assert_eq!(lines.page(None, PAGE), ["abcdefghij", "ABCDEFGHIJ", "last"]);
        let up = lines.page_up(None, PAGE);
        assert_eq!(lines.page(up, PAGE), ["first", "0123456789", "abcdefghij"]);
    }

    #[test]
    fn ten_thousand_lines_are_kept_and_the_view_goes_to_the_first_when_its_own_are_gone() {
        let mut lines = after(&["1\r2\r3\r4\r5\r6\r7"]);
        let up = lines.page_up(lines.page_up(None, PAGE), PAGE);
        for number in 8..=10_010 {
            lines.line(number.to_string());
        }
        assert_eq!(lines.lines.len(), 10_000);
        assert_eq!(lines.page(up, PAGE), ["11", "12", "13"]);
    }
}
