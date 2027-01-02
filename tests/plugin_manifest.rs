//! `mote-plugins.json` and the plugins it lists.

use mote::extensions::assets::BundledSources;
use mote::extensions::repositories::{MANIFEST, Repo};
use tempfile::TempDir;

/// Every folder in `plugins/` is in the manifest, and every plugin there sets
/// up from this checkout without a diagnostic, with tools that have a
/// description.
#[tokio::test]
async fn every_first_party_plugin_loads_from_the_manifest() {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
    let manifest = Repo::local("mote", root.to_path_buf()).manifest().unwrap();
    let mut folders = Vec::new();
    for entry in std::fs::read_dir(root.join("plugins")).unwrap() {
        let path = entry.unwrap().path();
        if path.join("init.lua").is_file() {
            let relative = path.strip_prefix(root).unwrap();
            folders.push(relative.to_string_lossy().into_owned());
        }
    }
    folders.sort();
    let mut listed: Vec<String> = manifest
        .plugins
        .values()
        .map(|plugin| plugin.path.clone())
        .collect();
    listed.sort();
    assert_eq!(folders, listed, "{MANIFEST} lists every plugin folder");

    let dir = TempDir::new().unwrap();
    let init = dir.path().join("init.lua");
    for (name, plugin) in &manifest.plugins {
        assert!(!plugin.description.is_empty(), "{name} has a description");
        std::fs::write(
            &init,
            format!("return {{ {{ dir = {root:?}, plugins = {{ {name:?} }} }} }}"),
        )
        .unwrap();
        let sources = BundledSources::embedded_only().specs();
        let loaded = mote::extensions::host::load_with_home(Some(&init), sources, None)
            .await
            .unwrap();
        assert!(
            loaded.diagnostics.is_empty(),
            "{name}: {:?}",
            loaded.diagnostics
        );
        assert!(loaded.owners().contains(name), "{name} was set up");
        for tool in loaded.tool_definitions() {
            assert!(
                !tool.description.is_empty(),
                "{name}: {} tells the model what it does",
                tool.name
            );
        }
    }
}
