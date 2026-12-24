//! Viewer layout and navigation regressions: the header stays pinned,
//! scroll is clamped on redraw/resize, and PgUp/PgDn scroll the current
//! page by its visible rows before moving between record pages.

use mote::contracts::{Entry, Page, Record};
use mote::terminal::{Effect, InputEvent, PageToken, TerminalCore};

fn user(pos: u64, text: &str) -> Record {
    Record {
        pos,
        entry: Entry::User(text.to_string()),
    }
}

fn numbered_rows(count: usize) -> String {
    (1..=count)
        .map(|row| format!("row{row:02}"))
        .collect::<Vec<_>>()
        .join("\n")
}

fn page_token(effects: &[Effect]) -> Option<PageToken> {
    effects.iter().find_map(|effect| match effect {
        Effect::Page(token) => Some(token.clone()),
        _ => None,
    })
}

fn opened_viewer(width: u16, height: u16) -> (TerminalCore, PageToken) {
    let mut core = TerminalCore::new(width, height);
    let effects = core.on_input(InputEvent::OpenViewer);
    let token = page_token(&effects).expect("viewer requests its first page");
    (core, token)
}

#[test]
fn viewer_scrolls_within_page_then_advances_and_previous_page_opens_at_bottom() {
    let (mut core, first_token) = opened_viewer(120, 6);
    let first_page = Page {
        records: vec![user(1, &numbered_rows(30))],
        next: Some(3),
    };
    let _ = core.on_page(first_token, Ok(first_page));
    assert_eq!(core.viewer().unwrap().scroll, 0);
    let frame = core.viewer_lines();
    assert_eq!(frame.len(), 6, "header plus five content rows: {frame:?}");
    assert!(frame[0].contains("[viewer #1]"), "{frame:?}");
    assert!(frame.iter().any(|line| line.contains("row01")), "{frame:?}");

    // PgDn scrolls the visible rows (5) within the page without
    // requesting the next record page while more rows remain.
    let mut scrolls = Vec::new();
    for _ in 0..5 {
        let effects = core.on_input(InputEvent::PageDown);
        assert!(
            page_token(&effects).is_none(),
            "still scrolling within page"
        );
        scrolls.push(core.viewer().unwrap().scroll);
        let frame = core.viewer_lines();
        assert_eq!(frame.len(), 6);
        assert!(
            frame[0].contains("[viewer #1]"),
            "header stays pinned: {frame:?}"
        );
    }
    assert_eq!(scrolls, [5, 10, 15, 20, 25]);

    // At the bottom, the next PgDn changes record pages.
    let effects = core.on_input(InputEvent::PageDown);
    let next = page_token(&effects).expect("next record page requested");
    assert_eq!(next.cursor, 3);
    assert_eq!(core.viewer().unwrap().page_stack, [1]);

    let _ = core.on_page(
        next,
        Ok(Page {
            records: vec![user(3, &numbered_rows(10))],
            next: None,
        }),
    );
    assert_eq!(core.viewer().unwrap().scroll, 0);

    // PgUp at the top asks for the previous page and shows its bottom.
    let effects = core.on_input(InputEvent::PageUp);
    let previous = page_token(&effects).expect("previous record page requested");
    assert_eq!(previous.cursor, 1);
    let _ = core.on_page(
        previous,
        Ok(Page {
            records: vec![user(1, &numbered_rows(30))],
            next: None,
        }),
    );
    assert_eq!(core.viewer().unwrap().scroll, 25);
    let frame = core.viewer_lines();
    assert!(frame[0].contains("[viewer #1]"), "{frame:?}");
    assert!(frame.iter().any(|line| line.contains("row30")), "{frame:?}");
    assert!(
        !frame.iter().any(|line| line.contains("row01")),
        "{frame:?}"
    );

    // PgUp now scrolls back within the page before changing pages.
    let effects = core.on_input(InputEvent::PageUp);
    assert!(page_token(&effects).is_none());
    assert_eq!(core.viewer().unwrap().scroll, 20);
    assert!(core.viewer_lines()[0].contains("[viewer #1]"));
}

#[test]
fn viewer_pending_pagedown_before_initial_page_reply_is_preserved() {
    let (mut core, first_token) = opened_viewer(80, 6);
    let effects = core.on_input(InputEvent::PageDown);
    assert!(page_token(&effects).is_none());
    assert!(core.viewer().unwrap().loading);

    let effects = core.on_page(
        first_token,
        Ok(Page {
            records: vec![user(1, &numbered_rows(4))],
            next: Some(3),
        }),
    );
    let next = page_token(&effects).expect("pending PgDn advances after first page");
    assert_eq!(next.cursor, 3);
    assert_eq!(core.viewer().unwrap().page_stack, [1]);
    assert!(core.viewer().unwrap().loading);
}

#[test]
fn viewer_resize_clamps_scroll_pins_header_and_never_blanks() {
    let (mut core, token) = opened_viewer(120, 4);
    let _ = core.on_page(
        token,
        Ok(Page {
            records: vec![user(1, &numbered_rows(10))],
            next: Some(3),
        }),
    );
    // Height 4, header 1 row, viewport 3, content 10 rows -> max scroll 7.
    for _ in 0..3 {
        let effects = core.on_input(InputEvent::PageDown);
        assert!(page_token(&effects).is_none());
    }
    assert_eq!(core.viewer().unwrap().scroll, 7);
    assert!(core.viewer_lines()[0].contains("[viewer #1]"));

    // A taller resize makes the page fit: scroll clamps to 0 on redraw.
    let effects = core.on_input(InputEvent::Resize {
        width: 120,
        height: 20,
    });
    assert!(effects.iter().any(|effect| matches!(
        effect,
        Effect::Resize {
            width: 120,
            height: 20
        }
    )));
    assert_eq!(core.viewer().unwrap().scroll, 0);
    let frame = core.viewer_lines();
    assert_eq!(frame.len(), 11, "{frame:?}");
    assert!(frame[0].contains("[viewer #1]"));
    assert!(frame.iter().any(|line| line.contains("row10")));

    // A one-row terminal still renders the header, never a blank frame.
    let _ = core.on_input(InputEvent::Resize {
        width: 120,
        height: 1,
    });
    let frame = core.viewer_lines();
    assert_eq!(frame.len(), 1);
    assert!(frame[0].contains("[viewer #1]"), "{frame:?}");
}

fn actual_rows(count: usize) -> Vec<mote::terminal::StyledLine> {
    use mote::terminal::{Span, StyledLine, Token, tokens};
    (1..=count)
        .map(|row| {
            StyledLine::new(vec![Span::new(
                format!("actual{row:02}"),
                Token::new(tokens::TEXT_PRIMARY),
            )])
        })
        .collect()
}

fn frame_text(lines: &[mote::terminal::StyledLine]) -> Vec<String> {
    lines.iter().map(|line| line.plain_text()).collect()
}

#[test]
fn drawn_longer_viewer_body_controls_scroll_before_next_page() {
    let (mut core, token) = opened_viewer(120, 6);
    let _ = core.on_page(
        token,
        Ok(Page {
            records: vec![user(1, "short default body")],
            next: Some(3),
        }),
    );
    let body = actual_rows(30);
    let frame = frame_text(&core.viewer_frame_styled(&body));
    assert!(frame[0].contains("[viewer #1]"), "{frame:?}");
    assert!(frame.iter().any(|line| line.contains("actual01")));

    // The default body is one row, but the drawn 30-row page has a
    // 25-row scroll range with five visible rows below the header.
    for step in 1..=5 {
        let effects = core.on_input(InputEvent::PageDown);
        assert!(
            page_token(&effects).is_none(),
            "still scrolling the actual page at step {step}"
        );
        assert_eq!(core.viewer().unwrap().scroll, step * 5);
        let frame = frame_text(&core.viewer_frame_styled(&body));
        assert_eq!(frame.len(), 6);
        assert!(frame[0].contains("[viewer #1]"), "{frame:?}");
        let first = step * 5 + 1;
        let last = step * 5 + 5;
        assert!(
            frame
                .iter()
                .any(|line| line.contains(&format!("actual{first:02}")))
        );
        assert!(
            frame
                .iter()
                .any(|line| line.contains(&format!("actual{last:02}")))
        );
    }

    let effects = core.on_input(InputEvent::PageDown);
    assert_eq!(
        page_token(&effects).expect("bottom advances page").cursor,
        3
    );
}

#[test]
fn drawn_shorter_viewer_body_advances_page_without_scrolling_default() {
    let (mut core, token) = opened_viewer(120, 6);
    let _ = core.on_page(
        token,
        Ok(Page {
            records: vec![user(1, &numbered_rows(30))],
            next: Some(3),
        }),
    );
    let body = actual_rows(2);
    let frame = frame_text(&core.viewer_frame_styled(&body));
    assert_eq!(frame.len(), 3, "header plus two actual rows: {frame:?}");
    assert!(frame[0].contains("[viewer #1]"));
    assert!(frame.iter().any(|line| line.contains("actual02")));

    let effects = core.on_input(InputEvent::PageDown);
    let next = page_token(&effects).expect("a short actual page is already at its bottom");
    assert_eq!(next.cursor, 3);
}

#[test]
fn drawn_previous_viewer_page_opens_at_actual_bottom() {
    let (mut core, token) = opened_viewer(120, 6);
    let _ = core.on_page(
        token,
        Ok(Page {
            records: vec![user(1, "short default first page")],
            next: Some(3),
        }),
    );
    let long_body = actual_rows(30);
    let _ = core.viewer_frame_styled(&long_body);
    for _ in 0..5 {
        assert!(page_token(&core.on_input(InputEvent::PageDown)).is_none());
    }
    let next = page_token(&core.on_input(InputEvent::PageDown)).expect("next page");
    assert_eq!(next.cursor, 3);
    let _ = core.on_page(
        next,
        Ok(Page {
            records: vec![user(3, "short default second page")],
            next: None,
        }),
    );
    let second_body = actual_rows(2);
    let _ = core.viewer_frame_styled(&second_body);

    let previous = page_token(&core.on_input(InputEvent::PageUp)).expect("previous page");
    assert_eq!(previous.cursor, 1);
    let _ = core.on_page(
        previous,
        Ok(Page {
            records: vec![user(1, "short default first page")],
            next: None,
        }),
    );
    // The first page's default record is one row, but its drawn body is
    // thirty rows; revealing the previous page must use that body.
    let frame = frame_text(&core.viewer_frame_styled(&long_body));
    assert_eq!(core.viewer().unwrap().scroll, 25);
    assert!(frame[0].contains("[viewer #1]"), "{frame:?}");
    assert!(
        frame.iter().any(|line| line.contains("actual30")),
        "{frame:?}"
    );
    assert!(
        !frame.iter().any(|line| line.contains("actual01")),
        "{frame:?}"
    );
}

#[test]
fn viewer_search_uses_rendered_current_page_and_escape_only_cancels_entry() {
    use mote::terminal::frontend::input::{PointerInput, PointerKind};
    let (mut core, token) = opened_viewer(120, 6);
    let _ = core.on_page(
        token,
        Ok(Page {
            records: vec![user(1, "source")],
            next: Some(3),
        }),
    );
    let body = actual_rows(8);
    let _ = core.viewer_frame_styled(&body);

    let _ = core.on_input(InputEvent::Char('/'));
    let _ = core.on_input(InputEvent::Pointer(PointerInput {
        column: 1,
        row: 2,
        kind: PointerKind::ScrollDown,
    }));
    assert_eq!(
        core.viewer().unwrap().scroll,
        3,
        "wheel remains active during search entry"
    );
    for ch in "actual06".chars() {
        let _ = core.on_input(InputEvent::Char(ch));
    }
    let frame = core.viewer_lines().join("\\n");
    assert!(
        frame.contains("page-local") && frame.contains("search: actual06"),
        "{frame}"
    );
    let _ = core.on_input(InputEvent::Escape);
    assert!(
        core.viewer().is_some(),
        "Esc cancels entry without closing viewer"
    );
    assert!(
        !core
            .viewer_lines()
            .join("\\n")
            .contains("page-local search: actual06")
    );

    let _ = core.on_input(InputEvent::Char('/'));
    for ch in "actual06".chars() {
        let _ = core.on_input(InputEvent::Char(ch));
    }
    let _ = core.on_input(InputEvent::Enter);
    assert_eq!(core.viewer().unwrap().scroll, 5);
    assert!(core.viewer_lines().join(" ").contains("page-local"));
    let _ = core.on_input(InputEvent::Char('n'));
    assert_eq!(
        core.viewer().unwrap().scroll,
        5,
        "single match wraps to itself"
    );
    let _ = core.on_input(InputEvent::Char('j'));
    assert_eq!(
        core.viewer().unwrap().scroll,
        6,
        "search does not pin scroll"
    );

    let resized = core.on_input(InputEvent::Resize {
        width: 120,
        height: 8,
    });
    assert!(
        resized
            .iter()
            .any(|effect| matches!(effect, Effect::Resize { height: 8, .. }))
    );
    let _ = core.on_input(InputEvent::Char('/'));
    let effects = core.on_input(InputEvent::InterruptKey);
    assert!(
        effects
            .iter()
            .any(|effect| matches!(effect, Effect::ExitViewer))
    );
    assert!(core.viewer().is_none(), "Ctrl-C closes during search entry");
}

#[test]
fn plain_viewer_search_updates_on_page_change_and_empty_query_clears_matches() {
    let (mut core, token) = opened_viewer(120, 6);
    let _ = core.on_page(
        token,
        Ok(Page {
            records: vec![user(1, &numbered_rows(20))],
            next: Some(3),
        }),
    );

    let _ = core.on_input(InputEvent::Char('/'));
    for ch in "row20".chars() {
        let _ = core.on_input(InputEvent::Char(ch));
    }
    let _ = core.on_input(InputEvent::Enter);
    let initial_frame = core.viewer_lines().join(" ");
    assert!(
        initial_frame.contains("page-local") && initial_frame.contains("/row20/ (1/1)"),
        "{initial_frame}"
    );
    let next = page_token(&core.on_input(InputEvent::PageDown)).expect("next page");
    let changed_page = (1..=20)
        .map(|row| format!("alt{row:02}"))
        .chain(["different".to_string()])
        .collect::<Vec<_>>()
        .join("\\n");
    let _ = core.on_page(
        next,
        Ok(Page {
            records: vec![user(3, &changed_page)],
            next: None,
        }),
    );
    let frame = core.viewer_lines().join(" ");
    assert!(
        frame.contains("page-local") && frame.contains("/row20/ (0/0)"),
        "{frame}"
    );

    let _ = core.on_input(InputEvent::Char('/'));
    for ch in "different".chars() {
        let _ = core.on_input(InputEvent::Char(ch));
    }
    let _ = core.on_input(InputEvent::Enter);
    let _ = core.on_input(InputEvent::Char('j'));
    let _ = core.on_input(InputEvent::Char('/'));
    let _ = core.on_input(InputEvent::Enter);
    let before_next = core.viewer().unwrap().scroll;
    let _ = core.on_input(InputEvent::Char('n'));
    assert_eq!(core.viewer().unwrap().scroll, before_next);
    assert!(!core.viewer_lines().join(" ").contains("page-local /"));
}

#[test]
fn viewer_wheel_home_end_and_raw_toggle_are_viewer_local() {
    use mote::terminal::frontend::input::{PointerInput, PointerKind};
    let (mut core, token) = opened_viewer(120, 6);
    let _ = core.on_page(
        token,
        Ok(Page {
            records: vec![user(1, "source")],
            next: None,
        }),
    );
    let body = actual_rows(20);
    let _ = core.viewer_frame_styled(&body);
    let _ = core.on_input(InputEvent::Pointer(PointerInput {
        column: 1,
        row: 2,
        kind: PointerKind::ScrollDown,
    }));
    assert_eq!(core.viewer().unwrap().scroll, 3);
    let _ = core.on_input(InputEvent::Char('v'));
    assert!(core.viewer().unwrap().raw);
    assert!(core.viewer_lines().join(" ").contains("v raw"));
    let _ = core.on_input(InputEvent::End);
    assert_eq!(core.viewer().unwrap().scroll, 15);
    let _ = core.on_input(InputEvent::Home);
    assert_eq!(core.viewer().unwrap().scroll, 0);
    let _ = core.on_input(InputEvent::Char('v'));
    assert!(!core.viewer().unwrap().raw);
    assert!(core.viewer_lines().join(" ").contains("v custom"));
}

#[test]
fn drawn_viewer_body_is_reclamped_on_height_resize() {
    let (mut core, token) = opened_viewer(120, 6);
    let _ = core.on_page(
        token,
        Ok(Page {
            records: vec![user(1, "short default body")],
            next: Some(3),
        }),
    );
    let body = actual_rows(40);
    let _ = core.viewer_frame_styled(&body);
    for _ in 0..7 {
        assert!(page_token(&core.on_input(InputEvent::PageDown)).is_none());
    }
    assert_eq!(core.viewer().unwrap().scroll, 35);

    let effects = core.on_input(InputEvent::Resize {
        width: 120,
        height: 20,
    });
    assert!(effects.iter().any(|effect| matches!(
        effect,
        Effect::Resize {
            width: 120,
            height: 20
        }
    )));
    // Header is one row, so viewport 19 and max scroll 40 - 19 = 21.
    assert_eq!(core.viewer().unwrap().scroll, 21);
    let frame = frame_text(&core.viewer_frame_styled(&body));
    assert_eq!(frame.len(), 20);
    assert!(frame[0].contains("[viewer #1]"), "{frame:?}");
    assert!(
        frame.iter().any(|line| line.contains("actual22")),
        "{frame:?}"
    );
    assert!(
        frame.iter().any(|line| line.contains("actual40")),
        "{frame:?}"
    );
    assert!(
        !frame.iter().any(|line| line.contains("actual01")),
        "{frame:?}"
    );
}
