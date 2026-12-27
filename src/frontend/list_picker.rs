//! A filter-and-choose list that knows nothing about its rows. It keeps its
//! own state, so closing it leaves the composer draft as it was, and it draws
//! with the markers and tokens a look chose for the model picker.

use super::composer::clip_styled_line;
use super::picker::{PickerPresentation, highlight_spans, picker_line, truncate_tail};
use super::styled::{Attributes, Span, StyledLine, Token, display_width, sanitize_text};

const CURSOR: &str = "▏";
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
    /// Why the row cannot be chosen.
    pub disabled: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ListPicker {
    title: String,
    hint: String,
    empty: String,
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
            rows,
            query,
            visible: Vec::new(),
            selected: 0,
        };
        picker.refilter();
        picker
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

    pub fn move_selection(&mut self, delta: isize) {
        let last = self.visible.len().saturating_sub(1);
        self.selected = self.selected.saturating_add_signed(delta).min(last);
    }

    pub fn select_first(&mut self) {
        self.selected = 0;
    }

    pub fn select_last(&mut self) {
        self.selected = self.visible.len().saturating_sub(1);
    }

    fn terms(&self) -> Vec<String> {
        self.query
            .split_whitespace()
            .map(str::to_lowercase)
            .collect()
    }

    /// Keep rows whose title or detail holds every term. The highlighted row
    /// stays highlighted while it still matches.
    fn refilter(&mut self) {
        let kept = self.visible.get(self.selected).copied();
        let terms = self.terms();
        self.visible = (0..self.rows.len())
            .filter(|index| {
                let row = &self.rows[*index];
                let text = format!("{} {}", row.title, row.detail).to_lowercase();
                terms.iter().all(|term| text.contains(term))
            })
            .collect();
        self.selected = self
            .visible
            .iter()
            .position(|index| Some(*index) == kept)
            .unwrap_or(0);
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
        let prefix = truncate_tail("filter> ", width.saturating_sub(1));
        let room = width.saturating_sub(display_width(&prefix) + display_width(CURSOR));
        let query = picker_line(vec![
            Span::new(prefix, Token::new(look.tokens.query_prefix.clone())),
            Span::new(
                truncate_tail(&sanitize_text(&self.query), room),
                Token::new(look.tokens.query_text.clone()),
            ),
            Span::new(CURSOR, Token::new(look.tokens.cursor.clone())),
        ]);
        let framed = height >= 4;
        let budget = height
            .saturating_sub(if framed { 3 } else { 1 })
            .min(look.max_rows);

        let mut out = Vec::new();
        if framed {
            out.push(line(&self.title, &look.tokens.title));
        }
        out.push(query);
        if self.visible.is_empty() && budget > 0 {
            let message = if self.rows.is_empty() {
                &self.empty
            } else {
                "nothing matches this filter"
            };
            out.push(line(message, &look.tokens.empty));
        }
        out.extend(self.row_lines(width, budget, look));
        if framed {
            out.push(line(&self.hint, &look.tokens.hint));
        }
        out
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
                let title_token = if row.disabled.is_some() {
                    &look.tokens.unavailable
                } else {
                    &look.tokens.model
                };
                let title = clip_styled_line(
                    &picker_line(vec![Span::new(
                        sanitize_text(&row.title),
                        Token::new(title_token.clone()),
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
