//! Lua module lookup, searcher installation and caller-relative caching.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use mlua::{Function, Lua, Table, Value};

use super::runtime_err;

pub(super) fn install<F>(
    lua: &Lua,
    bundled: Arc<BTreeMap<String, String>>,
    plugin_module: F,
) -> mlua::Result<()>
where
    F: Fn(&str) -> Option<PathBuf> + Send + 'static,
{
    let globals = lua.globals();
    let package: Table = globals.get("package")?;
    let searchers: Table = package.get("searchers")?;
    install_relative_cache(lua, &package.get::<Table>("loaded")?, bundled.clone())?;
    // Like the standard file searcher, this hands a module its name and its file.
    type Found = (Value, Option<String>);
    let searcher = lua.create_function(move |lua, name: String| -> mlua::Result<Found> {
        if let Some(source) = bundled.get(&name) {
            let loader = make_module_loader(lua, &name, &name, source)?;
            return Ok((Value::Function(loader), None));
        }
        if let Some(file) = plugin_module(&name) {
            let source = std::fs::read_to_string(&file)
                .map_err(|err| runtime_err(format!("cannot require '{name}': {err}")))?;
            let file = file.display().to_string();
            let loader = make_module_loader(lua, &name, &file, &source)?;
            return Ok((Value::Function(loader), Some(file)));
        }
        if !is_explicit_module_path(&name) {
            let missing = lua.create_string(format!("\n\tno Mote module '{name}'"))?;
            return Ok((Value::String(missing), None));
        }
        let Some(origin) = caller_origin(lua, &bundled) else {
            return Err(runtime_err(format!(
                "cannot require '{name}': no base directory"
            )));
        };
        match origin {
            ModuleOrigin::Bundled(owner) => {
                let resolved = resolve_embedded_module(&owner, &name).ok_or_else(|| {
                    runtime_err(format!("cannot require '{name}': no embedded module"))
                })?;
                let source = bundled.get(&resolved).ok_or_else(|| {
                    runtime_err(format!("cannot require '{name}': no embedded module"))
                })?;
                let loader = make_module_loader(lua, &name, &resolved, source)?;
                Ok((Value::Function(loader), None))
            }
            ModuleOrigin::File(source_path) => {
                let parent = source_path.parent().unwrap_or_else(|| Path::new(""));
                let candidate = parent.join(&name);
                let source = std::fs::read_to_string(&candidate)
                    .map_err(|err| runtime_err(format!("cannot require '{name}': {err}")))?;
                let resolved = std::fs::canonicalize(&candidate).unwrap_or(candidate);
                let resolved = resolved.display().to_string();
                let loader = make_module_loader(lua, &name, &resolved, &source)?;
                Ok((Value::Function(loader), Some(resolved)))
            }
        }
    })?;
    // Insert after the preload searcher and before the standard
    // filesystem searchers, preserving the order of later searchers.
    let len = searchers.raw_len() as i64;
    let insert_at = if len >= 1 { 2 } else { 1 };
    for index in (insert_at..=len).rev() {
        let value: Value = searchers.raw_get(index)?;
        searchers.raw_set(index + 1, value)?;
    }
    searchers.raw_set(insert_at, searcher)
}

fn is_explicit_module_path(name: &str) -> bool {
    name.starts_with("./") || name.starts_with("../") || Path::new(name).is_absolute()
}

fn resolve_embedded_module(owner: &str, name: &str) -> Option<String> {
    let owner = owner.replace('\\', "/");
    // An owner without a slash is a folder of its own: `mote.ui.presets` owns
    // `mote.ui.presets/<name>` modules, so `./<name>` from its init means them.
    let base = owner
        .rsplit_once('/')
        .map_or(owner.as_str(), |(base, _)| base);
    let name = name.replace('\\', "/");
    if name.starts_with('/') {
        return None;
    }
    let mut parts: Vec<&str> = Vec::new();
    for part in base.split('/') {
        match part {
            "" | "." => {}
            ".." => {
                parts.pop()?;
            }
            part => parts.push(part),
        }
    }
    for part in name.split('/') {
        match part {
            "" | "." => {}
            ".." => {
                parts.pop()?;
            }
            part => parts.push(part),
        }
    }
    if parts.is_empty() {
        return None;
    }
    Some(parts.join("/"))
}

fn caller_origin(lua: &Lua, bundled: &BTreeMap<String, String>) -> Option<ModuleOrigin> {
    for level in 0..64 {
        if let Some(source) =
            lua.inspect_stack(level, |debug| debug.source().source.map(|s| s.into_owned()))
        {
            let Some(source) = source else { continue };
            if let Some(path) = source.strip_prefix('@') {
                if bundled.contains_key(path) {
                    return Some(ModuleOrigin::Bundled(path.to_string()));
                }
                return Some(ModuleOrigin::File(PathBuf::from(path)));
            }
        }
    }
    None
}

enum ModuleOrigin {
    File(PathBuf),
    Bundled(String),
}

fn make_module_loader(lua: &Lua, name: &str, chunk: &str, source: &str) -> mlua::Result<Function> {
    lua.load(source)
        .set_name(format!("@{chunk}"))
        .into_function()
        .map_err(|err| runtime_err(format!("require '{name}' failed: {err}")))
}

/// The module an explicit relative `name` means to the caller: an embedded
/// name, or a canonical file path. `None` when there is no such module.
fn resolve_relative(lua: &Lua, bundled: &BTreeMap<String, String>, name: &str) -> Option<String> {
    match caller_origin(lua, bundled)? {
        ModuleOrigin::Bundled(owner) => {
            resolve_embedded_module(&owner, name).filter(|found| bundled.contains_key(found))
        }
        ModuleOrigin::File(source) => {
            let parent = source.parent().unwrap_or_else(|| Path::new(""));
            let found = std::fs::canonicalize(parent.join(name)).ok()?;
            Some(found.to_str()?.to_string())
        }
    }
}

/// `package.loaded` is keyed by the spelling, so `./draw.lua` asked for from
/// two folders would be one module. Cache relative names by what they resolve
/// to instead. This is a metatable and not a `require` wrapper because a Lua
/// frame there would hide the caller of `return require(...)`.
fn install_relative_cache(
    lua: &Lua,
    loaded: &Table,
    bundled: Arc<BTreeMap<String, String>>,
) -> mlua::Result<()> {
    let resolve = lua.create_function(move |lua, name: Value| {
        let Value::String(name) = &name else {
            return Ok(None);
        };
        let name = name.to_str()?;
        if !(name.starts_with("./") || name.starts_with("../")) {
            return Ok(None);
        }
        Ok(resolve_relative(lua, &bundled, &name))
    })?;
    // The chunk name has no `@`, so it is never taken for the calling file.
    let metatable: Table = lua
        .load(
            r#"local resolve = ...
local rawset = rawset
local modules = {}
return {
    __index = function(_, name)
        local key = resolve(name)
        if key then return modules[key] end
    end,
    __newindex = function(loaded, name, value)
        local key = resolve(name)
        if key then modules[key] = value else rawset(loaded, name, value) end
    end,
}"#,
        )
        .set_name("=mote.require")
        .call(resolve)?;
    loaded.set_metatable(Some(metatable))
}
