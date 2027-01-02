use super::super::composer_elements::Labels;
use unicode_segmentation::UnicodeSegmentation;

#[derive(Clone, Debug)]
pub(super) struct LayoutCell {
    pub(super) start: usize,
    pub(super) end: usize,
    /// Empty for the cell the cursor has after the end of a line.
    pub(super) text: String,
    /// The cursor is on this cell.
    pub(super) cursor: bool,
    /// The label of an element, not text from the draft.
    pub(super) element: bool,
}

#[derive(Clone, Debug)]
pub(super) struct VisualRow {
    pub(super) cells: Vec<LayoutCell>,
}

#[derive(Clone, Debug)]
pub(super) struct ComposerLayout {
    pub(super) rows: Vec<VisualRow>,
    pub(super) row_ranges: Vec<(usize, usize)>,
    navigation: Vec<Vec<(usize, usize)>>,
    cursor_position: (usize, usize),
    pub(super) painted_rows: usize,
    pub(super) end_painted_rows: usize,
}

#[derive(Clone, Copy)]
pub(super) enum LayoutPurpose {
    Paint,
    Rows,
    Motion,
    Recall,
}

impl ComposerLayout {
    /// Produce only the geometry projections needed by this consumer, in one
    /// grapheme walk. Painting and editor navigation retain their own widths.
    #[expect(
        clippy::too_many_lines,
        reason = "one grapheme walk advances separate paint and navigation projections while accounting for the extra caret row at newlines and at the end of the draft"
    )]
    pub(super) fn new(
        draft: &str,
        content_width: usize,
        cursor: usize,
        labels: &Labels,
        purpose: LayoutPurpose,
    ) -> Self {
        let content_width = content_width.max(1);
        let cursor = cursor.min(draft.chars().count());
        let paint = matches!(purpose, LayoutPurpose::Paint);
        let ranges = matches!(purpose, LayoutPurpose::Rows);
        let motion = matches!(purpose, LayoutPurpose::Motion);
        let first_row = matches!(purpose, LayoutPurpose::Recall);
        let track_navigation = motion || first_row;
        let track_paint = paint || motion;
        let mut rows = Vec::new();
        let mut row_ranges = Vec::new();
        let mut navigation = if track_navigation {
            vec![vec![(0, 0)]]
        } else {
            Vec::new()
        };
        let (mut paint_row, mut paint_used) = (0usize, 0usize);
        let mut newline_caret_row = false;
        let mut cursor_position = (0usize, 0usize);
        let mut cursor_placed = false;
        let mut current = Vec::new();
        let (mut text_row, mut text_used, mut range_start) = (0usize, 0usize, 0usize);
        let mut offset = 0usize;

        for grapheme in draft.graphemes(true) {
            let start = offset;
            let end = start + grapheme.chars().count();
            offset = end;
            let covered = !cursor_placed && cursor < end;
            if is_line_break(grapheme) {
                if first_row {
                    break;
                }
                if ranges {
                    row_ranges.push((range_start, start));
                    range_start = end;
                }
                if covered && !matches!(purpose, LayoutPurpose::Rows) {
                    let cursor_row = paint_used >= content_width;
                    if cursor_row {
                        paint_row += 1;
                        newline_caret_row = true;
                    }
                    cursor_position = (paint_row, if cursor_row { 0 } else { paint_used });
                    cursor_placed = true;
                    if paint {
                        push_cursor_cell(
                            &mut rows,
                            &mut current,
                            &mut paint_used,
                            content_width,
                            start,
                        );
                    } else if cursor_row {
                        paint_used = 0;
                    }
                }
                if paint {
                    rows.push(VisualRow {
                        cells: std::mem::take(&mut current),
                    });
                }
                if track_paint {
                    paint_row += 1;
                    paint_used = 0;
                }
                text_used = 0;
                if motion {
                    text_row += 1;
                    navigation.resize_with(text_row + 1, Vec::new);
                    navigation[text_row].push((end, 0));
                }
                continue;
            }

            let mut raw_width = if ranges || track_navigation {
                layout_width(grapheme, text_used, content_width, labels)
            } else {
                0
            };
            if (ranges || track_navigation)
                && raw_width > 0
                && text_used > 0
                && text_used + raw_width > content_width
            {
                if ranges {
                    row_ranges.push((range_start, start));
                    range_start = start;
                }
                if first_row {
                    break;
                }
                if motion {
                    text_row += 1;
                    navigation.resize_with(text_row + 1, Vec::new);
                }
                text_used = 0;
                raw_width = layout_width(grapheme, 0, content_width, labels);
            }
            if ranges || track_navigation {
                text_used += raw_width;
            }

            let (mut text, mut width) = if paint {
                layout_grapheme(grapheme, paint_used, content_width, labels)
            } else if motion {
                (
                    String::new(),
                    paint_width(grapheme, paint_used, content_width, labels),
                )
            } else {
                (String::new(), 0)
            };
            if width > 0 && paint_used > 0 && paint_used + width > content_width {
                if paint {
                    rows.push(VisualRow {
                        cells: std::mem::take(&mut current),
                    });
                }
                if track_paint {
                    paint_row += 1;
                    paint_used = 0;
                }
                (text, width) = if paint {
                    layout_grapheme(grapheme, 0, content_width, labels)
                } else {
                    (
                        String::new(),
                        paint_width(grapheme, 0, content_width, labels),
                    )
                };
            }
            if covered && !matches!(purpose, LayoutPurpose::Rows) {
                cursor_position = (paint_row, paint_used);
                cursor_placed = true;
            }
            if paint {
                current.push(LayoutCell {
                    start,
                    end,
                    text,
                    cursor: covered,
                    element: labels.of(grapheme, content_width).is_some(),
                });
            }
            paint_used += width;
            if track_navigation {
                let (candidate_row, candidate_column) =
                    if text_used > 0 && text_used + 1 > content_width {
                        (text_row + 1, 0)
                    } else {
                        (text_row, text_used)
                    };
                if first_row && candidate_row > 0 {
                    break;
                }
                navigation.resize_with(candidate_row + 1, Vec::new);
                navigation[candidate_row].push((end, candidate_column));
            }
        }
        if ranges {
            row_ranges.push((range_start, offset));
        }
        let end_needs_row = paint_used >= content_width;
        // A caret beside a newline only changes that line's row count; the
        // next line starts at column zero regardless of the caret position.
        let end_painted_rows =
            paint_row + 1 + usize::from(end_needs_row) - usize::from(newline_caret_row);
        if !cursor_placed && !matches!(purpose, LayoutPurpose::Rows) {
            cursor_position = if end_needs_row {
                (paint_row + 1, 0)
            } else {
                (paint_row, paint_used)
            };
        }
        if paint && !cursor_placed {
            push_cursor_cell(
                &mut rows,
                &mut current,
                &mut paint_used,
                content_width,
                cursor,
            );
        }
        if paint {
            rows.push(VisualRow { cells: current });
        }
        let painted_rows = if paint {
            rows.len()
        } else {
            paint_row + 1 + usize::from(!cursor_placed && paint_used >= content_width)
        };
        Self {
            rows,
            row_ranges,
            navigation,
            cursor_position,
            painted_rows,
            end_painted_rows,
        }
    }

    pub(super) fn cursor_position(&self) -> (usize, usize) {
        self.cursor_position
    }

    pub(super) fn cursor_in_row(&self, row_index: usize, preferred_column: usize) -> usize {
        self.navigation
            .get(row_index)
            .and_then(|candidates| {
                candidates
                    .iter()
                    .min_by_key(|(_, column)| column.abs_diff(preferred_column))
            })
            .map_or(0, |(offset, _)| *offset)
    }
}

/// The cell the cursor has after the end of a line.
fn push_cursor_cell(
    rows: &mut Vec<VisualRow>,
    current: &mut Vec<LayoutCell>,
    used: &mut usize,
    content_width: usize,
    cursor: usize,
) {
    if *used >= content_width {
        rows.push(VisualRow {
            cells: std::mem::take(current),
        });
        *used = 0;
    }
    current.push(LayoutCell {
        start: cursor,
        end: cursor,
        text: String::new(),
        cursor: true,
        element: false,
    });
    *used += 1;
}

#[derive(Clone, Copy, Debug)]
pub(super) struct Viewport {
    pub(super) scroll: usize,
    pub(super) capacity: usize,
    pub(super) show_above: bool,
    pub(super) show_below: bool,
}

impl ComposerLayout {
    pub(super) fn viewport_for(total: usize, cursor: usize, budget: usize) -> Viewport {
        let budget = budget.max(1);
        if total <= budget {
            return Viewport {
                scroll: 0,
                capacity: total,
                show_above: false,
                show_below: false,
            };
        }
        if budget < 3 {
            return Viewport {
                scroll: cursor.saturating_sub(budget - 1).min(total - budget),
                capacity: budget,
                show_above: false,
                show_below: false,
            };
        }
        let single_indicator_capacity = budget - 1;
        let scroll = cursor
            .saturating_sub(single_indicator_capacity - 1)
            .min(total - single_indicator_capacity);
        if scroll == 0 {
            return Viewport {
                scroll: 0,
                capacity: single_indicator_capacity,
                show_above: false,
                show_below: true,
            };
        }
        if scroll >= total - single_indicator_capacity {
            return Viewport {
                scroll: total - single_indicator_capacity,
                capacity: single_indicator_capacity,
                show_above: true,
                show_below: false,
            };
        }
        let capacity = budget - 2;
        let scroll = cursor
            .saturating_sub(capacity.saturating_sub(1))
            .clamp(1, total - capacity - 1);
        Viewport {
            scroll,
            capacity,
            show_above: true,
            show_below: true,
        }
    }
}

fn is_line_break(grapheme: &str) -> bool {
    grapheme == "\n" || grapheme == "\r" || grapheme == "\r\n"
}

fn layout_width(grapheme: &str, column: usize, row: usize, labels: &Labels) -> usize {
    if let Some(label) = labels.of(grapheme, row) {
        return crate::terminal::frontend::styled::display_width(&label);
    }
    if grapheme == "\t" {
        return 4 - (column % 4);
    }
    if grapheme.chars().any(char::is_control) {
        return crate::terminal::frontend::styled::display_width(grapheme);
    }
    unicode_width::UnicodeWidthStr::width(grapheme)
}

fn paint_width(grapheme: &str, column: usize, row: usize, labels: &Labels) -> usize {
    if let Some(label) = labels.of(grapheme, row) {
        return crate::terminal::frontend::styled::display_width(&label);
    }
    if grapheme == "\t" {
        return 4 - (column % 4);
    }
    if grapheme.chars().any(char::is_control) {
        let sanitized: String = grapheme
            .chars()
            .map(|ch| if ch.is_control() { ' ' } else { ch })
            .collect();
        return crate::terminal::frontend::styled::display_width(&sanitized);
    }
    crate::terminal::frontend::styled::display_width(grapheme)
}

fn layout_grapheme(grapheme: &str, column: usize, row: usize, labels: &Labels) -> (String, usize) {
    if let Some(label) = labels.of(grapheme, row) {
        let width = crate::terminal::frontend::styled::display_width(&label);
        return (label, width);
    }
    if grapheme == "\t" {
        let width = 4 - (column % 4);
        return (" ".repeat(width), width);
    }
    let sanitized: String = grapheme
        .chars()
        .map(|ch| if ch.is_control() { ' ' } else { ch })
        .collect();
    let width = crate::terminal::frontend::styled::display_width(&sanitized);
    (sanitized, width)
}
