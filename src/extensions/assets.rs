//! Embedded Lua sources: required components and first-party plugins
//! (decisions 0057 and 0086).
//!
//! Two directories, two promises:
//!
//! - `bundled/` holds what a session cannot open without (the context
//!   manager, the prompt pieces it feeds and the session store), the opt-in
//!   memory strategy (which keeps its ID because saved sessions name it) and
//!   the colour themes, which the built-in `/theme` command and the native
//!   look read. Themes ship with Mote and default to on.
//! - `plugins/` holds everything else first-party: UI presets, the status
//!   widgets, the effort key and examples. They use the same public API as
//!   any user plugin and nothing in the core depends on them. [`Load`]
//!   says whether a fresh install starts one or a user has to name it.
//!
//! Both are embedded so one executable is enough. [`BundledSources`] is the
//! single loader all callers (`context`, `store`, `headless`) go through:
//!
//! - release builds: [`AssetMode::EmbeddedOnly`] — the binary never
//!   touches the source tree;
//! - debug builds: [`AssetMode::DiskOnReload`] rooted at the repository —
//!   each call re-reads the `.lua` files, so an idle reload picks up edits
//!   without recompiling (an unreadable file falls back to the embedded
//!   copy);
//! - tests: [`BundledSources::with_disk_root`] points the same mode at a
//!   temporary tree, exercising reload without altering the repository.
//!
//! User plugins and `init.lua` are never part of this table: the
//! host loader always reads them from disk (see `host::load_inner`).

use std::path::{Path, PathBuf};

/// When the host runs an embedded component's `setup`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Load {
    /// A session cannot open without this role. Users may still replace or
    /// disable it; the load-failure rules in decision 0016 then apply.
    Required,
    /// A first-party plugin that a fresh install starts.
    Default,
    /// A first-party plugin that runs only when `init.lua` names it.
    OptIn,
}

/// Plugins that each supply a complete look. Mote's own look is Rust and
/// needs none of them; at most one runs.
pub const UI_PRESETS: &[&str] = &[
    ASSET_UI_QUIET.owner,
    ASSET_UI_CODEX.owner,
    ASSET_UI_CLAUDE_CODE.owner,
];

/// One embedded asset: stable owner ID, path relative to the repository
/// root, and the source embedded at build time.
pub struct BundledAsset {
    pub owner: &'static str,
    pub relative_path: &'static str,
    pub embedded: &'static str,
    pub load: Load,
}

macro_rules! asset {
    ($owner:literal, $path:literal, $load:ident) => {
        BundledAsset {
            owner: $owner,
            relative_path: $path,
            embedded: include_str!(concat!("../../", $path)),
            load: Load::$load,
        }
    };
}

pub const ASSET_CONTEXT_MANAGER: BundledAsset =
    asset!("bundled.context", "bundled/context/manager.lua", Required);
pub const ASSET_PROMPT_BUILDER: BundledAsset =
    asset!("bundled.prompt", "bundled/context/prompt.lua", Required);
pub const ASSET_PROJECT_GUIDANCE: BundledAsset = asset!(
    "bundled.project-guidance",
    "bundled/context/project-guidance.lua",
    Required
);
pub const ASSET_SKILL_GUIDANCE: BundledAsset = asset!(
    "bundled.skill-guidance",
    "bundled/context/skill-guidance.lua",
    Required
);
pub const ASSET_SESSION_STORE: BundledAsset =
    asset!("bundled.store", "bundled/store/sqlite.lua", Required);
pub const ASSET_MEMORY: BundledAsset = asset!("bundled.memory", "bundled/memory/init.lua", OptIn);
pub const ASSET_THEME_DEFAULT_DARK: BundledAsset = asset!(
    "bundled.theme.default-dark",
    "bundled/themes/default-dark.lua",
    Default
);
pub const ASSET_THEME_DEFAULT_LIGHT: BundledAsset = asset!(
    "bundled.theme.default-light",
    "bundled/themes/default-light.lua",
    Default
);
pub const ASSET_THEME_TERMINAL: BundledAsset = asset!(
    "bundled.theme.terminal",
    "bundled/themes/terminal.lua",
    Default
);
pub const ASSET_THEME_CATPPUCCIN: BundledAsset = asset!(
    "bundled.theme.catppuccin",
    "bundled/themes/catppuccin.lua",
    Default
);
pub const ASSET_THEME_TOKYO_NIGHT: BundledAsset = asset!(
    "bundled.theme.tokyo-night",
    "bundled/themes/tokyo-night.lua",
    Default
);
pub const ASSET_THEME_ROSE_PINE: BundledAsset = asset!(
    "bundled.theme.rose-pine",
    "bundled/themes/rose-pine.lua",
    Default
);
pub const ASSET_EFFORT_KEYS: BundledAsset =
    asset!("mote.keys.effort", "plugins/effort/init.lua", Default);
pub const ASSET_UI_STATUS: BundledAsset =
    asset!("mote.ui.status", "plugins/ui/status/init.lua", OptIn);
pub const ASSET_UI_QUIET: BundledAsset =
    asset!("mote.ui.quiet", "plugins/ui/quiet/init.lua", OptIn);
pub const ASSET_UI_CODEX: BundledAsset =
    asset!("mote.ui.codex", "plugins/ui/codex/init.lua", OptIn);
pub const ASSET_UI_CLAUDE_CODE: BundledAsset = asset!(
    "mote.ui.claude-code",
    "plugins/ui/claude-code/init.lua",
    OptIn
);
/// Example: notices shown in the footer for a few seconds. Not a preset.
pub const ASSET_EXAMPLE_NOTICE_FOOTER: BundledAsset = asset!(
    "mote.examples.notice-footer",
    "plugins/examples/notice-footer/init.lua",
    OptIn
);

/// Modules reachable through `require` from any extension. They are never
/// extension owners and never run a `setup` of their own.
pub const EMBEDDED_MODULES: &[BundledAsset] = &[
    asset!("mote.ui.kit", "plugins/ui/kit.lua", OptIn),
    asset!("mote.ui.quiet.tools", "plugins/ui/quiet/tools.lua", OptIn),
    asset!(
        "mote.ui.quiet.summaries",
        "plugins/ui/quiet/summaries.lua",
        OptIn
    ),
    asset!(
        "mote.ui.quiet.previews",
        "plugins/ui/quiet/previews.lua",
        OptIn
    ),
    asset!(
        "mote.ui.quiet.startup",
        "plugins/ui/quiet/startup.lua",
        OptIn
    ),
    asset!("bundled.store.jsonl", "bundled/store/jsonl.lua", OptIn),
    asset!("bundled.memory.blocks", "bundled/memory/blocks.lua", OptIn),
    asset!(
        "bundled.memory.manager",
        "bundled/memory/manager.lua",
        OptIn
    ),
    asset!("bundled.memory.tools", "bundled/memory/tools.lua", OptIn),
    asset!("bundled.memory.search", "bundled/memory/search.lua", OptIn),
    asset!(
        "bundled.memory.presentation",
        "bundled/memory/presentation.lua",
        OptIn
    ),
    asset!(
        "bundled.memory.guidance",
        "bundled/memory/guidance.lua",
        OptIn
    ),
    asset!(
        "bundled.memory.projection",
        "bundled/memory/projection.lua",
        OptIn
    ),
    asset!("bundled.memory.policy", "bundled/memory/policy.lua", OptIn),
    asset!("bundled.memory.ledger", "bundled/memory/ledger.lua", OptIn),
];

/// Every embedded extension. Order is setup order: context, store, themes,
/// then presentation, all before user plugins and `init.lua`.
pub const BUNDLED_ASSETS: &[BundledAsset] = &[
    ASSET_CONTEXT_MANAGER,
    ASSET_PROMPT_BUILDER,
    ASSET_PROJECT_GUIDANCE,
    ASSET_SKILL_GUIDANCE,
    ASSET_SESSION_STORE,
    ASSET_MEMORY,
    ASSET_THEME_DEFAULT_DARK,
    ASSET_THEME_DEFAULT_LIGHT,
    ASSET_THEME_TERMINAL,
    ASSET_THEME_CATPPUCCIN,
    ASSET_THEME_TOKYO_NIGHT,
    ASSET_THEME_ROSE_PINE,
    ASSET_EFFORT_KEYS,
    ASSET_UI_STATUS,
    ASSET_UI_QUIET,
    ASSET_UI_CODEX,
    ASSET_UI_CLAUDE_CODE,
    ASSET_EXAMPLE_NOTICE_FOOTER,
];

/// Whether `owner` names an embedded extension or module.
pub fn is_embedded_owner(owner: &str) -> bool {
    owner.starts_with("bundled.") || owner.starts_with("mote.")
}

/// Load policy of one embedded extension; `None` for modules and for owners
/// that are not embedded.
pub fn load_policy(owner: &str) -> Option<Load> {
    BUNDLED_ASSETS
        .iter()
        .find(|asset| asset.owner == owner)
        .map(|asset| asset.load)
}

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

    /// Disk loader rooted at the repository.
    pub fn from_manifest() -> BundledSources {
        BundledSources::with_disk_root(Path::new(env!("CARGO_MANIFEST_DIR")))
    }

    /// Disk loader rooted at an arbitrary tree (tests point this at a
    /// temporary directory shaped like the repository, with `bundled/`
    /// and `plugins/` below it).
    pub fn with_disk_root(root: impl Into<PathBuf>) -> BundledSources {
        BundledSources {
            mode: AssetMode::DiskOnReload { root: root.into() },
        }
    }

    pub fn is_embedded_only(&self) -> bool {
        matches!(self.mode, AssetMode::EmbeddedOnly)
    }

    /// Source for one bundled asset key under this mode.
    pub fn source_for(&self, owner: &str) -> Option<String> {
        let asset = BUNDLED_ASSETS
            .iter()
            .chain(EMBEDDED_MODULES.iter())
            .find(|asset| asset.owner == owner)?;
        Some(match &self.mode {
            AssetMode::EmbeddedOnly => asset.embedded.to_string(),
            AssetMode::DiskOnReload { root } => {
                std::fs::read_to_string(root.join(asset.relative_path))
                    .unwrap_or_else(|_| asset.embedded.to_string())
            }
        })
    }

    /// All bundled assets as `(key, source)` pairs for
    /// `extensions::host::load`, in asset-table order. Calling
    /// this again after an edit (disk mode) is how an idle reload
    /// picks the edit up; embedded mode returns the baked copy.
    pub fn specs(&self) -> Vec<(String, String)> {
        BUNDLED_ASSETS
            .iter()
            .chain(EMBEDDED_MODULES.iter())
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
    /// the argument, unknown owners are skipped). Selecting any owner also
    /// supplies the `require` modules its family can reach.
    pub fn specs_for(&self, owners: &[&str]) -> Vec<(String, String)> {
        let mut specs: Vec<(String, String)> = Vec::new();
        for owner in owners {
            if specs.iter().any(|(included, _)| included == owner) {
                continue;
            }
            if let Some(source) = self.source_for(owner) {
                specs.push((owner.to_string(), source));
            }
        }
        for module in EMBEDDED_MODULES {
            let wanted = owners
                .iter()
                .any(|owner| module_family(owner) == module_family(module.owner));
            if wanted && !specs.iter().any(|(included, _)| included == module.owner) {
                specs.push((
                    module.owner.to_string(),
                    self.source_for(module.owner).expect("module table entry"),
                ));
            }
        }
        // Presets reuse the activity widgets through `require`, so the
        // source has to be reachable even though it is a plugin itself.
        if owners.iter().any(|owner| UI_PRESETS.contains(owner))
            && !specs
                .iter()
                .any(|(included, _)| included == ASSET_UI_STATUS.owner)
        {
            specs.push((
                ASSET_UI_STATUS.owner.to_string(),
                self.source_for(ASSET_UI_STATUS.owner)
                    .expect("asset table entry"),
            ));
        }
        specs
    }
}

/// `bundled.store.jsonl` belongs to `bundled.store`; every `mote.ui.*`
/// module can be shared between presets.
fn module_family(owner: &str) -> &str {
    let mut dots = owner.match_indices('.').map(|(index, _)| index);
    let _ = dots.next();
    dots.next().map_or(owner, |end| &owner[..end])
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeSet;

    fn write_asset(root: &Path, relative_path: &str, source: &str) {
        let path = root.join(relative_path);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, source).unwrap();
    }

    fn every_asset() -> impl Iterator<Item = &'static BundledAsset> {
        BUNDLED_ASSETS.iter().chain(EMBEDDED_MODULES)
    }

    #[test]
    fn disk_mode_rereads_edits_and_falls_back_to_embedded() {
        let dir = tempfile::tempdir().unwrap();
        let disk = BundledSources::with_disk_root(dir.path());
        let embedded = BundledSources::embedded_only();
        for asset in every_asset() {
            assert_eq!(
                disk.source_for(asset.owner).unwrap(),
                asset.embedded,
                "missing file falls back: {}",
                asset.owner
            );
            for edit in ["-- first", "-- second"] {
                write_asset(dir.path(), asset.relative_path, edit);
                assert_eq!(disk.source_for(asset.owner).unwrap(), edit);
            }
            assert_eq!(embedded.source_for(asset.owner).unwrap(), asset.embedded);
        }
        assert!(disk.source_for("no-such-owner").is_none());
    }

    #[test]
    fn directory_matches_load_policy() {
        let mut owners = BTreeSet::new();
        for asset in every_asset() {
            assert!(owners.insert(asset.owner), "duplicate {}", asset.owner);
            assert!(is_embedded_owner(asset.owner), "{}", asset.owner);
        }
        for asset in BUNDLED_ASSETS {
            let required = asset.load == Load::Required;
            // The opt-in memory strategy keeps its `bundled.memory` ID: saved
            // sessions name it as the owner of their context records.
            // Themes are colour data that the built-in `/theme` command and
            // the native look use, so they ship in `bundled/` on by default.
            let theme = asset.owner.starts_with("bundled.theme.");
            if theme {
                assert_eq!(asset.load, Load::Default, "{}", asset.owner);
            }
            let kept_in_bundled = required || asset.owner == ASSET_MEMORY.owner || theme;
            assert_eq!(
                asset.relative_path.starts_with("bundled/"),
                kept_in_bundled,
                "{} lives in {}",
                asset.owner,
                asset.relative_path
            );
        }
        for preset in UI_PRESETS {
            assert_eq!(load_policy(preset), Some(Load::OptIn), "{preset}");
        }
    }

    #[test]
    fn restricted_specs_keep_argument_order_and_carry_their_modules() {
        let sources = BundledSources::embedded_only();
        let owners = |requested: &[&str]| -> Vec<String> {
            sources
                .specs_for(requested)
                .into_iter()
                .map(|(owner, _)| owner)
                .collect()
        };
        assert_eq!(
            owners(&["bundled.store"]),
            ["bundled.store", "bundled.store.jsonl"]
        );
        let quiet = owners(&["mote.ui.quiet", "bundled.prompt", "mote.ui.quiet"]);
        assert_eq!(quiet[..2], ["mote.ui.quiet", "bundled.prompt"]);
        for required in ["mote.ui.quiet.tools", "mote.ui.status"] {
            assert_eq!(quiet.iter().filter(|owner| *owner == required).count(), 1);
        }
        assert!(
            !quiet
                .iter()
                .any(|owner| owner.starts_with("bundled.memory"))
        );
        assert!(owners(&["no-such-owner"]).is_empty());
        assert_eq!(sources.specs().len(), every_asset().count());
    }
}
