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

/// Like [`init`], and also enables the `quiet` look with the plugins that draw its footer and
/// tool calls, and a working and a queue row.
/// Without a look the native Rust look is drawn.
pub fn init_quiet(store_root: &Path, init: Option<PathBuf>) -> PathBuf {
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
            "return {{ {{ name = 'bundled.store', opts = {{ backend = 'jsonl' }} }}, {{ dir = os.getenv('CARGO_MANIFEST_DIR'), plugins = {{ 'mote.line', 'mote.tools', {{ 'mote.ui.presets', opts = {{ preset = 'quiet' }} }} }} }}, {{ name = os.getenv('CARGO_MANIFEST_DIR') .. '/tests/fixtures/activity_views.lua' }}{import} }}"
        ),
    )
    .unwrap();
    path
}
