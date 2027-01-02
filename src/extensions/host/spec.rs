//! Resolve plugin declarations before the host runs any setup functions.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use mlua::{Function, Lua, Table, Value};

use super::{INIT_OWNER, Shared, absolute_path, table_string_field};
use crate::extensions::assets;
use crate::plugins::{self, Pin, Repo, Source};

pub(super) struct Spec {
    pub(super) owner: String,
    pub(super) path: Option<PathBuf>,
    pub(super) source: Option<String>,
    pub(super) inline: Option<(Function, Table)>,
    pub(super) enabled: bool,
    /// The entry's `opts` as written, functions included. `None` when it
    /// has none; `setup` then gets an empty table.
    pub(super) opts: Option<Value>,
    /// Plugins that must be set up before this one.
    pub(super) needs: Vec<String>,
}

impl Spec {
    pub(super) fn bundled(owner: String, source: String) -> Spec {
        Spec {
            owner,
            path: None,
            source: Some(source),
            inline: None,
            enabled: true,
            opts: None,
            needs: Vec::new(),
        }
    }
}

fn spec_index(specs: &[Spec], owner: &str) -> Option<usize> {
    specs.iter().position(|spec| spec.owner == owner)
}

fn upsert_named_spec(
    lua: &Lua,
    specs: &mut Vec<Spec>,
    shared: &Shared,
    name: &str,
    enabled: bool,
    opts: Option<Value>,
    base_dir: &Path,
) {
    if let Some(index) = spec_index(specs, name) {
        specs[index].enabled = enabled;
        add_opts(lua, shared, &mut specs[index], opts);
        return;
    }
    let mut candidate = absolute_path(&user_path(name, base_dir));
    if candidate.is_dir() {
        candidate.push("init.lua");
    }
    match std::fs::read_to_string(&candidate) {
        Ok(text) => {
            specs.push(Spec {
                owner: name.to_string(),
                path: Some(std::fs::canonicalize(&candidate).unwrap_or_else(|_| candidate.clone())),
                source: Some(text),
                inline: None,
                enabled,
                opts: None,
                needs: Vec::new(),
            });
            add_opts(lua, shared, specs.last_mut().expect("just added"), opts);
        }
        Err(err) => {
            shared.diagnostic(Some(name), format!("cannot load extension '{name}': {err}"));
        }
    }
}

/// A path as written in `init.lua`: absolute, from the home folder with `~/`,
/// or relative to `base_dir`.
fn user_path(written: &str, base_dir: &Path) -> PathBuf {
    match (written.strip_prefix("~/"), std::env::var_os("HOME")) {
        (Some(rest), Some(home)) => PathBuf::from(home).join(rest),
        _ => base_dir.join(written),
    }
}

fn table_opts(table: &Table) -> Option<Value> {
    match table.raw_get::<Value>("opts") {
        Ok(Value::Nil) | Err(_) => None,
        Ok(value) => Some(value),
    }
}

/// Combine an entry's `opts` with those of earlier entries for the same
/// plugin, so a look can configure a plugin and the user can adjust it. Tables
/// merge key by key and lists are replaced whole. A function gets the options
/// so far, and may change them or return new ones.
fn add_opts(lua: &Lua, shared: &Shared, spec: &mut Spec, opts: Option<Value>) {
    let Some(opts) = opts else { return };
    let result = match (&spec.opts, &opts) {
        (before, Value::Function(change)) => (|| {
            let nothing = Value::Table(lua.create_table()?);
            let so_far = merged(lua, &nothing, before.as_ref().unwrap_or(&nothing))?;
            Ok(match change.call::<Value>(so_far.clone())? {
                Value::Nil => so_far,
                returned => returned,
            })
        })(),
        (Some(before), after) => merged(lua, before, after),
        (None, after) => Ok(after.clone()),
    };
    match result {
        Ok(value) => spec.opts = Some(value),
        Err(error) => shared.diagnostic(
            Some(&spec.owner),
            format!("`opts` failed, so this entry's options are ignored: {error}"),
        ),
    }
}

/// `after` over `before`, as new tables all the way down, so that neither
/// input can change through the result.
fn merged(lua: &Lua, before: &Value, after: &Value) -> mlua::Result<Value> {
    let keyed = |value: &Value| match value {
        Value::Table(table) if table.raw_len() == 0 && table.metatable().is_none() => {
            Some(table.clone())
        }
        _ => None,
    };
    let Some(after_table) = keyed(after) else {
        return Ok(after.clone());
    };
    let out = lua.create_table()?;
    let nothing = Value::Table(lua.create_table()?);
    if let Some(before) = keyed(before) {
        for pair in before.pairs::<Value, Value>() {
            let (key, value) = pair?;
            out.raw_set(key, merged(lua, &nothing, &value)?)?;
        }
    }
    for pair in after_table.pairs::<Value, Value>() {
        let (key, value) = pair?;
        let old = out.raw_get::<Value>(key.clone())?;
        out.raw_set(key, merged(lua, &old, &value)?)?;
    }
    Ok(Value::Table(out))
}

/// Fresh environment for one inline spec entry: a shallow copy of the
/// init environment (globals defined by init remain visible) whose
/// `mote` field is this entry's own table. The setup function's
/// environment is rebound to the copy, so callbacks created by this
/// inline owner keep recording under it instead of whichever inline
/// entry happened to run last against the shared init env. The init
/// env itself is never mutated by inline setups.
fn inline_env_for(lua: &Lua, func: &Function, init_env: &Table) -> Table {
    let copy = lua.create_table();
    if let Ok(copy) = copy {
        let copied = (|| -> mlua::Result<()> {
            for pair in init_env.pairs::<Value, Value>() {
                let (key, value) = pair?;
                copy.raw_set(key, value)?;
            }
            if let Some(meta) = init_env.metatable() {
                copy.set_metatable(Some(meta))?;
            }
            copy.raw_set("_G", copy.clone())?;
            Ok(())
        })();
        if copied.is_ok() {
            let _ = func.set_environment(copy.clone());
            return copy;
        }
    }
    init_env.clone()
}

/// Owner id for an unnamed inline entry, unique within this load so
/// successive unnamed inline specs never replace each other.
fn fresh_inline_owner(specs: &[Spec]) -> String {
    let mut n = specs.len();
    loop {
        let candidate = format!("{INIT_OWNER}:inline:{n}");
        if spec_index(specs, &candidate).is_none() {
            return candidate;
        }
        n += 1;
    }
}

/// What an entry of the plugin list can have, besides a module of its own.
const ENTRY_FIELDS: [&str; 9] = [
    "name", "opts", "enabled", "plugins", "dir", "url", "branch", "tag", "commit",
];

/// And an entry in `plugins`.
const PLUGIN_FIELDS: [&str; 3] = ["name", "opts", "enabled"];

/// Whether an entry is on, after saying what is wrong with it. It loads either
/// way. Without `known`, its other fields are a module's own.
fn entry_enabled(table: &Table, what: &str, known: Option<&[&str]>, shared: &Shared) -> bool {
    if let Some(known) = known {
        let given = table.pairs::<Value, Value>().flatten();
        let fields: Vec<String> = given
            .filter_map(|(field, _)| Some(field.as_string()?.to_string_lossy()))
            .collect();
        let fields = fields.iter().map(String::as_str);
        if let Err(error) = crate::fields::only(fields, what, known) {
            shared.diagnostic(Some(INIT_OWNER), error.to_string());
        }
    }
    match table.get::<Value>("enabled") {
        Ok(Value::Boolean(enabled)) => enabled,
        Ok(Value::Nil) => true,
        _ => {
            shared.diagnostic(
                Some(INIT_OWNER),
                format!("{what}: `enabled` must be true or false, so it is on"),
            );
            true
        }
    }
}

/// One expansion of the init spec list, including its recursive imports.
struct SpecResolver<'a> {
    lua: &'a Lua,
    init_env: &'a Table,
    bundled: &'a BTreeMap<String, String>,
    shared: &'a Shared,
    specs: &'a mut Vec<Spec>,
    visited: BTreeSet<String>,
}

impl SpecResolver<'_> {
    fn process_value(&mut self, value: &Value, base_dir: &Path, depth: usize) {
        let shared = self.shared;
        if depth > 16 {
            shared.diagnostic(None, "extension spec imports nested too deeply");
            return;
        }
        let Value::Table(table) = value else {
            // Empty or side-effect-only init/imports (registrations made
            // directly, no spec list returned) are normal quiet defaults.
            if matches!(value, Value::Nil | Value::Boolean(true)) {
                return;
            }
            shared.diagnostic(
                Some(INIT_OWNER),
                format!(
                    "init.lua must return a list of specs, got {}",
                    value.type_name()
                ),
            );
            return;
        };
        // A single spec table (with setup/import/name) is a one-entry list.
        let single = table_string_field(table, "import").is_some()
            || matches!(table.raw_get::<Value>("setup"), Ok(Value::Function(_)));
        let entries: Vec<Value> = if single {
            vec![Value::Table(table.clone())]
        } else {
            let mut indexed: Vec<(i64, Value)> = Vec::new();
            for pair in table.pairs::<Value, Value>() {
                match pair {
                    Ok((Value::Integer(n), entry)) => indexed.push((n, entry)),
                    Ok(_) => {}
                    Err(err) => {
                        shared.diagnostic(Some(INIT_OWNER), err.to_string());
                    }
                }
            }
            indexed.sort_by_key(|(n, _)| *n);
            indexed.into_iter().map(|(_, entry)| entry).collect()
        };
        for entry in entries {
            self.process_entry(entry, base_dir, depth);
        }
    }

    fn process_entry(&mut self, entry: Value, base_dir: &Path, depth: usize) {
        let lua = self.lua;
        let shared = self.shared;
        let specs = &mut *self.specs;
        match entry {
            Value::String(name) => {
                let name = name
                    .to_str()
                    .map(|text| text.to_string())
                    .unwrap_or_default();
                if plugins::is_shorthand(&name) {
                    let repo = shared.git_repo(&name, Pin::Default);
                    process_repo(lua, repo, None, true, None, shared, specs);
                    return;
                }
                upsert_named_spec(lua, specs, shared, &name, true, None, base_dir);
            }
            Value::Function(func) => {
                let owner = fresh_inline_owner(specs);
                let env = inline_env_for(lua, &func, self.init_env);
                specs.push(Spec {
                    owner,
                    path: None,
                    source: None,
                    inline: Some((func, env)),
                    enabled: true,
                    opts: None,
                    needs: Vec::new(),
                });
            }
            Value::Table(table) => {
                if let Some(import) = table_string_field(&table, "import") {
                    self.process_import(&import, base_dir, depth);
                    return;
                }
                let setup_fn = table.get::<Option<Function>>("setup").ok().flatten();
                // With `setup` it is a module, which may hold more than Mote reads.
                let known = setup_fn.is_none().then_some(&ENTRY_FIELDS[..]);
                let enabled = entry_enabled(&table, "a plugin entry", known, shared);
                let opts = table_opts(&table);
                if let Some(repo) = repo_of_entry(&table, base_dir, shared) {
                    let list = table.get::<Option<Table>>("plugins").ok().flatten();
                    process_repo(lua, repo, list, enabled, opts, shared, specs);
                    return;
                }
                if let Some(func) = setup_fn {
                    let owner = table_string_field(&table, "name")
                        .unwrap_or_else(|| fresh_inline_owner(specs));
                    let env = inline_env_for(lua, &func, self.init_env);
                    if let Some(index) = spec_index(specs, &owner) {
                        specs[index].enabled = enabled;
                        add_opts(lua, shared, &mut specs[index], opts);
                        specs[index].inline = Some((func, env));
                    } else {
                        specs.push(Spec {
                            owner,
                            path: None,
                            source: None,
                            inline: Some((func, env)),
                            enabled,
                            opts,
                            needs: Vec::new(),
                        });
                    }
                    return;
                }
                let name = table_string_field(&table, "name").or_else(|| {
                    match table.raw_get::<Value>(1) {
                        Ok(Value::String(text)) => Some(
                            text.to_str()
                                .map(|text| text.to_string())
                                .unwrap_or_default(),
                        ),
                        _ => None,
                    }
                });
                match name {
                    Some(name) => {
                        upsert_named_spec(lua, specs, shared, &name, enabled, opts, base_dir)
                    }
                    None => shared.diagnostic(
                        Some(INIT_OWNER),
                        "unrecognized extension spec entry in init.lua",
                    ),
                }
            }
            other => {
                shared.diagnostic(
                    Some(INIT_OWNER),
                    format!("unrecognized extension spec entry ({})", other.type_name()),
                );
            }
        }
    }

    fn process_import(&mut self, import: &str, base_dir: &Path, depth: usize) {
        let (key, source, name, dir) = if let Some(text) = self.bundled.get(import) {
            (
                format!("bundled:{import}"),
                text.clone(),
                import.to_string(),
                base_dir.to_path_buf(),
            )
        } else {
            let candidate = absolute_path(&if Path::new(import).is_absolute() {
                PathBuf::from(import)
            } else {
                base_dir.join(import)
            });
            // `{ import = "plugins" }` resolves `plugins.lua` when no
            // exact file exists.
            let read_exact = std::fs::read_to_string(&candidate);
            let (candidate, text) = match read_exact {
                Ok(text) => (candidate, text),
                Err(err) => {
                    let with_extension = candidate.with_extension("lua");
                    let fallback = if with_extension != candidate {
                        std::fs::read_to_string(&with_extension)
                            .ok()
                            .map(|text| (with_extension, text))
                    } else {
                        None
                    };
                    match fallback {
                        Some(resolved) => resolved,
                        None => {
                            self.shared.diagnostic(
                                Some(INIT_OWNER),
                                format!("cannot import extension specs from '{import}': {err}"),
                            );
                            return;
                        }
                    }
                }
            };
            let resolved = std::fs::canonicalize(&candidate).unwrap_or_else(|_| candidate.clone());
            (
                candidate.display().to_string(),
                text,
                format!("@{}", resolved.display()),
                candidate
                    .parent()
                    .map(Path::to_path_buf)
                    .unwrap_or_else(|| base_dir.to_path_buf()),
            )
        };
        if !self.visited.insert(key) {
            self.shared.diagnostic(
                Some(INIT_OWNER),
                format!("cyclic extension spec import '{import}' skipped"),
            );
            return;
        }
        match self
            .lua
            .load(&source)
            .set_name(name)
            .set_environment(self.init_env.clone())
            .call::<Value>(())
        {
            Ok(value) => self.process_value(&value, &dir, depth + 1),
            Err(err) => self.shared.diagnostic(
                Some(INIT_OWNER),
                format!("importing extension specs from '{import}' failed: {err}"),
            ),
        }
    }
}

/// The repository an entry names: `dir`, `url`, or `owner/repo` first.
fn repo_of_entry(table: &Table, base_dir: &Path, shared: &Shared) -> Option<anyhow::Result<Repo>> {
    if let Some(written) = table_string_field(table, "dir") {
        let path = user_path(&written, base_dir);
        return Some(Ok(Repo::local(&written, path)));
    }
    let location = table_string_field(table, "url").or_else(|| {
        table
            .raw_get::<Option<String>>(1)
            .ok()
            .flatten()
            .filter(|text| plugins::is_shorthand(text))
    })?;
    let mut pins = [
        ("branch", Pin::Branch as fn(String) -> Pin),
        ("tag", Pin::Tag),
        ("commit", Pin::Commit),
    ]
    .into_iter()
    .filter_map(|(field, pin)| table_string_field(table, field).map(pin));
    let pin = pins.next().unwrap_or_default();
    if pins.next().is_some() {
        return Some(Err(anyhow::anyhow!(
            "{location}: use only one of branch, tag and commit"
        )));
    }
    Some(shared.git_repo(&location, pin))
}

/// Add the plugins an entry enables from its repository. `list` is the
/// entry's `plugins`; without one the repository must hold a single plugin.
fn process_repo(
    lua: &Lua,
    repo: anyhow::Result<Repo>,
    list: Option<Table>,
    enabled: bool,
    opts: Option<Value>,
    shared: &Shared,
    specs: &mut Vec<Spec>,
) {
    let report = |message: String| shared.diagnostic(Some(INIT_OWNER), message);
    let repo = match repo {
        Ok(repo) => repo,
        Err(error) => return report(format!("{error:#}")),
    };
    {
        let mut repos = shared.repos.lock().unwrap();
        match repos.iter().find(|known| known.root == repo.root) {
            Some(known) if known.source != repo.source => {
                drop(repos);
                return report(format!(
                    "{} is listed twice with different settings; the first one is used",
                    repo.name
                ));
            }
            Some(_) => {}
            None => repos.push(repo.clone()),
        }
    }
    if !enabled {
        return;
    }
    if !repo.is_installed() {
        return report(match repo.source {
            Source::Local => format!("there is no folder '{}'", repo.root.display()),
            Source::Git { .. } => format!(
                "{} is not installed; run `mote plugins install`, then /reload",
                repo.name
            ),
        });
    }
    let manifest = match repo.manifest() {
        Ok(manifest) => manifest,
        Err(error) => return report(format!("{error:#}")),
    };
    let offered = || {
        manifest
            .plugins
            .keys()
            .map(String::as_str)
            .collect::<Vec<_>>()
            .join(", ")
    };
    let mut wanted: Vec<(String, bool, Option<Value>)> = Vec::new();
    match list {
        Some(list) => {
            for entry in list.sequence_values::<Value>() {
                match entry {
                    Ok(Value::String(name)) => {
                        wanted.push((name.to_string_lossy().to_string(), true, None));
                    }
                    Ok(Value::Table(entry)) => {
                        let name = table_string_field(&entry, "name")
                            .or_else(|| entry.raw_get::<Option<String>>(1).ok().flatten());
                        let what = match &name {
                            Some(name) => {
                                format!("{}: the entry for '{name}' in `plugins`", repo.name)
                            }
                            None => format!("{}: an entry in `plugins`", repo.name),
                        };
                        let enabled = entry_enabled(&entry, &what, Some(&PLUGIN_FIELDS), shared);
                        match name {
                            Some(name) => wanted.push((name, enabled, table_opts(&entry))),
                            None => report(format!("{}: a plugin entry has no name", repo.name)),
                        }
                    }
                    _ => report(format!("{}: `plugins` holds names or tables", repo.name)),
                }
            }
        }
        None if manifest.plugins.len() == 1 => {
            wanted.extend(
                manifest
                    .plugins
                    .keys()
                    .map(|name| (name.clone(), true, opts.clone())),
            );
        }
        None => {
            return report(format!(
                "{} holds several plugins; list the ones you want in `plugins`: {}",
                repo.name,
                offered()
            ));
        }
    }
    for (name, enabled, opts) in wanted {
        let Some(plugin) = manifest.plugins.get(&name) else {
            report(format!(
                "{} has no plugin '{name}'; it has: {}",
                repo.name,
                offered()
            ));
            continue;
        };
        let folder = repo.root.join(&plugin.path);
        let folder = std::fs::canonicalize(&folder).unwrap_or(folder);
        let path = folder.join("init.lua");
        if let Some(index) = spec_index(specs, &name) {
            if specs[index].path.as_ref() != Some(&path) {
                report(format!(
                    "{}: the name '{name}' is already used by another plugin",
                    repo.name
                ));
                continue;
            }
            specs[index].enabled = enabled;
            add_opts(lua, shared, &mut specs[index], opts);
            continue;
        }
        if assets::is_reserved_owner(&name) {
            report(format!(
                "{}: the name '{name}' is reserved for Mote",
                repo.name
            ));
            continue;
        }
        let source = match std::fs::read_to_string(&path) {
            Ok(source) => source,
            Err(error) => {
                report(format!("cannot read '{}': {error}", path.display()));
                continue;
            }
        };
        shared
            .plugin_folders
            .lock()
            .unwrap()
            .insert(name.clone(), folder);
        specs.push(Spec {
            owner: name,
            path: Some(path),
            source: Some(source),
            inline: None,
            enabled,
            opts: None,
            needs: plugin.needs.clone(),
        });
        add_opts(lua, shared, specs.last_mut().expect("just added"), opts);
    }
}

/// Order specs so that what a plugin needs is set up first, otherwise keeping
/// the written order. A plugin whose needs cannot be met is switched off.
pub(super) fn order_by_needs(specs: Vec<Spec>, shared: &Shared) -> Vec<Spec> {
    #[derive(Clone, Copy, PartialEq)]
    enum Mark {
        New,
        Open,
        Done,
        Off,
    }
    fn visit(
        index: usize,
        specs: &[Spec],
        marks: &mut [Mark],
        order: &mut Vec<usize>,
        shared: &Shared,
    ) {
        marks[index] = Mark::Open;
        let spec = &specs[index];
        let mut usable = spec.enabled;
        for need in spec.needs.iter().filter(|_| spec.enabled) {
            let problem = match spec_index(specs, need) {
                None => Some("which is not enabled in init.lua"),
                Some(other) => {
                    if marks[other] == Mark::New {
                        visit(other, specs, marks, order, shared);
                    }
                    match marks[other] {
                        Mark::Open => Some("which needs it in turn"),
                        Mark::Off => Some("which is off"),
                        Mark::New | Mark::Done => None,
                    }
                }
            };
            if let Some(problem) = problem {
                shared.diagnostic(
                    Some(&spec.owner),
                    format!("not loaded: it needs '{need}', {problem}"),
                );
                usable = false;
            }
        }
        marks[index] = if usable { Mark::Done } else { Mark::Off };
        order.push(index);
    }
    let mut marks = vec![Mark::New; specs.len()];
    let mut order = Vec::with_capacity(specs.len());
    for index in 0..specs.len() {
        if marks[index] == Mark::New {
            visit(index, &specs, &mut marks, &mut order, shared);
        }
    }
    let mut slots: Vec<Option<Spec>> = specs.into_iter().map(Some).collect();
    order
        .into_iter()
        .map(|index| {
            let mut spec = slots[index].take().expect("each spec is placed once");
            spec.enabled = marks[index] == Mark::Done;
            spec
        })
        .collect()
}

pub(super) fn expand_value(
    lua: &Lua,
    value: &Value,
    base_dir: &Path,
    init_env: &Table,
    bundled: &BTreeMap<String, String>,
    shared: &Shared,
    specs: &mut Vec<Spec>,
) {
    SpecResolver {
        lua,
        init_env,
        bundled,
        shared,
        specs,
        visited: BTreeSet::new(),
    }
    .process_value(value, base_dir, 0);
}
