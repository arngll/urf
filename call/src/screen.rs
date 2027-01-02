// SPDX-License-Identifier: ISC

use std::time::Instant;

use ratatui::Frame;
use ratatui::layout::Size;
use ratatui::style::Style;
use unicode_width::UnicodeWidthStr;

use crate::conversation::{Conversation, Page, Status};

const MARGIN: u16 = 1;
const BELOW: u16 = 2;
const RULE: &str = "─";

pub(crate) fn page(size: Size) -> Page {
    Page {
        width: size.width.saturating_sub(MARGIN).max(1).into(),
        height: size.height.saturating_sub(BELOW).into(),
    }
}

pub(crate) fn draw(frame: &mut Frame, conversation: &Conversation, now: Instant) {
    let area = frame.area();
    if area.height < BELOW || area.width <= MARGIN {
        return;
    }
    let buffer = frame.buffer_mut();
    for (y, row) in (0..area.height - BELOW).zip(conversation.rows()) {
        buffer.set_string(MARGIN, y, row, Style::new());
    }
    let status = status_line(conversation.status(now), area.width.into());
    buffer.set_string(0, area.height - BELOW, status, Style::new());

    let (before, after) = conversation.input();
    let room = usize::from(area.width - MARGIN) - 1;
    let before = end_within(before, room);
    let at = MARGIN + u16::try_from(before.width()).unwrap_or(0);
    buffer.set_string(MARGIN, area.height - 1, before, Style::new());
    buffer.set_string(at, area.height - 1, after, Style::new());
    frame.set_cursor_position((at, area.height - 1));
}

fn status_line(mut parts: Vec<Status>, width: usize) -> String {
    let mut line = joined(&parts);
    while line.width() > width
        && parts.len() > 1
        && let Some(least) = parts.iter().map(|part| part.need).min()
    {
        parts.retain(|part| part.need != least);
        line = joined(&parts);
    }
    let rest = width.saturating_sub(line.width());
    line + &RULE.repeat(rest)
}

fn joined(parts: &[Status]) -> String {
    parts.iter().fold(RULE.to_owned(), |line, part| format!("{line} {} {RULE}", part.text))
}

fn end_within(text: &str, width: usize) -> &str {
    let mut ends = text.char_indices().map(|(at, _)| &text[at..]);
    ends.find(|end| end.width() <= width).unwrap_or("")
}
