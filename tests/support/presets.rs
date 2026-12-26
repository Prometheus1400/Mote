#![allow(dead_code)] // each test binary includes this module and uses some of it
//! The first-party presets plugin (`mote.ui.presets`) in tests.
//!
//! A test enables it the way a user does: an `init.lua` names the plugin and
//! the look in `opts.preset`, and the loader reads that file. Nothing here
//! selects a look any other way.

use std::path::{Path, PathBuf};

use mote::contracts::ResultOf;
use mote::extensions::host::{self, Loaded};

/// The plugin's owner ID.
pub const OWNER: &str = "mote.ui.presets";

/// `init.lua` source that enables the plugin with `preset`, or with no look
/// chosen when `preset` is `None`.
pub fn init_source(preset: Option<&str>) -> String {
    match preset {
        Some(name) => {
            format!("return {{ {{ name = '{OWNER}', opts = {{ preset = '{name}' }} }} }}\n")
        }
        None => format!("return {{ '{OWNER}' }}\n"),
    }
}

/// Write the enabling `init.lua` into `dir` and return its path.
pub fn write_init(dir: &Path, preset: Option<&str>) -> PathBuf {
    let path = dir.join("init.lua");
    std::fs::write(&path, init_source(preset)).unwrap();
    path
}

/// Load `specs` (which should include the plugin's sources, as
/// `BundledSources::specs_for(&[OWNER])` gives them) with the plugin enabled
/// on `preset`.
pub async fn load(specs: Vec<(String, String)>, preset: Option<&str>) -> ResultOf<Loaded> {
    let dir = tempfile::tempdir().unwrap();
    let init = write_init(dir.path(), preset);
    host::load_with_home(Some(&init), specs, None).await
}
