//! Every tool of a plugin in this repository, drawn by the native look and by
//! each preset, while it runs, when it worked and when it failed.

use std::sync::Arc;

use mote::contracts::{Call, CallActivity, CallState, Entry, Outcome, Record, Reply, Status};
use mote::extensions::assets::BundledSources;
use mote::extensions::host::{self, Loaded};
use mote::terminal::frontend::views::ToolGroupTracker;
use serde_json::{Value, json};

const LOOKS: [&str; 4] = ["native", "codex", "claude-code", "quiet"];

async fn look(name: &str) -> Arc<Loaded> {
    let dir = tempfile::tempdir().unwrap();
    let init = dir.path().join("init.lua");
    let preset = match name {
        "native" => String::new(),
        name => format!(", 'mote.tools', {{ 'mote.ui.presets', opts = {{ preset = '{name}' }} }}"),
    };
    let source = format!(
        "return {{ {{ dir = {:?}, plugins = {{ 'mote.processes', 'mote.infinite-context', 'mote.subagents', 'mote.todo', 'mote.ask', 'mote.web-search'{preset} }} }} }}",
        env!("CARGO_MANIFEST_DIR")
    );
    std::fs::write(&init, source).unwrap();
    let specs = BundledSources::embedded_only().specs_for(&["bundled.theme.default-dark"]);
    let loaded = host::load_with_home(Some(&init), specs, None)
        .await
        .unwrap();
    assert!(
        loaded.live_diagnostics().is_empty(),
        "{:?}",
        loaded.live_diagnostics()
    );
    Arc::new(loaded)
}

#[tokio::test]
async fn every_tool_tells_the_model_what_it_does() {
    let loaded = look("native").await;
    let tools = loaded.tool_definitions();
    assert!(tools.len() > 5);
    for tool in tools {
        assert!(!tool.description.is_empty(), "{}", tool.name);
    }
}

/// The rows of one group. A call without a result is still running.
async fn draw(
    loaded: &Loaded,
    width: usize,
    expanded: bool,
    calls: &[(&str, Value, Option<(Status, &str)>)],
) -> String {
    let mut tracker = ToolGroupTracker::new(width);
    tracker.set_expanded(expanded);
    let mut made = Vec::new();
    for (index, (name, args, _)) in calls.iter().enumerate() {
        let id = format!("c{index}");
        tracker.on_call(CallActivity {
            id: id.clone(),
            name: name.to_string(),
            parent: None,
            state: CallState::Accepted,
            preview: None,
            outcome: None,
        });
        made.push(Call {
            id,
            name: name.to_string(),
            args: args.to_string(),
        });
    }
    tracker.feed_record(&Record {
        pos: 1,
        entry: Entry::Assistant(Reply {
            thinking: String::new(),
            sources: Vec::new(),
            effort: None,
            replay: None,
            text: String::new(),
            calls: made,
            usage: None,
            metadata: None,
        }),
    });
    for (index, (_, _, result)) in calls.iter().enumerate() {
        if let Some((status, output)) = result {
            tracker.feed_record(&Record {
                pos: index as u64 + 2,
                entry: Entry::Tool(Outcome::new(format!("c{index}"), status.clone(), *output)),
            });
        }
    }
    let rows = tracker.drain_live_rows_styled(loaded).await;
    let rows: Vec<String> = rows
        .iter()
        .map(|row| row.plain_text().trim_end().to_string())
        .collect();
    assert!(
        loaded.live_diagnostics().is_empty(),
        "{:?}",
        loaded.live_diagnostics()
    );
    for row in &rows {
        let wide = unicode_width::UnicodeWidthStr::width(row.as_str());
        assert!(wide <= width, "{wide} columns in {width}: {row}");
    }
    rows.join("\n")
}

type Case = (&'static str, Value, Option<(Status, &'static str)>);

fn one_question() -> Value {
    let options = json!([{"label": "In memory"}, {"label": "On disk"}]);
    json!({"questions": [{"question": "Which cache?", "name": "Cache", "options": options}]})
}

fn cases() -> Vec<Case> {
    let ok = |text| Some((Status::Succeeded, text));
    let failed = |text| Some((Status::Failed, text));
    let start = json!({"action": "start", "name": "web", "command": "npm run dev"});
    let review = json!({"action": "start", "agent": "reviewer", "task": "Check it", "title": "Check the diff"});
    let mut waiting = review.clone();
    waiting["wait"] = json!(true);
    vec![
        ("process", start.clone(), None),
        (
            "process",
            start.clone(),
            ok("Process web (p1): running, pid 7.\nOutput:\nlistening on 80"),
        ),
        (
            "process",
            start,
            failed("Process web (p1): failed with exit code 1, pid 7.\nOutput:\nport in use"),
        ),
        (
            "process",
            json!({"action": "stop", "id": "p1"}),
            ok("Process web (p1): stopped."),
        ),
        (
            "process",
            json!({"action": "watch", "id": "p1", "watch": ["ready"]}),
            ok("Watching process web (p1) for 1 texts."),
        ),
        (
            "process",
            json!({"action": "write", "id": "p1", "text": "y\n"}),
            ok("Sent to process web (p1)."),
        ),
        (
            "process",
            json!({"action": "output", "id": "p9"}),
            failed("there is no process p9; use the list action"),
        ),
        (
            "process",
            json!({"action": "list"}),
            ok("p1  web  running, 4s  npm run dev"),
        ),
        ("agent", waiting.clone(), None),
        (
            "agent",
            waiting,
            ok("Agent reviewer (a1) finished after 9s: Check the diff\n\nOne bug in web.rs"),
        ),
        (
            "agent",
            review.clone(),
            ok("Agent reviewer (a1) started: Check the diff\nYou get a message with its answer."),
        ),
        (
            "agent",
            review,
            failed("there is no agent reviewer; there is: general"),
        ),
        (
            "agent",
            json!({"action": "message", "id": "a1", "text": "also web.rs"}),
            ok("Agent reviewer (a1) reads this at its next step."),
        ),
        (
            "agent",
            json!({"action": "output", "id": "a1"}),
            ok("Agent reviewer (a1): finished, 9s, Check the diff\nAnswer:\nOne bug in web.rs"),
        ),
        (
            "agent",
            json!({"action": "stop", "id": "a1"}),
            ok("Agent reviewer (a1): stopped."),
        ),
        (
            "agent",
            json!({"action": "list"}),
            ok("a1  reviewer  running, 4s  Check the diff"),
        ),
        (
            "infinite_context_compress",
            json!({"ranges": [{"first": 1, "last": 9, "topic": "retry fix", "summary": "s"}]}),
            None,
        ),
        (
            "infinite_context_compress",
            json!({"ranges": [{"first": 1, "last": 9, "topic": "retry fix", "summary": "s"}]}),
            ok("Compressed blocks:\nb1 [1–9] retry fix"),
        ),
        (
            "infinite_context_compress",
            json!({"ranges": [{"first": 1, "last": 9, "topic": "retry fix", "summary": "s"}]}),
            ok("Compression failed: overlaps b1"),
        ),
        (
            "infinite_context_recall",
            json!({"block_id": "b1"}),
            ok("Evidence page offset=0; items=1; total_items=3\nposition 1 (user): hi"),
        ),
        (
            "infinite_context_search",
            json!({"query": "retry"}),
            ok("Search results:\nposition 4, block b1\nretry twice"),
        ),
        (
            "infinite_context_status",
            json!({}),
            ok("Infinite context status: scope=uncompressed; view=ranges\nBudget: a\nb\nc"),
        ),
        (
            "infinite_context_cache",
            json!({}),
            ok(
                "Cache report: partial=false input=10 cached=9 output=1 hit_pct=90.0 new=1 repay=0 unknown=0\nx",
            ),
        ),
        ("todo", json!({"done": [1], "start": [2]}), None),
        (
            "todo",
            json!({"done": [1], "start": [2]}),
            ok("1 of 3 done\n1  done  Read the parser\n2  now   Write tests\n3  open  Update docs"),
        ),
        (
            "todo",
            json!({"add": ["Write tests", "Update docs"]}),
            ok("0 of 2 done\n1  open  Write tests\n2  open  Update docs"),
        ),
        (
            "todo",
            json!({"start": [1]}),
            ok("0 of 2 done\n1  now   Write tests\n2  open  Update docs"),
        ),
        (
            "todo",
            json!({"remove": [2]}),
            ok("0 of 1 done\n1  now   Write tests"),
        ),
        ("todo", json!({}), ok("0 of 1 done\n1  now   Write tests")),
        (
            "todo",
            json!({"done": [9]}),
            failed("there is no todo 9; call todo without arguments to see them"),
        ),
        ("ask", one_question(), None),
        ("ask", one_question(), ok("Cache: In memory")),
        (
            "ask",
            one_question(),
            ok(
                "The user closed the question without an answer. Go on if you can do so safely, or ask in your reply.",
            ),
        ),
        (
            "ask",
            json!({"questions": [
                {"question": "Where to?", "name": "Place"}, {"question": "When?", "name": "Time"},
            ]}),
            ok("Place: Rome\nTime: May; June"),
        ),
        (
            "ask",
            one_question(),
            failed("nobody is at the terminal to answer"),
        ),
        ("web_search", json!({"query": "newest Rust"}), None),
        (
            "web_search",
            json!({"query": "newest Rust"}),
            ok("It is 1.99.\n\nSources:\n1. Notes: https://a.example/\n2. https://b.example/"),
        ),
        (
            "web_search",
            json!({"query": "newest Rust"}),
            failed("no search"),
        ),
    ]
}

/// Each case alone, as one text per look.
async fn all(loaded: &Loaded, width: usize) -> String {
    let mut out = Vec::new();
    for case in cases() {
        out.push(draw(loaded, width, false, std::slice::from_ref(&case)).await);
    }
    out.join("\n")
}

fn assert_rows(shown: &str, expected: &[&str]) {
    for row in expected {
        assert!(
            shown.lines().any(|line| line.trim_end() == *row),
            "no row {row:?} in\n{shown}"
        );
    }
}

#[tokio::test]
async fn the_native_look_uses_the_tools_words() {
    let shown = all(&*look("native").await, 100).await;
    assert_rows(
        &shown,
        &[
            " · starting web · npm run dev",
            " • started web · npm run dev",
            "   listening on 80",
            " × could not start web · npm run dev",
            "   port in use",
            " • stopped web",
            " • watching web · \"ready\"",
            " • wrote to web · \"y\"",
            " × could not read output of p9",
            " • listed 1 process",
            " · asking reviewer · Check the diff",
            " • asked reviewer · Check the diff",
            "   One bug in web.rs",
            " • started reviewer · Check the diff",
            " × could not start reviewer · Check the diff",
            " • told reviewer · also web.rs",
            " • read output of reviewer",
            " • stopped reviewer",
            " • listed 1 agent",
            " · folding 1 range · retry fix",
            " • folded 1 range · retry fix",
            " • could not fold 1 range · retry fix",
            "   Compression failed: overlaps b1",
            " • recalled block b1 · 1 of 3 items",
            " • searched infinite-context for retry · 1 match",
            " • checked infinite-context",
            " • checked the infinite-context cache · 90% cached",
            " · updating todos",
            " • finished Read the parser · now Write tests",
            " • added 2 todos",
            "   Update docs",
            " • started Write tests · 0 of 2 done",
            " • removed 1 todo · 0 of 1 done",
            " • read todos · 0 of 1 done",
            " × could not update todos",
            " · asking Which cache?",
            " • asked Which cache? · In memory",
            " • asked Which cache? · no answer",
            " • asked 2 questions · Place: Rome, Time: May; June",
            " × could not ask Which cache?",
            " · searching the web for newest Rust",
            " • searched the web for newest Rust · 2 sources",
            " × could not search the web for newest Rust",
        ],
    );
}

#[tokio::test]
async fn codex_uses_the_tools_words() {
    let shown = all(&*look("codex").await, 100).await;
    assert_rows(
        &shown,
        &[
            "• Starting web (npm run dev)",
            "• Started web (npm run dev)",
            "  └ listening on 80",
            "• Could not start web (npm run dev)",
            "    port in use",
            "• Stopped web",
            "• Watching web (\"ready\")",
            "• Could not read output of p9",
            "• Listed 1 process",
            "• Asked reviewer (Check the diff)",
            "  └ One bug in web.rs",
            "• Started reviewer (Check the diff)",
            "• Told reviewer (also web.rs)",
            "• Folding 1 range (retry fix)",
            "• Could not fold 1 range (retry fix)",
            "  └ Compression failed: overlaps b1",
            "• Recalled block b1 (1 of 3 items)",
            "• Searched infinite-context for retry (1 match)",
            "• Checked the infinite-context cache (90% cached)",
            "• Finished Read the parser (now Write tests)",
            "• Added 2 todos",
            "• Asked Which cache? (In memory)",
            "• Asked 2 questions (Place: Rome, Time: May; June)",
            "• Searched the web for newest Rust (2 sources)",
            "• Could not update todos",
        ],
    );
    assert!(!shown.contains("Called"), "{shown}");
}

#[tokio::test]
async fn claude_code_names_the_tool_and_says_what_it_did_below() {
    let shown = all(&*look("claude-code").await, 100).await;
    assert_rows(
        &shown,
        &[
            "⏺ Process(web)",
            "  ⎿  Starting web…",
            "  ⎿  Started web (npm run dev)",
            "     listening on 80",
            "  ⎿  Could not start web (npm run dev)",
            "     port in use",
            "  ⎿  Wrote to web (\"y\")",
            "  ⎿  Listed 1 process",
            "⏺ Agent(reviewer)",
            "  ⎿  Asking reviewer…",
            "  ⎿  Asked reviewer (Check the diff)",
            "     One bug in web.rs",
            "  ⎿  Listed 1 agent",
            "⏺ Infinite-context(1 range)",
            "  ⎿  Folding 1 range…",
            "  ⎿  Folded 1 range (retry fix)",
            "  ⎿  Searched infinite-context for retry (1 match)",
            "⏺ Infinite-context",
            "  ⎿  Checked the infinite-context cache (90% cached)",
            "⏺ Todo(Read the parser)",
            "  ⎿  Finished Read the parser (now Write tests)",
            "  ⎿  Added 2 todos",
            "⏺ Ask(Which cache?)",
            "  ⎿  Asked Which cache? (In memory)",
            "  ⎿  Asked 2 questions (Place: Rome, Time: May; June)",
            "  ⎿  Searched the web for newest Rust (2 sources)",
        ],
    );
}

#[tokio::test]
async fn quiet_keeps_one_row_per_call_and_groups_by_plugin() {
    let loaded = look("quiet").await;
    let shown = all(&loaded, 100).await;
    for text in [
        "starting web · npm run dev · 1 running",
        "started web · npm run dev",
        "could not start web · npm run dev",
        "wrote to web · \"y\"",
        "listed 1 process",
        "asked reviewer · Check the diff",
        "told reviewer · also web.rs",
        "folded 1 range · retry fix",
        "searched infinite-context for retry · 1 match",
        "checked infinite-context",
        "updating todos",
        "could not update todos",
        "asked Which cache? · In memory",
        "asked 2 questions · Place: Rome",
        "searched the web for newest Rust · 2 sources",
    ] {
        assert!(shown.contains(text), "no {text:?} in\n{shown}");
    }
    let together = draw(&loaded, 120, false, &cases()[1..]).await;
    let first = together.lines().next().unwrap();
    assert!(
        [
            "process 7",
            "agent 8",
            "infinite-context 7",
            "todo 2",
            "ask 5"
        ]
        .iter()
        .all(|count| first.contains(count)),
        "{together}"
    );
    assert!(
        first.contains("6 failed") && first.contains("5 running"),
        "{together}"
    );
}

/// `draw` checks that every row fits and that nothing is reported.
#[tokio::test]
async fn every_call_fits_and_names_its_subject_at_every_width() {
    for name in LOOKS {
        let loaded = look(name).await;
        for width in [20, 40, 100] {
            let shown = all(&loaded, width).await;
            for text in ["web", "infinite"] {
                let found = shown.to_lowercase().contains(text);
                assert!(found, "{name} at {width} lost {text}:\n{shown}");
            }
            draw(&loaded, width, false, &cases()[1..]).await;
        }
    }
}

#[tokio::test]
async fn expanded_calls_show_the_whole_recorded_output() {
    for name in LOOKS {
        let loaded = look(name).await;
        for case in cases() {
            let Some((_, output)) = &case.2 else { continue };
            let shown = draw(&loaded, 200, true, std::slice::from_ref(&case)).await;
            for line in output.lines() {
                assert!(shown.contains(line), "{name} lost {line:?}:\n{shown}");
            }
        }
    }
}

/// A shell command gives the group another path through the looks that have
/// their own full view of it.
#[tokio::test]
async fn a_described_call_reads_the_same_next_to_a_shell_command() {
    let shell = (
        "shell",
        json!({"command": "ls"}),
        Some((Status::Succeeded, "src\nexit 0")),
    );
    for name in LOOKS {
        let loaded = look(name).await;
        let calls = [shell.clone(), cases()[1].clone()];
        let shown = draw(&loaded, 100, true, &calls).await;
        assert!(
            shown.to_lowercase().contains("started web"),
            "{name}:\n{shown}"
        );
        for line in ["src", "running, pid 7", "listening on 80"] {
            assert!(shown.contains(line), "{name} lost {line:?}:\n{shown}");
        }
    }
}

/// How long one redraw takes. Prints; run with `--ignored --nocapture`.
#[tokio::test]
#[ignore = "a measurement, not a check"]
async fn cost_of_a_redraw() {
    for name in LOOKS {
        let loaded = look(name).await;
        let long = "x".repeat(100) + "\n";
        let output: &'static str = format!(
            "Process web (p1): running, pid 7.\nOutput:\n{}",
            long.repeat(150)
        )
        .leak();
        let args = json!({"action": "start", "name": "web", "command": "npm run dev"});
        for tool in ["process", "unknown"] {
            let calls: Vec<Case> = (0..10)
                .map(|_| (tool, args.clone(), Some((Status::Succeeded, output))))
                .collect();
            let mut times = Vec::new();
            for _ in 0..50 {
                let started = std::time::Instant::now();
                draw(&loaded, 100, false, &calls).await;
                times.push(started.elapsed());
            }
            crate::measure::times(&format!("redraw of 10 calls: {name}, {tool}"), &times);
        }
    }
}

#[tokio::test]
async fn an_interrupted_call_is_not_described_as_done() {
    for name in LOOKS {
        let loaded = look(name).await;
        let calls = [(
            "process",
            json!({"action": "start", "name": "web", "command": "npm run dev"}),
            Some((Status::Cancelled, "")),
        )];
        let shown = draw(&loaded, 100, false, &calls).await.to_lowercase();
        assert!(!shown.contains("started"), "{name}: {shown}");
        assert!(
            shown.contains("web") && shown.contains("npm run dev"),
            "{name}: {shown}"
        );
        assert_eq!(shown.matches("npm run dev").count(), 1, "{name}: {shown}");
        let says_so = shown.contains("cancelled") || shown.contains("interrupted");
        assert!(says_so, "{name}: {shown}");
    }
}
