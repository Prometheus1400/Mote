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
    format!(
        "return {{ {{ dir = {:?}, plugins = {{ {} }} }} }}\n",
        env!("CARGO_MANIFEST_DIR"),
        entry(preset, "{}")
    )
}

/// Options for `mote.tools` that give a command by itself its preview.
pub const COMMAND_PREVIEWS: &str =
    "{ summary = { layouts = { shell = 'one', codemode = 'one' } } }";

fn entry(preset: Option<&str>, tools: &str) -> String {
    let opts = match preset {
        Some(name) => format!(", opts = {{ preset = '{name}' }}"),
        None => String::new(),
    };
    // The looks leave the footer, the dashboard and the tool calls to these.
    format!(
        "'mote.line', 'mote.dashboard', {{ 'mote.tools', opts = {tools} }}, {{ '{OWNER}'{opts} }}"
    )
}

/// Write the enabling `init.lua` into `dir` and return its path.
pub fn write_init(dir: &Path, preset: Option<&str>) -> PathBuf {
    let path = dir.join("init.lua");
    std::fs::write(&path, init_source(preset)).unwrap();
    path
}

/// Load `specs` with the plugin enabled on `preset` from this checkout. A spec
/// that is not one of Mote's own is a user plugin: it becomes a file listed
/// after the presets, so its hooks win as they would for a user.
pub async fn load(specs: Vec<(String, String)>, preset: Option<&str>) -> ResultOf<Loaded> {
    load_with(specs, preset, "{}").await
}

/// [`load`], with these options for `mote.tools`.
pub async fn load_with(
    specs: Vec<(String, String)>,
    preset: Option<&str>,
    tools: &str,
) -> ResultOf<Loaded> {
    let dir = tempfile::tempdir().unwrap();
    let init = write_init(dir.path(), preset);
    let (mote, user): (Vec<_>, Vec<_>) = specs
        .into_iter()
        .partition(|(owner, _)| owner.starts_with("bundled."));
    let mut entries = format!(
        "{{ dir = {:?}, plugins = {{ {} }} }}",
        env!("CARGO_MANIFEST_DIR"),
        entry(preset, tools)
    );
    for (index, (_, source)) in user.iter().enumerate() {
        std::fs::write(dir.path().join(format!("user-{index}.lua")), source).unwrap();
        entries.push_str(&format!(", \"./user-{index}.lua\""));
    }
    std::fs::write(&init, format!("return {{ {entries} }}\n")).unwrap();
    let loaded = host::load_with_home(Some(&init), mote, None).await?;
    // The loader only warns about a plugin it cannot find, and most checks of
    // a look also hold for the native one.
    for owner in ["mote.line", "mote.dashboard", "mote.tools", OWNER] {
        assert!(
            loaded.owners().iter().any(|o| o == owner),
            "{owner} is not loaded"
        );
    }
    Ok(loaded)
}
