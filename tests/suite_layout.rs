//! `autotests` is off, so a test file that no suite lists would never run.

use std::{collections::BTreeMap, fs, path::Path};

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
