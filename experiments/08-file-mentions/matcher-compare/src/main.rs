//! Mote's matcher against `nucleo-matcher`, on a list of paths.

#[path = "../../../../src/extensions/host/files/index/rank.rs"]
#[allow(dead_code)]
mod rank;
use std::{sync::Arc, time::Instant};

use nucleo_matcher::{
    Config, Matcher, Utf32Str,
    pattern::{CaseMatching, Normalization, Pattern},
};

fn nucleo(paths: &[String], query: &str, limit: usize) -> Vec<String> {
    let mut matcher = Matcher::new(Config::DEFAULT.match_paths());
    let pattern = Pattern::parse(query, CaseMatching::Ignore, Normalization::Smart);
    let mut buffer = Vec::new();
    let mut scored: Vec<(u32, &String)> = paths
        .iter()
        .filter_map(|path| {
            pattern
                .score(Utf32Str::new(path, &mut buffer), &mut matcher)
                .map(|score| (score, path))
        })
        .collect();
    scored.sort_by(|a, b| {
        b.0.cmp(&a.0)
            .then(a.1.len().cmp(&b.1.len()))
            .then(a.1.cmp(b.1))
    });
    scored.into_iter().take(limit).map(|(_, p)| p.clone()).collect()
}

fn main() {
    let list = std::fs::read_to_string(std::env::args().nth(1).unwrap()).unwrap();
    let paths: Vec<String> = list.lines().map(str::to_string).collect();
    let chunk: Arc<[rank::Entry]> = paths
        .iter()
        .map(|p| rank::Entry::new(p.clone(), false))
        .collect();
    // Query, then the file a person typing it most plausibly wants.
    let cases = [
        ("composer", "src/clients/tui/composer.rs"),
        ("comp", "src/clients/tui/composer.rs"),
        ("core", "src/clients/tui/core.rs"),
        ("session", "src/session/mod.rs"),
        ("host", "src/extensions/host.rs"),
        ("uirs", "src/clients/tui/ui.rs"),
        ("sctc", "src/clients/tui/core.rs"),
        ("agturn", "src/agent/turn_loop.rs"),
        ("cmpsr", "src/clients/tui/composer.rs"),
        ("tui/comp", "src/clients/tui/composer.rs"),
        ("exthost", "src/extensions/host.rs"),
        ("readme", "README.md"),
        ("agents", "AGENTS.md"),
        ("motelua", "types/mote.lua"),
        ("strmod", "src/store/mod.rs"),
        ("ocgo", "src/providers/opencode_go.rs"),
        ("fileidx", "src/extensions/host/files/index.rs"),
        ("vimreadme", "plugins/vim/README.md"),
        ("tl/shl", "src/tools/shell.rs"),
        ("mcprs", "src/tools/mcp.rs"),
    ];
    let place = |found: &[String], want: &str| {
        found
            .iter()
            .position(|p| p == want)
            .map_or("-".to_string(), |at| (at + 1).to_string())
    };
    println!("{} paths", paths.len());
    println!("{:<10} {:<30} {:>5} {:>7}  mine first | nucleo first", "query", "wanted", "mine", "nucleo");
    for (query, want) in cases {
        let mine: Vec<String> = rank::top(std::slice::from_ref(&chunk), query, 20)
            .into_iter()
            .map(|(p, _)| p)
            .collect();
        let other = nucleo(&paths, query, 20);
        println!(
            "{query:<10} {want:<30} {:>5} {:>7}  {} | {}",
            place(&mine, want),
            place(&other, want),
            mine.first().map_or("", String::as_str),
            other.first().map_or("", String::as_str),
        );
    }
    // Speed on one thread for nucleo, up to four for Mote's, as each is used.
    let words = ["core", "view", "store", "model", "client", "index", "utils", "config"];
    let many: Vec<String> = (0..200_000)
        .map(|i| format!("pkg{:02}/{}/{}/{}_{i:06}.rs", i % 40, words[i % 8], words[(i / 8) % 8], words[(i / 64) % 8]))
        .collect();
    let chunks: Vec<Arc<[rank::Entry]>> = many
        .chunks(2048)
        .map(|c| c.iter().map(|p| rank::Entry::new(p.clone(), false)).collect())
        .collect();
    for query in ["c", "core", "vwstr", "zzzz"] {
        let time = |f: &dyn Fn()| {
            let mut best = f64::MAX;
            for _ in 0..5 {
                let started = Instant::now();
                f();
                best = best.min(started.elapsed().as_secs_f64() * 1e3);
            }
            best
        };
        let mine = time(&|| {
            std::hint::black_box(rank::top(&chunks, query, 20));
        });
        let other = time(&|| {
            std::hint::black_box(nucleo(&many, query, 20));
        });
        println!("200k @{query}: mine {mine:.1} ms, nucleo (1 thread) {other:.1} ms");
    }
}
