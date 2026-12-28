//! `autotests` is off, so a test file that no suite lists would never run.

use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    path::{Path, PathBuf},
};

/// The file of each `mod name;`, with or without `#[path = "..."]`, and of each
/// `include!("...")` in a file.
fn includes(file: &Path) -> Vec<PathBuf> {
    let source = fs::read_to_string(file).unwrap();
    let folder = file.parent().unwrap();
    let mut found = Vec::new();
    let mut path = None;
    for line in source.lines().map(str::trim) {
        if let Some(rest) = line.strip_prefix("#[path = \"") {
            path = rest.strip_suffix("\"]").map(|name| folder.join(name));
        } else if let Some(rest) = line.strip_prefix("include!(\"") {
            found.extend(rest.strip_suffix("\");").map(|name| folder.join(name)));
        } else if let Some(rest) = line.strip_suffix(';') {
            let Some(name) = rest.split_once("mod ").map(|(_, name)| name) else {
                continue;
            };
            let inner = folder.join(file.file_stem().unwrap());
            let places = [
                folder.join(format!("{name}.rs")),
                inner.join(format!("{name}.rs")),
            ];
            let plain = places.into_iter().find(|place| place.is_file());
            found.extend(path.take().or(plain));
        }
    }
    found
}

fn rust_files(folder: &Path) -> Vec<PathBuf> {
    let mut found = Vec::new();
    for entry in fs::read_dir(folder).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() {
            found.extend(rust_files(&path));
        } else if path.extension().is_some_and(|kind| kind == "rs") {
            found.push(path);
        }
    }
    found
}

/// A module in a folder and a helper compile only when another file names them.
#[test]
fn every_nested_test_file_and_helper_is_used() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"))
        .canonicalize()
        .unwrap();
    // Unit tests in `src/` use a few of the helpers.
    let mut todo = rust_files(&root.join("tests/suites"));
    todo.extend(rust_files(&root.join("src")));
    let mut used = BTreeSet::new();
    while let Some(file) = todo.pop() {
        if let Ok(file) = file.canonicalize()
            && used.insert(file.clone())
        {
            todo.extend(includes(&file));
        }
    }
    let unused: Vec<String> = rust_files(&root.join("tests"))
        .iter()
        .filter(|file| !used.contains(*file))
        .map(|file| file.strip_prefix(&root).unwrap().display().to_string())
        .collect();
    assert!(unused.is_empty(), "no suite includes {unused:?}");
}

#[test]
fn every_test_file_belongs_to_exactly_one_suite() {
    let tests = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests");
    let mut listed: BTreeMap<String, usize> = BTreeMap::new();
    for entry in fs::read_dir(tests.join("suites")).unwrap() {
        for line in fs::read_to_string(entry.unwrap().path()).unwrap().lines() {
            if let Some(name) = line
                .strip_prefix("mod ")
                .and_then(|rest| rest.strip_suffix(';'))
            {
                *listed.entry(name.to_owned()).or_default() += 1;
            }
        }
    }

    let mut problems = Vec::new();
    for entry in fs::read_dir(&tests).unwrap() {
        let path = entry.unwrap().path();
        if path.extension().is_none_or(|extension| extension != "rs") {
            continue;
        }
        let name = path.file_stem().unwrap().to_str().unwrap();
        let count = listed.get(name).copied().unwrap_or(0);
        if count != 1 {
            problems.push(format!("tests/{name}.rs is listed {count} times"));
        }
    }
    assert!(
        problems.is_empty(),
        "list each test file once in a tests/suites/*.rs file:\n{}",
        problems.join("\n")
    );
}

/// The core suites must pass without `plugins/`, so no file of theirs may name
/// a first-party plugin. A test that needs one belongs in the `plugins` suite.
#[test]
fn core_suites_do_not_use_first_party_plugins() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let manifest = mote::plugins::Repo::local("mote", root.to_path_buf())
        .manifest()
        .unwrap();
    let mut todo = vec![
        root.join("tests/suites/agent.rs"),
        root.join("tests/suites/ui.rs"),
    ];
    let mut seen = BTreeSet::new();
    let mut problems = Vec::new();
    while let Some(file) = todo.pop() {
        let file = file.canonicalize().unwrap();
        if file.ends_with("tests/suite_layout.rs") || !seen.insert(file.clone()) {
            continue;
        }
        todo.extend(includes(&file));
        for (index, line) in fs::read_to_string(&file).unwrap().lines().enumerate() {
            let named = manifest.plugins.iter().any(|(name, plugin)| {
                line.contains(&format!("'{name}'"))
                    || line.contains(&format!("\"{name}\""))
                    || line.contains(&format!("{}/", plugin.path))
            });
            if named {
                let shown = file.strip_prefix(root).unwrap_or(&file);
                problems.push(format!(
                    "{}:{}: {}",
                    shown.display(),
                    index + 1,
                    line.trim()
                ));
            }
        }
    }
    assert!(problems.is_empty(), "{}", problems.join("\n"));
}

/// Rust in the `plugins` suite that names no plugin: it runs what the plugins
/// bring, whatever that is.
const HARNESS: &[&str] = &["doc_examples", "plugin_manifest", "plugin_tests"];

/// Rust tests of first-party plugins that are still to move to Lua or into the
/// core, each with its number of tests. A plugin's own tests are in
/// `plugins/NAME/tests/`, so that changing it touches nothing else. **Nothing is
/// added here and no number goes up.** Lower them as tests move.
const STILL_IN_RUST: &[(&str, usize)] = &[
    ("editor_plugins", 1),
    ("infinite_context", 10),
    ("infinite_context_wire", 1),
    ("look_blocks", 4),
    ("look_composer", 4),
    ("look_escapes", 1),
    ("look_groups", 2),
    ("look_matrix", 4),
    ("look_options", 4),
    ("looks", 9),
    ("plugin_saves", 3),
    ("plugins_together", 5),
    ("quiet_tools", 11),
    ("quiet_transcript", 5),
    ("tools_in_looks", 10),
    ("transcript_spacing", 16),
];

#[test]
fn no_new_rust_tests_of_first_party_plugins() {
    let tests = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests");
    let found: BTreeMap<String, usize> = includes(&tests.join("suites/plugins.rs"))
        .iter()
        .filter(|file| {
            file.parent()
                .is_some_and(|folder| folder.ends_with("suites/.."))
        })
        .map(|file| {
            let source = fs::read_to_string(file).unwrap();
            let count = source
                .lines()
                .filter(|line| {
                    let line = line.trim_start();
                    line.starts_with("#[test") || line.starts_with("#[tokio::test")
                })
                .count();
            let name = file.file_stem().unwrap().to_str().unwrap();
            (name.to_owned(), count)
        })
        .filter(|(name, _)| !HARNESS.contains(&name.as_str()))
        .collect();
    let listed: BTreeMap<String, usize> = STILL_IN_RUST
        .iter()
        .map(|(name, count)| (name.to_string(), *count))
        .collect();
    assert_eq!(
        found, listed,
        "test a plugin in Lua, in plugins/NAME/tests/ (tests/AGENTS.md). \
         STILL_IN_RUST only gets shorter"
    );
}

/// No Rust source outside test modules names a preset. The plugin is data that
/// Rust only embeds; its names live in `plugins/presets`.
#[test]
fn no_rust_source_names_a_preset() {
    let src = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    let mut found = Vec::new();
    for path in rust_files(&src) {
        let source = fs::read_to_string(&path).unwrap();
        // Test modules sit at the end of each file.
        let production = source.split("#[cfg(test)]").next().unwrap();
        for name in ["quiet", "codex", "claude-code"] {
            for quote in ['"', '\''] {
                let literal = format!("{quote}{name}{quote}");
                if production.contains(&literal) {
                    found.push(format!("{}: {literal}", path.display()));
                }
            }
        }
    }
    assert!(found.is_empty(), "preset names in Rust source: {found:?}");
}

/// A measurement that nothing runs says nothing, so each ignored test has a
/// place in the list for GitHub, if only as one that a person runs.
#[test]
fn every_ignored_test_is_known_to_the_benchmark_runner() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let runner = fs::read_to_string(root.join("experiments/run_benchmarks.py")).unwrap();
    let mut folders = vec![root.join("tests")];
    let (mut found, mut unknown) = (0, Vec::new());
    while let Some(folder) = folders.pop() {
        for entry in fs::read_dir(folder).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                folders.push(path);
                continue;
            }
            if path.extension().is_none_or(|extension| extension != "rs") {
                continue;
            }
            let source = fs::read_to_string(&path).unwrap();
            for after in source.split("\n#[ignore").skip(1) {
                let name = after.split("fn ").nth(1).unwrap();
                let name = name.split('(').next().unwrap();
                found += 1;
                if !runner.contains(name) {
                    unknown.push(format!("{}: {name}", path.display()));
                }
            }
        }
    }
    assert!(found > 10, "found only {found} ignored tests");
    assert!(
        unknown.is_empty(),
        "not in experiments/run_benchmarks.py:\n{}",
        unknown.join("\n")
    );
}
