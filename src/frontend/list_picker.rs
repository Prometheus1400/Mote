//! A filter-and-choose list that knows nothing about its rows. It keeps its
//! own state, so closing it leaves the composer draft as it was, and it draws
//! with the markers and tokens a look chose for the model picker.

use std::cell::Cell;

use super::composer::clip_styled_line;
use super::picker::{PickerPresentation, highlight_spans, picker_line, truncate_tail};
use super::render::wrap_styled_text;
use super::styled::{Attributes, Caret, Span, StyledLine, Token, display_width};
use crate::sanitize::sanitize_text;

/// Blank columns between the longest title and the details.
const DETAIL_GAP: usize = 3;
/// Titles keep at least this much room; details give way first.
const TITLE_MIN: usize = 24;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ListRow {
    /// Identifies the row to whoever opened the picker.
    pub id: String,
    pub title: String,
    /// Muted text after the title.
    pub detail: String,
    /// The whole of it, shown under the list while the row is selected and
    /// searched like the title.
    pub preview: String,
    /// Why the row cannot be chosen.
    pub disabled: Option<String>,
}

/// How the preview was last drawn.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct PreviewDrawn {
    /// Rows the text has.
    total: usize,
    /// Rows there is room for.
    room: usize,
    /// Most rows drawn since the list opened. A shorter preview is filled up
    /// to it, so that the list above stays where it is.
    height: usize,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ListPicker {
    title: String,
    hint: String,
    empty: String,
    query_prefix: Option<String>,
    no_match: String,
    /// Most rows of preview, or 0 for none.
    preview_rows: usize,
    detail_preview: bool,
    /// Rows of the preview that are scrolled away.
    preview_offset: usize,
    preview_drawn: Cell<PreviewDrawn>,
    rows: Vec<ListRow>,
    query: String,
    /// Indices into `rows` that match the query.
    visible: Vec<usize>,
    /// Index into `visible`.
    selected: usize,
}

impl ListPicker {
    /// `empty` is shown when there are no rows at all.
    pub fn new(title: &str, hint: &str, empty: &str, rows: Vec<ListRow>, query: String) -> Self {
        let mut picker = ListPicker {
            title: title.to_string(),
            hint: hint.to_string(),
            empty: empty.to_string(),
            query_prefix: Some("filter> ".to_string()),
            no_match: "nothing matches this filter".to_string(),
            preview_rows: 0,
            detail_preview: false,
            preview_offset: 0,
            preview_drawn: Cell::default(),
            rows,
            query,
            visible: Vec::new(),
            selected: 0,
        };
        picker.refilter();
        picker
    }

    pub fn with_preview(mut self, rows: usize) -> Self {
        self.preview_rows = rows;
        self
    }

    /// Use most of the available rows for the selected item's details.
    pub fn with_detail_preview(mut self) -> Self {
        self.detail_preview = true;
        self
    }

    pub fn with_query_prefix(mut self, prefix: &str) -> Self {
        self.query_prefix = Some(prefix.to_string());
        self
    }

    pub fn without_filter(mut self) -> Self {
        self.query_prefix = None;
        self
    }

    pub fn set_title(&mut self, title: String) {
        self.title = title;
    }

    pub fn with_no_match(mut self, text: &str) -> Self {
        self.no_match = text.to_string();
        self
    }

    /// Show the part of the preview before or after this one.
    pub fn scroll_preview(&mut self, forward: bool) {
        let PreviewDrawn { total, room, .. } = self.preview_drawn.get();
        let last = total.saturating_sub(room);
        self.preview_offset = if forward {
            (self.preview_offset + room).min(last)
        } else {
            self.preview_offset.min(last).saturating_sub(room)
        };
    }

    pub fn query(&self) -> &str {
        &self.query
    }

    pub fn push_query(&mut self, text: &str) {
        self.query.push_str(&text.replace(['\n', '\r'], " "));
        self.refilter();
    }

    pub fn pop_query(&mut self) {
        self.query.pop();
        self.refilter();
    }

    pub fn selected_row(&self) -> Option<&ListRow> {
        self.visible
            .get(self.selected)
            .and_then(|index| self.rows.get(*index))
    }

    pub fn select_id(&mut self, id: &str) {
        if let Some(index) = self
            .visible
            .iter()
            .position(|&index| self.rows[index].id == id)
        {
            self.selected = index;
            self.preview_offset = 0;
        }
    }

    pub fn move_selection(&mut self, delta: isize) {
        let last = self.visible.len().saturating_sub(1);
        self.selected = self.selected.saturating_add_signed(delta).min(last);
        self.preview_offset = 0;
    }

    pub fn select_first(&mut self) {
        self.selected = 0;
        self.preview_offset = 0;
    }

    pub fn select_last(&mut self) {
        self.selected = self.visible.len().saturating_sub(1);
        self.preview_offset = 0;
    }

    fn terms(&self) -> Vec<String> {
        self.query
            .split_whitespace()
            .map(str::to_lowercase)
            .collect()
    }

    /// Keep rows whose title, detail and preview hold every term. The highlighted row
    /// stays highlighted while it still matches.
    fn refilter(&mut self) {
        let kept = self.visible.get(self.selected).copied();
        let terms = self.terms();
        self.visible = (0..self.rows.len())
            .filter(|index| {
                let row = &self.rows[*index];
                let text = format!("{} {} {}", row.title, row.detail, row.preview).to_lowercase();
                terms.iter().all(|term| text.contains(term))
            })
            .collect();
        self.selected = self
            .visible
            .iter()
            .position(|index| Some(*index) == kept)
            .unwrap_or(0);
        if self.visible.get(self.selected).copied() != kept {
            self.preview_offset = 0;
        }
    }

    /// Title, filter, rows and hint, in at most `height` rows of `width`
    /// columns. A short terminal gives up the title and hint first.
    pub fn styled_frame(
        &self,
        width: usize,
        height: usize,
        look: &PickerPresentation,
    ) -> Vec<StyledLine> {
        let width = width.max(1);
        let line = |text: &str, token: &str| {
            let span = Span::new(sanitize_text(text), Token::new(token));
            clip_styled_line(&picker_line(vec![span]), width)
        };
        let query = self.query_prefix.as_ref().map(|prefix| {
            let prefix = truncate_tail(&sanitize_text(prefix), width.saturating_sub(1));
            // The cursor has a cell after the query.
            let room = width.saturating_sub(display_width(&prefix) + 1);
            picker_line(vec![
                Span::new(prefix, Token::new(look.tokens.query_prefix.clone())),
                Span::new(
                    truncate_tail(&sanitize_text(&self.query), room),
                    Token::new(look.tokens.query_text.clone()),
                ),
                Span::new(" ", Token::new(look.tokens.query_text.clone()))
                    .with_attributes(Attributes::caret(Caret::Default)),
            ])
        });
        let framed = height >= 4;
        let preview = self.preview_lines(width, height, look);
        let budget = height
            .saturating_sub(usize::from(framed) * 2 + usize::from(query.is_some()) + preview.len())
            .min(look.max_rows);

        let mut out = Vec::new();
        if framed {
            out.push(line(&self.title, &look.tokens.title));
        }
        out.extend(query);
        if self.visible.is_empty() && budget > 0 {
            let message = if self.rows.is_empty() {
                &self.empty
            } else {
                &self.no_match
            };
            out.push(line(message, &look.tokens.empty));
        }
        out.extend(self.row_lines(width, budget, look));
        out.extend(preview);
        if framed {
            let drawn = self.preview_drawn.get();
            let more = if drawn.total > drawn.room && drawn.room > 0 {
                " · Shift+Up/Down preview"
            } else {
                ""
            };
            out.push(line(&format!("{}{more}", self.hint), &look.tokens.hint));
        }
        out
    }

    /// A blank row and the start of the selected row's preview. A terminal
    /// with few rows shows none.
    fn preview_lines(
        &self,
        width: usize,
        height: usize,
        look: &PickerPresentation,
    ) -> Vec<StyledLine> {
        let room = if self.detail_preview {
            height.saturating_sub(6).min(height * 2 / 3)
        } else if height >= 12 {
            self.preview_rows.min(height / 4)
        } else {
            0
        };
        let mut drawn = self.preview_drawn.get();
        let text = self.selected_row().map_or("", |row| &row.preview);
        let token = Token::new(look.tokens.connection.clone());
        let lines = if room == 0 || text.trim().is_empty() {
            Vec::new()
        } else {
            let text: Vec<String> = text.lines().map(sanitize_text).collect();
            wrap_styled_text(&text.join("\n"), width, &token)
        };
        (drawn.total, drawn.room) = (lines.len(), room);
        let offset = self.preview_offset.min(lines.len().saturating_sub(room));
        let mut shown: Vec<StyledLine> = lines.into_iter().skip(offset).take(room).collect();
        drawn.height = drawn.height.max(shown.len()).min(room);
        self.preview_drawn.set(drawn);
        shown.resize(drawn.height, StyledLine::default());
        if !shown.is_empty() {
            shown.insert(0, StyledLine::default());
        }
        shown
    }

    fn row_lines(&self, width: usize, budget: usize, look: &PickerPresentation) -> Vec<StyledLine> {
        let scroll = if self.visible.len() > budget {
            self.selected
                .saturating_sub(budget / 2)
                .min(self.visible.len() - budget)
        } else {
            0
        };
        let window: Vec<(usize, &ListRow)> = self
            .visible
            .iter()
            .enumerate()
            .skip(scroll)
            .take(budget)
            .map(|(position, index)| (position, &self.rows[*index]))
            .collect();
        let widest = |text: fn(&ListRow) -> &str| {
            window
                .iter()
                .map(|(_, row)| display_width(&sanitize_text(text(row))))
                .max()
                .unwrap_or(0)
        };
        let room = width.saturating_sub(2);
        let detail_width = widest(|row| &row.detail);
        let title_width = widest(|row| &row.title).min(
            room.saturating_sub(detail_width + DETAIL_GAP)
                .max(TITLE_MIN.min(room)),
        );
        let terms = self.terms();
        let bold = Attributes {
            bold: true,
            underline: true,
            ..Attributes::default()
        };
        window
            .into_iter()
            .map(|(position, row)| {
                let selected = position == self.selected;
                let (marker, marker_token) = if selected {
                    (&look.marker_selected, &look.tokens.marker_selected)
                } else {
                    (&look.marker_unselected, &look.tokens.marker_unselected)
                };
                let title_token = look.tokens.name(selected, row.disabled.is_none());
                let title = clip_styled_line(
                    &picker_line(vec![Span::new(
                        sanitize_text(&row.title),
                        Token::new(title_token),
                    )]),
                    title_width,
                );
                let used: usize = title
                    .spans
                    .iter()
                    .map(|span| display_width(&span.text))
                    .sum();
                let mut body = title.spans;
                body.push(Span::new(
                    " ".repeat(title_width.saturating_sub(used) + DETAIL_GAP),
                    Token::default(),
                ));
                body.push(Span::new(
                    sanitize_text(&row.detail),
                    Token::new(look.tokens.connection.clone()),
                ));
                let mut spans = vec![Span::new(
                    format!("{} ", sanitize_text(marker)),
                    Token::new(marker_token.clone()),
                )];
                spans.extend(highlight_spans(body, &terms, &look.tokens.highlight, bold));
                clip_styled_line(&picker_line(spans), width)
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(title: &str, detail: &str) -> ListRow {
        ListRow {
            id: title.to_string(),
            title: title.to_string(),
            detail: detail.to_string(),
            preview: String::new(),
            disabled: None,
        }
    }

    fn picker(rows: Vec<ListRow>) -> ListPicker {
        ListPicker::new("Pick", "Enter open", "none yet", rows, String::new())
    }

    fn frame(picker: &ListPicker, width: usize, height: usize) -> Vec<String> {
        picker
            .styled_frame(width, height, &PickerPresentation::default())
            .iter()
            .map(StyledLine::plain_text)
            .collect()
    }

    #[test]
    fn filter_matches_all_terms_and_keeps_the_highlighted_row() {
        let mut picker = picker(vec![
            row("Fix parser", "today"),
            row("add tests", "today"),
            row("fix tests", "yesterday"),
        ]);
        picker.move_selection(2);
        picker.push_query("FIX");
        assert_eq!(picker.selected_row().unwrap().title, "fix tests");
        picker.push_query(" today");
        assert_eq!(picker.selected_row().unwrap().title, "Fix parser");
        picker.push_query(" nothing");
        assert_eq!(picker.selected_row(), None);
        assert_eq!(frame(&picker, 60, 10)[2], "nothing matches this filter");
    }

    #[test]
    fn details_line_up_and_the_selection_stays_in_view() {
        let rows = (0..30).map(|n| row(&format!("row {n}"), "now")).collect();
        let mut picker = picker(rows);
        let lines = frame(&picker, 60, 8);
        assert_eq!(lines.len(), 8);
        assert_eq!(lines[0], "Pick");
        assert_eq!(lines[2], "▌ row 0   now");
        picker.select_last();
        let lines = frame(&picker, 60, 8);
        assert_eq!(lines[6], "▌ row 29   now");
        picker.move_selection(-100);
        assert_eq!(picker.selected_row().unwrap().title, "row 0");
        picker.move_selection(100);
        assert_eq!(picker.selected_row().unwrap().title, "row 29");
    }

    #[test]
    fn no_size_overflows_and_an_empty_list_says_so() {
        let picker_rows = picker(vec![row(&"寿司 long ".repeat(20), "3 minutes ago")]);
        for width in 1..90 {
            for height in 1..8 {
                let lines = frame(&picker_rows, width, height);
                assert!(lines.len() <= height, "{width}x{height}: {lines:?}");
                for line in &lines {
                    assert!(display_width(line) <= width, "{width}: {line:?}");
                }
            }
        }
        assert_eq!(frame(&picker(Vec::new()), 60, 10)[2], "none yet");
    }
}
