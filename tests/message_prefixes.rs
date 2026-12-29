//! While a reply streams, its blocks are committed one by one, and the gap
//! between two of them is written once, with prefixes of any shape.

use mote::contracts::{Entry, LiveEvent, Phase, Preview, Record, Reply, Snapshot};
use mote::terminal::frontend::render::MessagePrefixes;
use mote::terminal::frontend::styled::Span;
use mote::terminal::{Padding, StyledLine, TerminalCore, Token};

/// A prefix of one span.
fn prefix(text: &str, token: &str) -> StyledLine {
    StyledLine::new(vec![Span::new(text, Token::new(token))])
}

#[test]
fn a_painted_user_band_and_an_indent_keep_one_gap_while_streaming() {
    let user = vec![StyledLine {
        background: Some(Token::new("message.userBackground")),
        padding: Padding::new(1, 1, 1, 1),
        ..prefix("", "message.user")
    }];
    let assistant = vec![prefix(" ", "message.assistant")];
    let mut core = TerminalCore::new(40, 12);
    assert!(core.set_message_prefixes(MessagePrefixes {
        user,
        assistant,
        ..MessagePrefixes::default()
    }));
    let _ = core.on_attached(Snapshot {
        ended_undelivered: None,
        session: Some("default-spacing".to_string()),
        turn: None,
        phase: Phase::Idle,
        step: 0,
        attempt: 0,
        through: 0,
        confirmed_through: 0,
        pending_input: Vec::new(),
        partial_reply: String::new(),
        partial_thinking: String::new(),
        provisional_tool: None,
        calls: Vec::new(),
        effort: Default::default(),
    });
    let plain = |lines: &[StyledLine]| lines.iter().map(StyledLine::plain_text).collect::<Vec<_>>();

    let _ = core.on_live(LiveEvent::Accepted {
        turn: 0,
        record: Record {
            pos: 1,
            entry: Entry::User("hello".to_string()),
        },
    });
    let user = core.take_styled_commit().expect("user band committed");
    assert_eq!(plain(&user), ["", "hello", ""]);
    assert!(user.iter().all(|line| {
        line.background == Some(Token::new("message.userBackground"))
            && line.padding == Padding::new(0, 1, 0, 1)
    }));

    let _ = core.on_live(LiveEvent::Preview {
        turn: 1,
        step: 1,
        attempt: 1,
        preview: Preview::Text("First\n\nSecond".to_string()).into(),
    });
    let first = core.take_styled_commit().expect("first block committed");
    assert_eq!(plain(&first), ["", " First"]);
    let first_styled = core.take_styled_live().expect("open block previewed");
    let first_live = plain(&first_styled);
    assert!(
        first_live.contains(&" Second".to_string()),
        "{first_live:?}"
    );
    // Two unpainted blank rows in a row would repeat the separator. The
    // composer's tinted padding row is painted, so it does not count.
    let unpainted = |line: &StyledLine| line.plain_text().is_empty() && line.background.is_none();
    assert!(
        first_styled
            .windows(2)
            .all(|pair| !pair.iter().all(unpainted)),
        "streaming does not repeat the leading separator: {first_live:?}"
    );
    assert!(!first_live.iter().any(|line| line.contains("First")));

    let _ = core.on_live(LiveEvent::Preview {
        turn: 1,
        step: 1,
        attempt: 1,
        preview: Preview::Text("First\n\nSecond more\n\nThird".to_string()).into(),
    });
    let second = core.take_styled_commit().expect("second block committed");
    assert_eq!(plain(&second), ["", " Second more"]);
    let second_styled = core.take_styled_live().expect("next block previewed");
    let second_live = plain(&second_styled);
    assert!(
        second_live.contains(&" Third".to_string()),
        "{second_live:?}"
    );
    assert!(
        second_styled
            .windows(2)
            .all(|pair| !pair.iter().all(unpainted)),
        "streaming does not repeat a separator: {second_live:?}"
    );
    assert!(!second_live.iter().any(|line| line.contains("Second more")));

    let _ = core.on_live(LiveEvent::Accepted {
        turn: 1,
        record: Record {
            pos: 2,
            entry: Entry::Assistant(Reply {
                thinking: String::new(),
                sources: Vec::new(),
                effort: None,
                replay: None,
                usage: None,
                metadata: None,
                text: "First\n\nSecond more\n\nThird final".to_string(),
                calls: Vec::new(),
            }),
        },
    });
    let suffix = core
        .take_styled_commit()
        .expect("accepted suffix committed");
    assert_eq!(plain(&suffix), ["", " Third final"]);
    let mut emitted = plain(&first);
    emitted.extend(plain(&second));
    emitted.extend(plain(&suffix));
    assert_eq!(
        emitted,
        ["", " First", "", " Second more", "", " Third final"]
    );
    assert!(
        emitted
            .windows(2)
            .all(|pair| !pair.iter().all(String::is_empty)),
        "each gap is emitted exactly once: {emitted:?}"
    );
}
