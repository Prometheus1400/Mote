//! Per-user XDG roots for Mote's persistent files.
//!
//! Config holds settings, the theme preference and the default init
//! file; data holds sessions, private credentials and ChatGPT accounts;
//! cache holds non-secret model catalogs. Every path is resolved from an
//! explicit absolute base with no project-local fallback.

use anyhow::Context as _;
use std::ffi::OsStr;
use std::path::{Component, Path, PathBuf};

const APP_NAME: &str = "mote";

/// Resolved per-user roots. Construction performs no filesystem writes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AppPaths {
    pub config: PathBuf,
    pub data: PathBuf,
    pub cache: PathBuf,
}

impl AppPaths {
    /// Resolve from the process environment's XDG variables and `HOME`.
    pub fn resolve() -> anyhow::Result<AppPaths> {
        Self::resolve_from(
            std::env::var_os("XDG_CONFIG_HOME").as_deref(),
            std::env::var_os("XDG_DATA_HOME").as_deref(),
            std::env::var_os("XDG_CACHE_HOME").as_deref(),
            std::env::var_os("HOME").as_deref(),
        )
    }

    /// Resolve each root independently. A nonempty absolute XDG value
    /// without `..` wins for its category; invalid values are ignored.
    /// Otherwise the category falls back under an absolute `HOME`.
    pub fn resolve_from(
        xdg_config: Option<&OsStr>,
        xdg_data: Option<&OsStr>,
        xdg_cache: Option<&OsStr>,
        home: Option<&OsStr>,
    ) -> anyhow::Result<AppPaths> {
        let home = usable_absolute(home);
        let config = app_root(
            "config",
            "XDG_CONFIG_HOME",
            usable_absolute(xdg_config),
            home.map(|home| home.join(".config")),
        )?;
        let data = app_root(
            "data",
            "XDG_DATA_HOME",
            usable_absolute(xdg_data),
            home.map(|home| home.join(".local").join("share")),
        )?;
        let cache = app_root(
            "cache",
            "XDG_CACHE_HOME",
            usable_absolute(xdg_cache),
            home.map(|home| home.join(".cache")),
        )?;
        Ok(AppPaths {
            config,
            data,
            cache,
        })
    }

    /// Create only the parent of the private data root, leaving the
    /// final directory to `PrivateFiles::open` (owner-only 0700).
    pub fn ensure_data_parent(&self) -> anyhow::Result<()> {
        let parent = self.data.parent().context("data directory has no parent")?;
        std::fs::create_dir_all(parent)
            .with_context(|| format!("cannot create data directory parent {}", parent.display()))
    }

    /// Checkouts are data. The lockfile sits beside the init file in use, so
    /// it can be kept with the user's dotfiles.
    pub fn plugins(
        &self,
        explicit_init: Option<&Path>,
    ) -> crate::extensions::repositories::PluginPaths {
        let folder = explicit_init.and_then(Path::parent).unwrap_or(&self.config);
        crate::extensions::repositories::PluginPaths {
            checkouts: self.data.join("plugins"),
            lockfile: folder.join(crate::extensions::repositories::LOCKFILE),
        }
    }

    /// An explicit `--init` always wins. Otherwise use the default
    /// config init file when it exists; a missing default is quiet.
    pub fn resolve_init(&self, explicit: Option<&Path>) -> Option<PathBuf> {
        if let Some(path) = explicit {
            return Some(path.to_path_buf());
        }
        let default = self.config.join("init.lua");
        default.exists().then_some(default)
    }
}

fn usable_absolute(value: Option<&OsStr>) -> Option<&Path> {
    let value = value.filter(|value| !value.is_empty())?;
    let path = Path::new(value);
    if path.is_absolute()
        && !path
            .components()
            .any(|component| matches!(component, Component::ParentDir))
    {
        Some(path)
    } else {
        None
    }
}

fn app_root(
    label: &str,
    env_name: &str,
    xdg: Option<&Path>,
    home_base: Option<PathBuf>,
) -> anyhow::Result<PathBuf> {
    if let Some(base) = xdg {
        return Ok(base.join(APP_NAME));
    }
    if let Some(base) = home_base {
        return Ok(base.join(APP_NAME));
    }
    Err(anyhow::anyhow!(
        "cannot determine the per-user {label} directory; \
         set {env_name} or HOME to an absolute path"
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn os(value: &str) -> &OsStr {
        OsStr::new(value)
    }

    #[test]
    fn xdg_roots_override_and_fall_back_independently() {
        let paths = AppPaths::resolve_from(
            Some(os("/xdg/config")),
            Some(os("/xdg/data")),
            Some(os("/xdg/cache")),
            Some(os("/home/user")),
        )
        .unwrap();
        assert_eq!(paths.config, PathBuf::from("/xdg/config/mote"));
        assert_eq!(paths.data, PathBuf::from("/xdg/data/mote"));
        assert_eq!(paths.cache, PathBuf::from("/xdg/cache/mote"));

        let paths = AppPaths::resolve_from(
            Some(os("/xdg/config")),
            None,
            Some(os("/xdg/cache")),
            Some(os("/home/user")),
        )
        .unwrap();
        assert_eq!(paths.config, PathBuf::from("/xdg/config/mote"));
        assert_eq!(paths.data, PathBuf::from("/home/user/.local/share/mote"));
        assert_eq!(paths.cache, PathBuf::from("/xdg/cache/mote"));

        let paths =
            AppPaths::resolve_from(None, Some(os("/xdg/data")), None, Some(os("/home/user")))
                .unwrap();
        assert_eq!(paths.config, PathBuf::from("/home/user/.config/mote"));
        assert_eq!(paths.data, PathBuf::from("/xdg/data/mote"));
        assert_eq!(paths.cache, PathBuf::from("/home/user/.cache/mote"));
    }

    #[test]
    fn invalid_xdg_values_are_ignored_but_invalid_home_is_an_error() {
        for bad in ["", "relative", "/with/../parent", "/with/./dotdot/.."] {
            let paths = AppPaths::resolve_from(
                Some(os(bad)),
                Some(os(bad)),
                Some(os(bad)),
                Some(os("/home/user")),
            )
            .unwrap();
            assert_eq!(paths.config, PathBuf::from("/home/user/.config/mote"));
            assert_eq!(paths.data, PathBuf::from("/home/user/.local/share/mote"));
            assert_eq!(paths.cache, PathBuf::from("/home/user/.cache/mote"));
        }

        let error = format!(
            "{:#}",
            AppPaths::resolve_from(Some(os("relative")), None, None, Some(os("relative")))
                .unwrap_err()
        );
        assert!(error.contains("XDG_CONFIG_HOME") && error.contains("HOME"));
        let error = format!(
            "{:#}",
            AppPaths::resolve_from(Some(os("/config")), None, Some(os("/cache")), None)
                .unwrap_err()
        );
        assert!(error.contains("data") && error.contains("XDG_DATA_HOME"));
        let error = format!(
            "{:#}",
            AppPaths::resolve_from(
                Some(os("/config")),
                Some(os("/data")),
                None,
                Some(os("/home/../other")),
            )
            .unwrap_err()
        );
        assert!(error.contains("cache") && error.contains("XDG_CACHE_HOME"));
    }

    #[test]
    fn init_prefers_explicit_path_then_existing_default_only() {
        let root =
            std::env::temp_dir().join(format!("mote-paths-init-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        let paths = AppPaths {
            config: root.join("config/mote"),
            data: root.join("data/mote"),
            cache: root.join("cache/mote"),
        };
        let explicit = root.join("explicit.lua");
        assert_eq!(paths.resolve_init(Some(&explicit)), Some(explicit.clone()));
        assert_eq!(paths.resolve_init(None), None);

        std::fs::create_dir_all(&paths.config).unwrap();
        let default = paths.config.join("init.lua");
        std::fs::write(&default, "").unwrap();
        assert_eq!(paths.resolve_init(None), Some(default));
        assert_eq!(paths.resolve_init(Some(&explicit)), Some(explicit));

        let _ = std::fs::remove_dir_all(&root);
    }
}
