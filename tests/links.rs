//! A span with a `url` is a hyperlink in the terminal: only that field makes
//! one, and it holds through helpers, wrapping and redraws.

use std::io::{self, Write};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use mote::clients::tui::Link;
use mote::clients::tui::{OutputSink, RatatuiSink, Span, StyledLine, wrap_styled_line};
use mote::extensions::host;
use mote::extensions::runtime::{CallbackKind, InvokeRequest};
use serde_json::{Value, json};

use crate::writer::SharedWriter;

const URL: &str = "https://example.com/pull/59";
const CLOSE: &str = "\x1b]8;;\x1b\\";

fn linked(text: &str, url: &str) -> Span {
    Span::plain(text).with_url(Link::try_from(url.to_string()).unwrap())
}

fn sink(writer: &SharedWriter) -> RatatuiSink<SharedWriter> {
    RatatuiSink::new_with_size(writer.clone(), 4, 40, 10).unwrap()
}

/// The bytes written since the last call.
fn written(writer: &SharedWriter) -> String {
    let text = String::from_utf8(writer.bytes()).unwrap();
    writer.clear();
    text
}

/// Each link written to `bytes`: its parameters, URL and the text inside it,
/// without the style codes. Every link has to end before the row does.
fn links(bytes: &str) -> Vec<(String, String, String)> {
    let mut found = Vec::new();
    let mut rest = bytes;
    while let Some(start) = rest.find("\x1b]8;id=") {
        let (params, after) = rest[start + 4..].split_once(';').unwrap();
        let (url, after) = after.split_once("\x1b\\").unwrap();
        let end = after.find("\x1b]8;").expect("the link is never closed");
        let inside = mote::clients::tui::ui_helpers::strip_ansi(&after[..end]);
        assert!(!inside.contains('\n'), "a link crosses rows: {inside:?}");
        found.push((params.to_string(), url.to_string(), inside));
        rest = &after[end..];
    }
    found
}

fn labels(bytes: &str) -> Vec<(String, String)> {
    let found = links(bytes).into_iter();
    found.map(|(_, url, text)| (url, text)).collect()
}

fn pair(url: &str, text: &str) -> (String, String) {
    (url.to_string(), text.to_string())
}

#[test]
fn committed_and_replayed_rows_link_the_label_and_nothing_else() {
    let writer = SharedWriter::default();
    let mut sink = sink(&writer);
    let line = StyledLine::new(vec![
        Span::plain("see "),
        linked("PR #59", URL),
        Span::plain(" now"),
    ]);

    sink.commit_styled(std::slice::from_ref(&line)).unwrap();
    let bytes = written(&writer);
    assert_eq!(labels(&bytes), [pair(URL, "PR #59")]);
    assert_eq!(bytes.matches(CLOSE).count(), 1, "{bytes:?}");

    sink.replace_styled(&[line]).unwrap();
    assert_eq!(labels(&written(&writer)), [pair(URL, "PR #59")]);
}

#[test]
fn a_wrapped_label_is_one_link_over_its_rows() {
    let writer = SharedWriter::default();
    let mut sink = sink(&writer);
    let line = StyledLine::new(vec![linked("the pull request for links", URL)]);

    let rows = wrap_styled_line(&line, 14);
    sink.commit_styled(&rows).unwrap();

    let found = links(&written(&writer));
    assert!(rows.len() > 1);
    assert_eq!(found.len(), rows.len(), "{found:?}");
    for (params, url, _) in &found {
        assert_eq!((params, url.as_str()), (&found[0].0, URL), "{found:?}");
    }
}

#[test]
fn a_redraw_writes_a_link_that_changed_under_the_same_text() {
    let writer = SharedWriter::default();
    let mut sink = sink(&writer);
    let row = |span: Span| [StyledLine::new(vec![Span::plain("run "), span])];
    let other = "https://example.com/2";

    sink.live_styled(&row(linked("log", URL))).unwrap();
    assert_eq!(labels(&written(&writer)), [pair(URL, "log")]);

    sink.live_styled(&row(linked("log", other))).unwrap();
    let bytes = written(&writer);
    assert_eq!(labels(&bytes), [pair(other, "log")]);
    assert!(
        !bytes.contains("run"),
        "only the link is redrawn: {bytes:?}"
    );

    sink.live_styled(&row(Span::plain("log"))).unwrap();
    let bytes = written(&writer);
    assert!(bytes.contains("log"), "drawn again without it: {bytes:?}");
    assert!(!bytes.contains("\x1b]8;id="), "{bytes:?}");
}

#[test]
fn a_cell_that_changes_beside_a_link_does_not_join_it() {
    let writer = SharedWriter::default();
    let mut sink = sink(&writer);
    let row = |count: &str| {
        [StyledLine::new(vec![
            linked("log", URL),
            Span::plain(count.to_string()),
        ])]
    };
    sink.live_styled(&row(" 1")).unwrap();
    written(&writer);

    sink.live_styled(&row(" 2")).unwrap();
    let bytes = written(&writer);
    assert!(bytes.contains('2'), "{bytes:?}");
    assert!(!bytes.contains("\x1b]8;id="), "{bytes:?}");
}

/// Fails the first write of `label`, a cell of a row, and takes everything else.
#[derive(Clone)]
struct FailOn {
    label: &'static str,
    failed: Arc<AtomicBool>,
    out: SharedWriter,
}

impl Write for FailOn {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        if bytes == self.label.as_bytes() && !self.failed.swap(true, Ordering::Relaxed) {
            return Err(io::Error::other("the terminal is gone"));
        }
        self.out.write(bytes)
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

#[test]
fn a_write_that_fails_inside_a_link_still_ends_it() {
    let out = SharedWriter::default();
    let writer = FailOn {
        label: "#",
        failed: Arc::default(),
        out: out.clone(),
    };
    let mut sink = RatatuiSink::new_with_size(writer, 4, 40, 10).unwrap();
    let row = [StyledLine::new(vec![linked("PR #59", URL)])];

    assert!(sink.commit_styled(&row).is_err());
    let _ = sink.finish();

    let bytes = written(&out);
    let opened = bytes.find("\x1b]8;id=").expect("the link was opened");
    assert!(bytes[opened..].contains(CLOSE), "{bytes:?}");
}

#[test]
fn an_escape_in_the_text_still_makes_no_link() {
    let writer = SharedWriter::default();
    let mut sink = sink(&writer);
    let text = format!("\x1b]8;;{URL}\x1b\\label{CLOSE}");

    sink.commit_styled(&[StyledLine::new(vec![Span::plain(text)])])
        .unwrap();

    let bytes = written(&writer);
    assert!(bytes.contains("label"), "{bytes:?}");
    assert!(!bytes.contains("\x1b]8;"), "{bytes:?}");
}

const PLUGIN: &str = r#"return { setup = function()
    local function span(url) return { text = "PR #59", token = "accent", url = url } end
    mote.extensions.export("helpers", function(url)
        local clipped = mote.ui.truncate_spans(span(url), 4)
        local padded = mote.ui.pad_spans(span(url), 10)
        local rows = mote.ui.split_span_lines({ span(url) })
        local laid = mote.ui.row({ prefix = { span(url) } }, 20)
        return { clipped[1].url, padded[1].url, rows[1][1].url, laid.spans[1].url }
    end)
    mote.extensions.export("refused", function(url)
        local ok, error = pcall(mote.ui.truncate_spans, span(url), 20)
        return { ok = ok, error = tostring(error) }
    end)
end }"#;

#[tokio::test]
async fn plugins_keep_a_url_through_the_helpers_and_a_bad_one_is_an_error() {
    let plugins = vec![("fixture.links".to_string(), PLUGIN.to_string())];
    let loaded = host::load_with_home(None, plugins, None).await.unwrap();
    let call = async |export: &str, url: Value| {
        let request = InvokeRequest::new(
            loaded.host.generation(),
            loaded.host.cancel_token(),
            "fixture.links",
            export,
            CallbackKind::Export,
            vec![url],
        );
        loaded.host.invoke(request).await.unwrap()
    };

    let kept = call("helpers", json!(URL)).await;
    assert_eq!(kept, json!([URL, URL, URL, URL]));

    for url in [json!("javascript:alert(1)"), json!(59)] {
        let refused = call("refused", url).await;
        assert_eq!(refused["ok"], json!(false), "{refused}");
        let error = refused["error"].as_str().unwrap();
        assert!(error.contains("url"), "{error}");
    }
}
