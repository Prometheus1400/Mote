//! Indexing time and typing latency of `@` mentions over a generated tree, run
//! by hand. `experiments/08-file-mentions` has the command and the results.

use std::{
    path::Path,
    sync::Arc,
    time::{Duration, Instant},
};

use mote::{
    extensions::{assets::BundledSources, host},
    terminal::frontend::{core::TerminalCore, input::InputEvent, ui::UiBridge},
};

const WORDS: [&str; 16] = [
    "core", "view", "store", "model", "client", "index", "utils", "config", "session", "render",
    "parser", "token", "event", "query", "cache", "server",
];

fn generate(root: &Path, files: usize) {
    for index in 0..files {
        let directory = root.join(format!(
            "pkg{:02}/{}/{}",
            index % 40,
            WORDS[(index / 40) % 16],
            WORDS[(index / 640) % 16],
        ));
        if index < 40 * 16 * 16 {
            std::fs::create_dir_all(&directory).unwrap();
        }
        let name = format!(
            "{}_{}_{index:06}.rs",
            WORDS[index % 16],
            WORDS[(index / 7) % 16]
        );
        std::fs::File::create(directory.join(name)).unwrap();
    }
}

struct Terminal {
    core: TerminalCore,
    bridge: UiBridge,
}

impl Terminal {
    /// Time from the key to the menu being ready to draw.
    async fn key(&mut self, ch: char) -> Duration {
        let started = Instant::now();
        self.bridge
            .route_input(&mut self.core, &InputEvent::Char(ch))
            .await;
        started.elapsed()
    }

    fn state(&self) -> (usize, bool) {
        let rows = &self.core.composer().menu().suggestions;
        let indexing = rows
            .iter()
            .any(|row| row.detail.as_deref() == Some("still indexing…"));
        (rows.len(), indexing)
    }
}

fn summary(label: &str, mut times: Vec<Duration>) {
    times.sort();
    let at = |share: usize| times[(times.len() - 1) * share / 100].as_secs_f64() * 1e3;
    println!(
        "{label}: {} keys, median {:.1} ms, p95 {:.1} ms, max {:.1} ms",
        times.len(),
        at(50),
        at(95),
        at(100),
    );
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "benchmark: see experiments/08-file-mentions"]
async fn mention_latency_on_a_large_tree() {
    let files: usize = std::env::var("MOTE_BENCH_FILES")
        .ok()
        .and_then(|files| files.parse().ok())
        .unwrap_or(50_000);
    let tree = tempfile::tempdir().unwrap();
    let generating = Instant::now();
    generate(tree.path(), files);
    println!("{files} files generated in {:?}", generating.elapsed());

    let specs = BundledSources::embedded_only().specs_for(&["bundled.mentions"]);
    let loaded = Arc::new(host::load_with_home(None, specs, None).await.unwrap());
    loaded.set_session_directory(tree.path().to_path_buf());
    let mut terminal = Terminal {
        core: TerminalCore::new(100, 30),
        bridge: UiBridge::new(),
    };
    terminal
        .bridge
        .sync_host(Some(loaded.clone()), &mut terminal.core);

    // The first mention starts the walk. Keys typed during it are timed too.
    let started = Instant::now();
    let first = terminal.key('@').await;
    println!(
        "first key: {:.1} ms, {} rows",
        first.as_secs_f64() * 1e3,
        terminal.state().0
    );
    let mut rows_after = (terminal.state().0 > 0).then(|| started.elapsed());
    let mut walking = Vec::new();
    let query: Vec<char> = "sessionview".chars().collect();
    let mut typed = 0;
    while terminal.state().0 == 0 || terminal.state().1 {
        walking.push(terminal.key(query[typed % query.len()]).await);
        typed += 1;
        // Back to a bare `@`, so there is always something to match.
        terminal.core.composer_mut().load_draft("", 0);
        walking.push(terminal.key('@').await);
        tokio::time::sleep(Duration::from_millis(20)).await;
        terminal
            .bridge
            .refresh_late_suggestions(&mut terminal.core)
            .await;
        if rows_after.is_none() && terminal.state().0 > 0 {
            rows_after = Some(started.elapsed());
        }
        assert!(started.elapsed() < Duration::from_secs(300));
    }
    println!("first rows after {:?}", rows_after.unwrap_or_default());
    println!("walk finished after {:?}", started.elapsed());
    let note = terminal
        .core
        .composer()
        .menu()
        .suggestions
        .last()
        .and_then(|row| row.detail.clone());
    println!("menu note after the walk: {note:?}");
    if !walking.is_empty() {
        summary("while walking", walking);
    }

    let mut indexed = Vec::new();
    for query in [
        "core",
        "sessionview",
        "pkg07/store/",
        "utlscfg",
        "a",
        "zzzz",
        "query_cache_01",
        "srvrndr.rs",
    ] {
        terminal.core.composer_mut().load_draft("", 0);
        let mut times = vec![terminal.key('@').await];
        for ch in query.chars() {
            times.push(terminal.key(ch).await);
        }
        println!(
            "  @{query}: {} rows, first {:?}",
            terminal.state().0,
            terminal
                .core
                .composer()
                .menu()
                .suggestions
                .first()
                .map(|row| row.label.as_str()),
        );
        indexed.extend(times);
    }
    summary("indexed", indexed);
}
