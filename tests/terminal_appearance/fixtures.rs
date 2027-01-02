//! Repeatable appearance fixtures for Phase 8A/8H.
//!
//! Scenes are JSON files under `tests/terminal_appearance/fixtures/`.
//! Each scene is loaded through the real extension host and rendered
//! by the real view interpreter, so later visual review work can add
//! scenes without reimplementing the harness.

use std::path::PathBuf;

use mote::clients::tui::{Palette, ResolvedStyle, StyledLine, layout_styled_lines};
use serde::Deserialize;
use serde_json::Value;

#[derive(Clone, Debug, Deserialize)]
pub struct SceneFixture {
    pub name: String,
    pub width: usize,
    pub height: usize,
    pub view_id: String,
    #[serde(default)]
    pub focusable: bool,
    pub tree: Value,
}

impl SceneFixture {
    pub fn count_action(&self) -> String {
        format!("appearance.count.{}", self.view_id)
    }

    pub fn log_action(&self) -> String {
        format!("appearance.log.{}", self.view_id)
    }

    /// A plugin whose render callback returns this scene's structured
    /// tree, records pointer actions, and exposes deterministic
    /// render-count / action-log probes.
    pub fn plugin_source(&self) -> String {
        let tree = lua_value(&self.tree);
        let view_id = lua_quote(&self.view_id);
        let count_action = lua_quote(&self.count_action());
        let log_action = lua_quote(&self.log_action());
        let focusable = if self.focusable { "true" } else { "false" };
        format!(
            "return {{ setup = function()\n\
             local renders = 0\n\
             local seen = {{}}\n\
             mote.ui.register_view({{ id = {view_id}, area = \"above-composer\", focusable = {focusable},\n\
                 render = function(arg)\n\
                     renders = renders + 1\n\
                     return {tree}\n\
                 end }})\n\
             mote.ui.register_action(\"inspect\", function(arg)\n\
                 seen[#seen + 1] = tostring(arg and arg.target_id or \"none\")\n\
                 mote.ui.request_refresh({view_id})\n\
                 return seen[#seen]\n\
             end, {{ view = {view_id} }})\n\
             mote.ui.register_action({count_action}, function() return renders end, {{ scope = \"global\" }})\n\
             mote.ui.register_action({log_action}, function() return table.concat(seen, \",\") end, {{ scope = \"global\" }})\n\
             end }}"
        )
    }

    pub fn owner(&self) -> String {
        format!("appearance.{}", self.name)
    }
}

pub fn load_scene(name: &str) -> SceneFixture {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests/terminal_appearance/fixtures")
        .join(format!("{name}.json"));
    let text = std::fs::read_to_string(&path)
        .unwrap_or_else(|error| panic!("cannot read fixture {}: {error}", path.display()));
    let scene: SceneFixture = serde_json::from_str(&text)
        .unwrap_or_else(|error| panic!("invalid fixture {}: {error}", path.display()));
    assert_eq!(scene.name, name, "fixture name matches its file");
    scene
}

pub fn load_all_scenes() -> Vec<SceneFixture> {
    let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/terminal_appearance/fixtures");
    let mut paths: Vec<PathBuf> = std::fs::read_dir(&dir)
        .expect("fixture directory")
        .map(|entry| entry.expect("fixture entry").path())
        .filter(|path| path.extension().is_some_and(|ext| ext == "json"))
        .collect();
    paths.sort();
    paths
        .into_iter()
        .map(|path| {
            let name = path.file_stem().unwrap().to_string_lossy().to_string();
            load_scene(&name)
        })
        .collect()
}

fn lua_quote(text: &str) -> String {
    let mut out = String::from("\"");
    for ch in text.chars() {
        match ch {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            ch if ch.is_control() => out.push_str(&format!("\\u{{{:x}}}", ch as u32)),
            ch => out.push(ch),
        }
    }
    out.push('"');
    out
}

fn lua_value(value: &Value) -> String {
    match value {
        Value::Null => "nil".to_string(),
        Value::Bool(value) => value.to_string(),
        Value::Number(number) => number.to_string(),
        Value::String(text) => lua_quote(text),
        Value::Array(items) => {
            let values: Vec<String> = items.iter().map(lua_value).collect();
            format!("{{ {} }}", values.join(", "))
        }
        Value::Object(object) => {
            let entries: Vec<String> = object
                .iter()
                .map(|(key, value)| format!("[{}] = {}", lua_quote(key), lua_value(value)))
                .collect();
            format!("{{ {} }}", entries.join(", "))
        }
    }
}

/// One terminal cell in a typed cell snapshot.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SnapshotCell {
    pub symbol: String,
    pub style: ResolvedStyle,
}

/// Resolve and lay out lines into per-cell typed snapshots.
pub fn snapshot_cells(
    lines: &[StyledLine],
    width: usize,
    palette: &dyn Palette,
) -> Vec<Vec<SnapshotCell>> {
    layout_styled_lines(lines, width, palette)
        .into_iter()
        .map(|line| {
            line.cells
                .into_iter()
                .map(|cell| SnapshotCell {
                    symbol: cell.symbol,
                    style: cell.style,
                })
                .collect()
        })
        .collect()
}

pub fn snapshot_texts(lines: &[StyledLine], width: usize, palette: &dyn Palette) -> Vec<String> {
    snapshot_cells(lines, width, palette)
        .into_iter()
        .map(|row| row.into_iter().map(|cell| cell.symbol).collect())
        .collect()
}

/// Every non-empty symbol with its resolved style, useful for
/// asserting semantic spans survived wrapping/clipping.
pub fn styled_symbols(
    lines: &[StyledLine],
    width: usize,
    palette: &dyn Palette,
) -> Vec<(String, ResolvedStyle)> {
    snapshot_cells(lines, width, palette)
        .into_iter()
        .flatten()
        .filter(|cell| !cell.symbol.is_empty() && cell.symbol != " ")
        .map(|cell| (cell.symbol, cell.style))
        .collect()
}
