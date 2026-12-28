//! `autotests` is off, so a test file that no suite lists would never run.

use std::{
    collections::BTreeMap,
    fs,
    path::{Path, PathBuf},
};

/// The file of each `#[path = "..."] mod name;` in a file.
fn includes(file: &Path) -> Vec<PathBuf> {
    let source = fs::read_to_string(file).unwrap();
    let folder = file.parent().unwrap();
    let mut found = Vec::new();
    let mut path = None;
    for line in source.lines() {
        if let Some(rest) = line.trim().strip_prefix("#[path = \"") {
            path = rest.strip_suffix("\"]").map(|name| folder.join(name));
        } else if line.contains("mod ") && line.ends_with(';') {
            found.extend(path.take());
        }
    }
    found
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
    let mut seen = std::collections::BTreeSet::new();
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
