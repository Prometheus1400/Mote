//! Unified bundled-asset loading (Phase 6A, decision 0057).
//!
//! One table names every bundled Luau asset by its stable owner ID,
//! its path relative to the `bundled/` root, and its embedded copy.
//! [`BundledSources`] is the single loader all callers (`context`,
//! `store`, `headless`) go through, so the source-selection rule
//! exists in exactly one place:
//!
//! - release builds: [`AssetMode::EmbeddedOnly`] — the binary never
//!   touches the source tree;
//! - debug builds: [`AssetMode::DiskOnReload`] rooted at
//!   `<manifest>/bundled` — each call re-reads the `.luau` files, so
//!   an idle reload picks up edits without recompiling (an
//!   unreadable file falls back to the embedded copy);
//! - tests: [`BundledSources::with_disk_root`] points the same mode
//!   at a temporary tree, exercising reload without altering the
//!   repository.
//!
//! User plugins and `init.luau` are never part of this table: the
//! host loader always reads them from disk (see `host::load_inner`).

use std::path::{Path, PathBuf};

/// One bundled asset: stable owner ID, path relative to the bundled
/// root, and the source embedded at build time.
pub struct BundledAsset {
    pub owner: &'static str,
    pub relative_path: &'static str,
    pub embedded: &'static str,
}

pub const ASSET_CONTEXT_MANAGER: BundledAsset = BundledAsset {
    owner: "bundled.context",
    relative_path: "context/manager.luau",
    embedded: include_str!("../../bundled/context/manager.luau"),
};
pub const ASSET_PROMPT_BUILDER: BundledAsset = BundledAsset {
    owner: "bundled.prompt",
    relative_path: "context/prompt.luau",
    embedded: include_str!("../../bundled/context/prompt.luau"),
};
pub const ASSET_PROJECT_GUIDANCE: BundledAsset = BundledAsset {
    owner: "bundled.project-guidance",
    relative_path: "context/project-guidance.luau",
    embedded: include_str!("../../bundled/context/project-guidance.luau"),
};
pub const ASSET_SKILL_GUIDANCE: BundledAsset = BundledAsset {
    owner: "bundled.skill-guidance",
    relative_path: "context/skill-guidance.luau",
    embedded: include_str!("../../bundled/context/skill-guidance.luau"),
};
pub const ASSET_SESSION_STORE: BundledAsset = BundledAsset {
    owner: "bundled.store",
    relative_path: "store/jsonl.luau",
    embedded: include_str!("../../bundled/store/jsonl.luau"),
};
pub const ASSET_STATUS_VIEW: BundledAsset = BundledAsset {
    owner: "bundled.status",
    relative_path: "ui/status.luau",
    embedded: include_str!("../../bundled/ui/status.luau"),
};
pub const ASSET_THEME_DEFAULT_DARK: BundledAsset = BundledAsset {
    owner: "bundled.theme.default-dark",
    relative_path: "ui/themes/default-dark.luau",
    embedded: include_str!("../../bundled/ui/themes/default-dark.luau"),
};
pub const ASSET_THEME_DEFAULT_LIGHT: BundledAsset = BundledAsset {
    owner: "bundled.theme.default-light",
    relative_path: "ui/themes/default-light.luau",
    embedded: include_str!("../../bundled/ui/themes/default-light.luau"),
};
pub const ASSET_THEME_TERMINAL: BundledAsset = BundledAsset {
    owner: "bundled.theme.terminal",
    relative_path: "ui/themes/terminal.luau",
    embedded: include_str!("../../bundled/ui/themes/terminal.luau"),
};
pub const ASSET_THEME_CATPPUCCIN: BundledAsset = BundledAsset {
    owner: "bundled.theme.catppuccin",
    relative_path: "ui/themes/catppuccin.luau",
    embedded: include_str!("../../bundled/ui/themes/catppuccin.luau"),
};
pub const ASSET_THEME_TOKYO_NIGHT: BundledAsset = BundledAsset {
    owner: "bundled.theme.tokyo-night",
    relative_path: "ui/themes/tokyo-night.luau",
    embedded: include_str!("../../bundled/ui/themes/tokyo-night.luau"),
};
pub const ASSET_THEME_ROSE_PINE: BundledAsset = BundledAsset {
    owner: "bundled.theme.rose-pine",
    relative_path: "ui/themes/rose-pine.luau",
    embedded: include_str!("../../bundled/ui/themes/rose-pine.luau"),
};
pub const ASSET_DEFAULT_PRESET: BundledAsset = BundledAsset {
    owner: "bundled.preset.default",
    relative_path: "ui/presets/default/init.luau",
    embedded: include_str!("../../bundled/ui/presets/default/init.luau"),
};

/// Every bundled asset. Context first, then the store, then UI defaults whose
/// ordinary registration calls must run before user configuration selects a
/// UI hook or theme.
pub const BUNDLED_ASSETS: &[BundledAsset] = &[
    ASSET_CONTEXT_MANAGER,
    ASSET_PROMPT_BUILDER,
    ASSET_PROJECT_GUIDANCE,
    ASSET_SKILL_GUIDANCE,
    ASSET_SESSION_STORE,
    ASSET_STATUS_VIEW,
    ASSET_THEME_DEFAULT_DARK,
    ASSET_THEME_DEFAULT_LIGHT,
    ASSET_THEME_TERMINAL,
    ASSET_THEME_CATPPUCCIN,
    ASSET_THEME_TOKYO_NIGHT,
    ASSET_THEME_ROSE_PINE,
    ASSET_DEFAULT_PRESET,
];

/// Where bundled source comes from. The mode is fixed per
/// [`BundledSources`]; a reload is a fresh [`BundledSources::specs`]
/// call on a disk-mode source (fresh VM, fresh reads).
#[derive(Clone, Debug, PartialEq)]
pub enum AssetMode {
    /// Release behavior: embedded copies only, never the disk.
    EmbeddedOnly,
    /// Debug/test behavior: read `<root>/<relative_path>` on every
    /// call, falling back to the embedded copy when unreadable.
    DiskOnReload { root: PathBuf },
}

/// Bundled-source loader over [`BUNDLED_ASSETS`].
#[derive(Clone, Debug, PartialEq)]
pub struct BundledSources {
    pub mode: AssetMode,
}

impl BundledSources {
    /// The build's default: disk in debug, embedded in release.
    pub fn default_mode() -> BundledSources {
        if cfg!(debug_assertions) {
            BundledSources::from_manifest()
        } else {
            BundledSources::embedded_only()
        }
    }

    /// Embedded-only loader (release semantics, any build).
    pub fn embedded_only() -> BundledSources {
        BundledSources {
            mode: AssetMode::EmbeddedOnly,
        }
    }

    /// Disk loader rooted at the repository `bundled/` directory.
    pub fn from_manifest() -> BundledSources {
        BundledSources::with_disk_root(Path::new(env!("CARGO_MANIFEST_DIR")).join("bundled"))
    }

    /// Disk loader rooted at an arbitrary tree (tests point this at a
    /// temporary directory shaped like `bundled/`).
    pub fn with_disk_root(root: impl Into<PathBuf>) -> BundledSources {
        BundledSources {
            mode: AssetMode::DiskOnReload { root: root.into() },
        }
    }

    pub fn is_embedded_only(&self) -> bool {
        matches!(self.mode, AssetMode::EmbeddedOnly)
    }

    /// Source for one bundled owner under this mode.
    pub fn source_for(&self, owner: &str) -> Option<String> {
        let asset = BUNDLED_ASSETS.iter().find(|asset| asset.owner == owner)?;
        Some(match &self.mode {
            AssetMode::EmbeddedOnly => asset.embedded.to_string(),
            AssetMode::DiskOnReload { root } => {
                std::fs::read_to_string(root.join(asset.relative_path))
                    .unwrap_or_else(|_| asset.embedded.to_string())
            }
        })
    }

    /// All bundled assets as `(owner, source)` pairs for
    /// `extensions::host::load`, in [`BUNDLED_ASSETS`] order. Calling
    /// this again after an edit (disk mode) is how an idle reload
    /// picks the edit up; embedded mode returns the baked copy.
    pub fn specs(&self) -> Vec<(String, String)> {
        BUNDLED_ASSETS
            .iter()
            .map(|asset| {
                (
                    asset.owner.to_string(),
                    self.source_for(asset.owner)
                        .expect("asset table contains this owner"),
                )
            })
            .collect()
    }

    /// [`BundledSources::specs`] restricted to `owners` (order follows
    /// the argument, unknown owners are skipped). `context` and
    /// `store` keep their historical per-module entry points through
    /// this filter.
    pub fn specs_for(&self, owners: &[&str]) -> Vec<(String, String)> {
        owners
            .iter()
            .filter_map(|owner| {
                self.source_for(owner)
                    .map(|source| (owner.to_string(), source))
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn write_asset(root: &Path, relative_path: &str, source: &str) {
        let path = root.join(relative_path);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, source).unwrap();
    }

    #[test]
    fn embedded_mode_ignores_disk_edits() {
        let dir = tempfile::tempdir().unwrap();
        write_asset(dir.path(), "context/manager.luau", "disk-edit");
        let sources = BundledSources::embedded_only();
        assert_eq!(
            sources.source_for("bundled.context").unwrap(),
            ASSET_CONTEXT_MANAGER.embedded
        );
        assert!(sources.is_embedded_only());
    }

    #[test]
    fn disk_mode_reloads_temp_override_and_falls_back_to_embedded() {
        let dir = tempfile::tempdir().unwrap();
        let sources = BundledSources::with_disk_root(dir.path());

        // Missing file: embedded fallback, never an error.
        assert_eq!(
            sources.source_for("bundled.context").unwrap(),
            ASSET_CONTEXT_MANAGER.embedded
        );

        // A fresh specs() call (the idle-reload shape) picks up the
        // edit from the temporary tree without touching the repo.
        write_asset(dir.path(), "context/manager.luau", "edited-once");
        assert_eq!(
            sources.source_for("bundled.context").unwrap(),
            "edited-once"
        );
        write_asset(dir.path(), "context/manager.luau", "edited-twice");
        let specs = sources.specs();
        assert_eq!(specs[0], ("bundled.context".into(), "edited-twice".into()));
        assert_eq!(specs.len(), BUNDLED_ASSETS.len());
    }

    #[test]
    fn specs_for_filters_in_argument_order_and_covers_every_owner() {
        let sources = BundledSources::embedded_only();
        let store_only = sources.specs_for(&["bundled.store"]);
        assert_eq!(store_only.len(), 1);
        assert_eq!(store_only[0].0, "bundled.store");
        assert_eq!(
            store_only[0].1,
            BundledAsset {
                owner: "bundled.store",
                relative_path: "store/jsonl.luau",
                embedded: ASSET_SESSION_STORE.embedded,
            }
            .embedded
        );
        let all = sources.specs();
        let owners: Vec<&str> = all.iter().map(|(owner, _)| owner.as_str()).collect();
        assert_eq!(
            owners,
            vec![
                "bundled.context",
                "bundled.prompt",
                "bundled.project-guidance",
                "bundled.skill-guidance",
                "bundled.store",
                "bundled.status",
                "bundled.theme.default-dark",
                "bundled.theme.default-light",
                "bundled.theme.terminal",
                "bundled.theme.catppuccin",
                "bundled.theme.tokyo-night",
                "bundled.theme.rose-pine",
                "bundled.preset.default",
            ]
        );
        assert!(sources.specs_for(&["no-such-owner"]).is_empty());
        assert!(sources.source_for("no-such-owner").is_none());
    }
}
