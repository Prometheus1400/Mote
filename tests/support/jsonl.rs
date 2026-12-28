#![allow(dead_code)] // each test binary includes this module and uses one entry point
use std::path::{Path, PathBuf};

/// Build an init file that explicitly selects the JSONL store and imports
/// any fixture-specific init without changing its plugin registrations.
pub fn init(store_root: &Path, init: Option<PathBuf>) -> PathBuf {
    let import = init
        .map(|path| {
            format!(
                ", {{ import = {} }}",
                serde_json::to_string(&path.to_string_lossy()).unwrap()
            )
        })
        .unwrap_or_default();
    let path = store_root.join("test-init.lua");
    std::fs::write(
        &path,
        format!(
            "return {{ {{ name = 'bundled.store', opts = {{ backend = 'jsonl' }} }}{import} }}"
        ),
    )
    .unwrap();
    path
}

/// Like [`init`], and also loads plugins from `tests/fixtures/`.
pub fn init_with(store_root: &Path, user: Option<PathBuf>, fixtures: &[&str]) -> PathBuf {
    let import = user
        .map(|path| format!("{{ import = {path:?} }}"))
        .unwrap_or_default();
    let mut specs = String::new();
    for fixture in fixtures {
        let path = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("tests/fixtures")
            .join(format!("{fixture}.lua"));
        assert!(path.exists(), "no fixture {fixture}");
        specs.push_str(&format!("{{ name = {path:?} }}, "));
    }
    let path = store_root.join("fixtures-init.lua");
    std::fs::write(&path, format!("return {{ {specs}{import} }}")).unwrap();
    init(store_root, Some(path))
}
