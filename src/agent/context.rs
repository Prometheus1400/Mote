//! Context preparation support: bundled Lua sources, Rust
//! file and skill primitives for guidance contributors, validation
//! of manager-selected items, and the [`LuaContextManager`] adapter.
//!
//! Lua contract: `mote.context.register({select, compact})` (role
//! `context.manager`, exports `context.select`/`context.compact`),
//! `mote.prompt.register_builder(fn)` (role `prompt.builder`, export
//! `prompt.build`), `mote.prompt.register_contributor(fn, options)`
//! (export `prompt.contribute`), host services
//! `mote.history.bound/read/latest/boundaries/record_extension`,
//! `mote.tokens.estimate/estimate_message`, `mote.model.request({model?, input})`,
//! `mote.json.encode/decode/array`, and `mote.discovery`/`mote.env`/`mote.fs`
//! APIs installed by [`install_api`] (stateless primitives;
//! caching lives in the Lua contributors, per VM).
//!
//! Rust owns the summary owner: drafts from Lua always get the selected
//! manager's owner overwritten, and coverage beyond the bound is
//! rejected. Request-only select items are never appended.

use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use serde_json::json;

use crate::contracts::{
    Appender, CompactContext, ContextManager, Entry, ExtensionEntry, Fault, Item, ItemData,
    JsonValue, Limits, Pending, Pos, PrepareContext, ResultOf, SUMMARY_KIND, SummaryDraft,
};
use crate::extensions::runtime::{CallbackKind, HostHandle, HostServices, InvokeRequest};
use mlua::LuaSerdeExt as _;

pub const BUNDLED_CONTEXT_OWNER: &str = "bundled.context";
pub const BUNDLED_PROMPT_OWNER: &str = "bundled.prompt";
pub const BUNDLED_PROJECT_GUIDANCE_OWNER: &str = "bundled.project-guidance";
pub const BUNDLED_SKILL_GUIDANCE_OWNER: &str = "bundled.skill-guidance";

/// Bundled context sources as `(owner, source)` for
/// `extensions::host::load`, through the unified 6A asset loader
/// (debug: disk on every call so idle reload sees edits; release:
/// embedded only).
pub fn bundled() -> Vec<(String, String)> {
    bundled_with(&crate::extensions::assets::BundledSources::default_mode())
}

/// [`bundled`] over an explicit source set (tests point the disk
/// mode at a temporary tree; the same loader serves both).
pub fn bundled_with(sources: &crate::extensions::assets::BundledSources) -> Vec<(String, String)> {
    sources.specs_for(&[
        BUNDLED_CONTEXT_OWNER,
        BUNDLED_PROMPT_OWNER,
        BUNDLED_PROJECT_GUIDANCE_OWNER,
        BUNDLED_SKILL_GUIDANCE_OWNER,
    ])
}

/// [`bundled`] with the disk mode rooted at `root` (a `bundled/`
/// shaped temporary tree in tests).
pub fn bundled_with_root(root: &Path) -> Vec<(String, String)> {
    bundled_with(&crate::extensions::assets::BundledSources::with_disk_root(
        root.to_path_buf(),
    ))
}

#[derive(Clone, Debug, PartialEq)]
pub struct ModelInfo {
    pub model: String,
    pub connection: String,
    pub limits: Limits,
}

impl ModelInfo {
    pub fn new(
        model: impl Into<String>,
        connection: impl Into<String>,
        limits: Limits,
    ) -> ModelInfo {
        ModelInfo {
            model: model.into(),
            connection: connection.into(),
            limits,
        }
    }

    pub(crate) fn json(&self) -> JsonValue {
        json!({
            "model": self.model,
            "connection": self.connection,
            "limits": {
                "window": self.limits.window,
                "reserve": self.limits.reserve,
                "framing": self.limits.framing,
            },
        })
    }
}

/// The most `mote.fs.read_text` returns, and is read of a `SKILL.md`.
const MAX_TEXT_BYTES: u64 = 128 * 1024;

/// Install the `mote.discovery`, `mote.env`, and `mote.fs` helpers on the host `mote` table,
/// resolving the user home from `$HOME`. Called once per owner
/// (re)build. The primitives are stateless — every call recomputes —
/// so a rebuilt VM never inherits stale results; caching, where a
/// contributor wants it, lives in that contributor's Lua state.
pub fn install_api(lua: &mlua::Lua, mote: &mlua::Table) -> mlua::Result<()> {
    install_api_with_home(lua, mote, home_dir())
}

/// [`install_api`] with an explicit home directory (tests and
/// embedding hosts inject fixture homes; nothing here reads `$HOME`
/// unless the caller passes it in).
pub fn install_api_with_home(
    lua: &mlua::Lua,
    mote: &mlua::Table,
    home: Option<PathBuf>,
) -> mlua::Result<()> {
    let discovery = lua.create_table()?;
    let env = lua.create_table()?;
    let fs = lua.create_table()?;

    discovery.set(
        "project_dirs",
        lua.create_function(move |lua, root: Option<String>| {
            let root = directory_or_current(root.as_deref());
            let value = JsonValue::Array(
                project_dirs_list(&root)
                    .iter()
                    .map(|d| JsonValue::String(d.display().to_string()))
                    .collect(),
            );
            lua.to_value(&value)
        })?,
    )?;

    discovery.set(
        "list_skills",
        lua.create_function(move |lua, dir: String| {
            let value = JsonValue::Array(list_skills_in(Path::new(&dir)));
            lua.to_value(&value)
        })?,
    )?;

    env.set(
        "home",
        lua.create_function(move |_lua, (): ()| {
            Ok(home.as_deref().map(|h| h.display().to_string()))
        })?,
    )?;

    fs.set(
        "read_text",
        lua.create_function(move |_lua, (path, limit): (String, Option<u64>)| {
            let limit = limit.unwrap_or(MAX_TEXT_BYTES).min(MAX_TEXT_BYTES);
            Ok(read_bounded(Path::new(&path), limit))
        })?,
    )?;

    fs.set(
        "list",
        lua.create_function(|lua, path: String| {
            list_folder(Path::new(&path))
                .map(|entries| lua.to_value(&entries))
                .transpose()
        })?,
    )?;

    env.set(
        "cwd",
        lua.create_function(move |_lua, (): ()| {
            Ok(std::env::current_dir()
                .map(|path| path.display().to_string())
                .unwrap_or_default())
        })?,
    )?;

    env.set(
        "platform",
        lua.create_function(|_lua, (): ()| Ok(std::env::consts::OS))?,
    )?;

    mote.set("discovery", discovery)?;
    mote.set("env", env)?;
    mote.set("fs", fs)?;
    Ok(())
}

fn directory_or_current(explicit: Option<&str>) -> PathBuf {
    if let Some(root) = explicit
        && !root.is_empty()
    {
        return PathBuf::from(root);
    }
    std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."))
}

/// Directories from the project root down to `root` (inclusive). The
/// project root is the nearest ancestor of `root` (including `root`
/// itself) containing a `.git` entry (directory or file); without one
/// the walk stops at `root` itself. The walk never reaches the
/// filesystem root beyond the project, so unrelated files above the
/// project are never loaded.
fn project_dirs_list(root: &Path) -> Vec<PathBuf> {
    let mut dirs: Vec<PathBuf> = Vec::new();
    let mut current = Some(root);
    let mut found_git = false;
    while let Some(dir) = current {
        dirs.push(dir.to_path_buf());
        if dir.join(".git").exists() {
            found_git = true;
            break;
        }
        current = dir.parent();
    }
    if !found_git {
        return vec![root.to_path_buf()];
    }
    dirs.reverse();
    dirs
}

/// Skills directly under `skills_dir`: each sorted subdirectory with a bounded `SKILL.md`, parsed for name/description.
fn list_skills_in(skills_dir: &Path) -> Vec<JsonValue> {
    let Ok(entries) = std::fs::read_dir(skills_dir) else {
        return Vec::new();
    };
    let mut subdirs: Vec<PathBuf> = entries
        .filter_map(|entry| entry.ok().map(|e| e.path()))
        .filter(|path| path.is_dir())
        .collect();
    subdirs.sort();
    let mut skills = Vec::new();
    for subdir in subdirs {
        let skill_file = subdir.join("SKILL.md");
        let Some(text) = read_bounded(&skill_file, MAX_TEXT_BYTES) else {
            continue;
        };
        let dir_name = subdir
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_default();
        let (name, description) = parse_skill_metadata(&text, &dir_name);
        skills.push(json!({
            "name": name,
            "description": description,
            "path": skill_file.display().to_string(),
        }));
    }
    skills
}

/// What `folder` holds, by name. A link counts as what it leads to. `None`
/// when the folder cannot be read.
fn list_folder(folder: &Path) -> Option<JsonValue> {
    let mut entries: Vec<(String, bool)> = std::fs::read_dir(folder)
        .ok()?
        .filter_map(Result::ok)
        .map(|entry| {
            let name = entry.file_name().to_string_lossy().into_owned();
            (name, entry.path().is_dir())
        })
        .collect();
    entries.sort();
    let entry = |(name, folder)| json!({ "name": name, "folder": folder });
    Some(entries.into_iter().map(entry).collect())
}

fn read_bounded(path: &Path, limit: u64) -> Option<String> {
    let mut file = std::fs::File::open(path).ok()?;
    let mut bytes = Vec::new();
    file.by_ref().take(limit).read_to_end(&mut bytes).ok()?;
    Some(String::from_utf8_lossy(&bytes).into_owned())
}

fn home_dir() -> Option<PathBuf> {
    std::env::var_os("HOME")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
}

fn parse_skill_metadata(text: &str, fallback_name: &str) -> (String, String) {
    let mut name = String::new();
    let mut description = String::new();
    let trimmed = text.trim_start();
    if let Some(rest) = trimmed.strip_prefix("---") {
        let end = rest.find("\n---").unwrap_or(rest.len());
        for line in rest[..end].lines() {
            if let Some(value) = line.strip_prefix("name:") {
                name = clean_metadata_value(value);
            } else if let Some(value) = line.strip_prefix("description:") {
                description = clean_metadata_value(value);
            }
        }
    }
    if name.is_empty() {
        name = fallback_name.to_string();
    }
    (name, description)
}

fn clean_metadata_value(value: &str) -> String {
    let value = value.trim();
    let value = value
        .strip_prefix('"')
        .and_then(|v| v.strip_suffix('"'))
        .or_else(|| value.strip_prefix('\'').and_then(|v| v.strip_suffix('\'')))
        .unwrap_or(value);
    value.trim().to_string()
}

pub fn validate_items(items: &[Item], through: Pos) -> ResultOf<()> {
    for item in items {
        let (first, last) = match item {
            Item::History(first, last) => (*first, *last),
            Item::Prefixed(pos, _) => (*pos, *pos),
            Item::New(_) => continue,
        };
        if first == 0 || last < first || last > through {
            return Err(Fault::Invalid(format!(
                "context manager selected history {first}..={last} outside bound {through}"
            )));
        }
    }
    Ok(())
}

pub fn append_summary(
    append: &Arc<dyn Appender>,
    draft: SummaryDraft,
) -> Pending<'static, ResultOf<Pos>> {
    let append = append.clone();
    Box::pin(async move {
        let pos = append
            .append(Entry::Extension(ExtensionEntry {
                owner: draft.owner.clone(),
                kind: SUMMARY_KIND.to_string(),
                payload: json!({
                    "covered_through": draft.covered_through,
                    "summary": draft.payload,
                }),
            }))
            .await?;
        Ok(pos)
    })
}

/// Run manual compaction and append a successful draft, always stamping
/// the manager's own owner. `None` when nothing was compacted.
pub fn compact_and_append(
    manager: Arc<dyn ContextManager>,
    append: Arc<dyn Appender>,
    ctx: CompactContext,
) -> Pending<'static, ResultOf<Option<Pos>>> {
    let through = ctx.through;
    Box::pin(async move {
        let Some(mut draft) = manager.compact(ctx).await? else {
            return Ok(None);
        };
        draft.owner = manager.owner().to_string();
        if draft.covered_through == 0 || draft.covered_through > through {
            return Err(Fault::Invalid(format!(
                "summary covered_through {} outside bound {through}",
                draft.covered_through
            )));
        }
        append_summary(&append, draft).await.map(Some)
    })
}

pub struct FnAppender<F>
where
    F: Fn(Entry) -> Pending<'static, ResultOf<Pos>> + Send + Sync,
{
    inner: F,
}

impl<F> FnAppender<F>
where
    F: Fn(Entry) -> Pending<'static, ResultOf<Pos>> + Send + Sync,
{
    pub fn new(inner: F) -> FnAppender<F> {
        FnAppender { inner }
    }
}

impl<F> Appender for FnAppender<F>
where
    F: Fn(Entry) -> Pending<'static, ResultOf<Pos>> + Send + Sync,
{
    fn append(&self, entry: Entry) -> Pending<'_, ResultOf<Pos>> {
        (self.inner)(entry)
    }
}

pub fn fn_appender<F>(inner: F) -> Arc<dyn Appender>
where
    F: Fn(Entry) -> Pending<'static, ResultOf<Pos>> + Send + Sync + 'static,
{
    Arc::new(FnAppender::new(inner))
}

/// Per-turn appender over the turn's `ActiveTurn::record`.
pub struct TurnAppender(pub Arc<dyn crate::contracts::ActiveTurn>);

impl Appender for TurnAppender {
    fn append(&self, entry: Entry) -> Pending<'_, ResultOf<Pos>> {
        Box::pin(async move { Ok(self.0.record(entry).await?.pos) })
    }
}

pub fn turn_appender(turn: Arc<dyn crate::contracts::ActiveTurn>) -> Arc<dyn Appender> {
    Arc::new(TurnAppender(turn))
}

pub struct LuaContextManager {
    host: HostHandle,
    owner: String,
    model_info: Option<ModelInfo>,
}

impl LuaContextManager {
    pub fn new(host: HostHandle, owner: impl Into<String>) -> LuaContextManager {
        LuaContextManager {
            host,
            owner: owner.into(),
            model_info: None,
        }
    }

    pub fn with_model_info(mut self, info: ModelInfo) -> LuaContextManager {
        self.model_info = Some(info);
        self
    }

    fn model_json(&self) -> JsonValue {
        self.model_info
            .as_ref()
            .map(ModelInfo::json)
            .unwrap_or(JsonValue::Null)
    }

    fn services_for_select(&self, ctx: &PrepareContext) -> HostServices {
        let mut services =
            HostServices::new(ctx.generation, ctx.cancel.clone(), ctx.estimator.clone());
        services.history = Some(ctx.view.clone());
        services.appender = Some(ctx.append.clone());
        services.direct_model = Some(ctx.direct_model.clone());
        services
    }

    fn services_for_compact(&self, ctx: &CompactContext) -> HostServices {
        let mut services =
            HostServices::new(ctx.generation, ctx.cancel.clone(), ctx.estimator.clone());
        services.history = Some(ctx.view.clone());
        services.direct_model = Some(ctx.direct_model.clone());
        services
    }
}

impl ContextManager for LuaContextManager {
    fn owner(&self) -> &str {
        &self.owner
    }

    fn select(&self, ctx: PrepareContext) -> Pending<'_, ResultOf<Vec<Item>>> {
        let host = self.host.clone();
        let owner = self.owner.clone();
        let mut services = self.services_for_select(&ctx);
        services.generation = ctx.generation;
        let args = vec![json!({
            "session_id": ctx.session_id,
            "generation": ctx.generation,
            "owner": self.owner,
            "through": ctx.through,
            "guidance": ctx.guidance,
            "remaining_tokens": ctx.remaining_tokens,
            "overflow": ctx.overflow,
            "tools": ctx.tools,
            "model": self.model_json(),
        })];
        let req = InvokeRequest::new(
            ctx.generation,
            ctx.cancel,
            owner,
            "context.select",
            CallbackKind::ContextSelect,
            args,
        )
        .with_services(services);
        Box::pin(async move {
            let value: JsonValue = host.invoke(req).await?;
            let data: Vec<ItemData> = serde_json::from_value(value).map_err(|err| {
                Fault::extension(
                    "context",
                    format!("manager returned invalid selection: {err}"),
                )
            })?;
            data.into_iter()
                .map(Item::try_from)
                .collect::<ResultOf<Vec<Item>>>()
        })
    }

    fn compact(&self, ctx: CompactContext) -> Pending<'_, ResultOf<Option<SummaryDraft>>> {
        let host = self.host.clone();
        let owner = self.owner.clone();
        let through = ctx.through;
        let mut services = self.services_for_compact(&ctx);
        services.generation = ctx.generation;
        let args = vec![json!({
            "session_id": ctx.session_id,
            "generation": ctx.generation,
            "owner": self.owner,
            "through": ctx.through,
            "remaining_tokens": ctx.remaining_tokens,
            "model": self.model_json(),
        })];
        let req = InvokeRequest::new(
            ctx.generation,
            ctx.cancel,
            owner.clone(),
            "context.compact",
            CallbackKind::ContextCompact,
            args,
        )
        .with_services(services);
        Box::pin(async move {
            let value: JsonValue = host.invoke(req).await?;
            if value.is_null() {
                return Ok(None);
            }
            let mut draft: SummaryDraft = serde_json::from_value(value).map_err(|err| {
                Fault::extension(
                    "context",
                    format!("manager returned invalid summary: {err}"),
                )
            })?;
            draft.owner = owner;
            if draft.covered_through == 0 || draft.covered_through > through {
                return Err(Fault::Invalid(format!(
                    "summary covered_through {} outside bound {through}",
                    draft.covered_through
                )));
            }
            Ok(Some(draft))
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::contracts::{
        Call, CancelToken, CharEstimator, DirectModel, DirectRequest, HistoryView, MessageData,
        Outcome, Record, Reply, Status, TokenEstimator,
    };
    use crate::extensions::runtime::{VmOwner, spawn_owner};
    use std::collections::VecDeque;
    use std::sync::Mutex;
    use std::sync::atomic::{AtomicBool, Ordering};

    struct CannedOwner {
        replies: Arc<Mutex<VecDeque<JsonValue>>>,
        seen: Arc<Mutex<Vec<(String, String)>>>,
    }

    impl VmOwner for CannedOwner {
        fn invoke(&mut self, req: InvokeRequest) -> Pending<'static, ResultOf<JsonValue>> {
            self.seen.lock().unwrap().push((req.owner, req.export));
            let reply = self
                .replies
                .lock()
                .unwrap()
                .pop_front()
                .unwrap_or(JsonValue::Null);
            Box::pin(async move { Ok(reply) })
        }
    }

    struct StaticView {
        records: Vec<Record>,
        bound: Pos,
    }

    impl HistoryView for StaticView {
        fn read(&self, first: Pos, last: Pos) -> Pending<'_, ResultOf<Vec<Record>>> {
            let records = self
                .records
                .iter()
                .filter(|r| r.pos >= first && r.pos <= last)
                .cloned()
                .collect();
            Box::pin(async move { Ok(records) })
        }
        fn bound(&self) -> Pos {
            self.bound
        }
    }

    struct NoModel;

    impl DirectModel for NoModel {
        fn request(
            &self,
            _req: DirectRequest,
            _cancel: CancelToken,
        ) -> Pending<'_, ResultOf<Reply>> {
            Box::pin(async move { Err(Fault::Model(crate::contracts::Stop::Failed.into())) })
        }
    }

    fn record(pos: Pos, entry: Entry) -> Record {
        Record { pos, entry }
    }

    fn compact_ctx(host: &HostHandle, through: Pos) -> CompactContext {
        CompactContext {
            session_id: "s1".into(),
            generation: host.generation(),
            cancel: host.cancel_token(),
            view: Arc::new(StaticView {
                records: vec![record(1, Entry::User("hello".into()))],
                bound: through,
            }),
            through,
            remaining_tokens: 100,
            estimator: Arc::new(CharEstimator),
            direct_model: Arc::new(NoModel),
        }
    }

    #[tokio::test]
    async fn compact_owner_cannot_be_forged() {
        let seen = Arc::new(Mutex::new(Vec::new()));
        let host = spawn_owner(CannedOwner {
            replies: Arc::new(Mutex::new(VecDeque::from([json!({
                "owner": "mallory",
                "covered_through": 1,
                "payload": "sum",
            })]))),
            seen: seen.clone(),
        });
        let manager = LuaContextManager::new(host.clone(), BUNDLED_CONTEXT_OWNER);
        let draft = manager
            .compact(compact_ctx(&host, 1))
            .await
            .unwrap()
            .unwrap();
        assert_eq!(draft.owner, BUNDLED_CONTEXT_OWNER);
        assert_eq!(draft.covered_through, 1);
        assert_eq!(draft.payload, json!("sum"));
        assert_eq!(
            *seen.lock().unwrap(),
            vec![(
                BUNDLED_CONTEXT_OWNER.to_string(),
                "context.compact".to_string()
            )]
        );
    }

    #[tokio::test]
    async fn compact_covering_beyond_bound_is_rejected() {
        let host = spawn_owner(CannedOwner {
            replies: Arc::new(Mutex::new(VecDeque::from([json!({
                "owner": "bundled.context",
                "covered_through": 9,
                "payload": "sum",
            })]))),
            seen: Arc::new(Mutex::new(Vec::new())),
        });
        let manager = LuaContextManager::new(host.clone(), BUNDLED_CONTEXT_OWNER);
        let err = manager.compact(compact_ctx(&host, 2)).await.unwrap_err();
        assert!(matches!(err, Fault::Invalid(_)), "{err:?}");
    }

    #[test]
    fn validate_items_rejects_out_of_range_history() {
        assert!(validate_items(&[Item::History(1, 2)], 2).is_ok());
        assert!(matches!(
            validate_items(&[Item::History(1, 3)], 2),
            Err(Fault::Invalid(_))
        ));
        assert!(matches!(
            validate_items(&[Item::History(0, 1)], 2),
            Err(Fault::Invalid(_))
        ));
        assert!(matches!(
            validate_items(&[Item::History(2, 1)], 2),
            Err(Fault::Invalid(_))
        ));
    }

    fn write_file(root: &Path, path: &str, text: &str) {
        let path = root.join(path);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    }

    fn skill(name: &str, description: &str) -> String {
        format!("---\nname: {name}\ndescription: {description}\n---\nbody\n")
    }

    #[test]
    fn the_primitives_scan_and_read_exactly_what_they_are_given() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        write_file(root, "shared/fmt/SKILL.md", &skill("fmt", "Format"));
        write_file(root, "shared/.agents/skills/no/SKILL.md", &skill("no", ""));
        write_file(root, "text", "0123456789");
        write_file(root, "big", &"x".repeat(200 * 1024));
        let lua = mlua::Lua::new();
        let mote = lua.create_table().unwrap();
        install_api_with_home(&lua, &mote, None).unwrap();
        lua.globals().set("mote", mote).unwrap();
        lua.globals()
            .set("root", root.display().to_string())
            .unwrap();
        let seen: mlua::Value = lua
            .load(
                r#"return {
                    skills = mote.discovery.list_skills(root .. "/shared"),
                    nothing = #mote.discovery.list_skills(root .. "/missing"),
                    whole = mote.fs.read_text(root .. "/text"),
                    part = mote.fs.read_text(root .. "/text", 4),
                    none = mote.fs.read_text(root .. "/text", 0),
                    capped = #mote.fs.read_text(root .. "/big", 1000000),
                    negative = pcall(mote.fs.read_text, root .. "/text", -1),
                    discover = mote.discovery.discover == nil,
                }"#,
            )
            .eval()
            .unwrap();
        let seen: JsonValue = lua.from_value(seen).unwrap();
        let path = root.join("shared/fmt/SKILL.md").display().to_string();
        assert_eq!(
            seen["skills"],
            json!([{ "name": "fmt", "description": "Format", "path": path }])
        );
        assert_eq!(seen["nothing"], 0);
        assert_eq!(seen["whole"], "0123456789");
        assert_eq!(seen["part"], "0123");
        assert_eq!(seen["none"], "");
        assert_eq!(seen["capped"], MAX_TEXT_BYTES);
        assert_eq!(seen["negative"], false);
        assert_eq!(seen["discover"], true);
    }

    // ---- Real-Lua harness: host stubs around the bundled sources. ----

    struct Harness {
        lua: mlua::Lua,
        _home: tempfile::TempDir,
        records: Arc<Mutex<Vec<Record>>>,
        reads: Arc<Mutex<Vec<(Pos, Pos)>>>,
        boundary_calls: Arc<Mutex<Vec<Vec<Pos>>>>,
        recorded: Arc<Mutex<Vec<(String, JsonValue)>>>,
        model_calls: Arc<Mutex<Vec<JsonValue>>>,
        latest_error: Arc<AtomicBool>,
        record_error: Arc<AtomicBool>,
    }

    fn install_scripted_model(
        lua: &mlua::Lua,
        mote: &mlua::Table,
        scripted_summaries: Vec<&str>,
    ) -> Arc<Mutex<Vec<JsonValue>>> {
        let model_calls = Arc::new(Mutex::new(Vec::new()));
        let replies: Arc<Mutex<VecDeque<String>>> = Arc::new(Mutex::new(
            scripted_summaries.into_iter().map(str::to_string).collect(),
        ));
        let calls = Arc::clone(&model_calls);
        let model = lua.create_table().unwrap();
        model
            .set(
                "request",
                lua.create_function(move |lua, req: mlua::Value| {
                    let value: JsonValue = lua.from_value(req)?;
                    calls.lock().unwrap().push(value);
                    let text = replies.lock().unwrap().pop_front().ok_or_else(|| {
                        mlua::Error::RuntimeError("unexpected model request".to_string())
                    })?;
                    lua.to_value(&json!({ "text": text, "calls": [] }))
                })
                .unwrap(),
            )
            .unwrap();
        mote.set("model", model).unwrap();
        model_calls
    }

    fn install_json_stub(lua: &mlua::Lua, mote: &mlua::Table) {
        let array_fn = lua
            .create_function(move |lua, (): ()| lua.create_table())
            .unwrap();
        let json_table = lua.create_table().unwrap();
        json_table.set("array", array_fn).unwrap();
        json_table
            .set(
                "encode",
                lua.create_function(move |lua, value: mlua::Value| {
                    let json: JsonValue = lua.from_value(value)?;
                    Ok(serde_json::to_string(&json).unwrap())
                })
                .unwrap(),
            )
            .unwrap();
        json_table
            .set(
                "decode",
                lua.create_function(move |lua, text: String| {
                    let json: JsonValue = serde_json::from_str(&text)
                        .map_err(|e| mlua::Error::RuntimeError(e.to_string()))?;
                    lua.to_value(&json)
                })
                .unwrap(),
            )
            .unwrap();
        mote.set("json", json_table).unwrap();
    }

    fn harness(records: Vec<Record>, scripted_summaries: Vec<&str>) -> Harness {
        let home = tempfile::tempdir().unwrap();
        let lua = mlua::Lua::new();
        let mote = lua.create_table().unwrap();
        install_api_with_home(&lua, &mote, Some(home.path().to_path_buf())).unwrap();

        let reads = Arc::new(Mutex::new(Vec::new()));
        let boundary_calls = Arc::new(Mutex::new(Vec::new()));
        let shared_records = Arc::new(Mutex::new(records));
        let latest_error = Arc::new(AtomicBool::new(false));
        let record_error = Arc::new(AtomicBool::new(false));
        let history = lua.create_table().unwrap();
        {
            let records = Arc::clone(&shared_records);
            let reads = Arc::clone(&reads);
            history
                .set(
                    "read",
                    lua.create_function(move |lua, (first, last): (Pos, Pos)| {
                        reads.lock().unwrap().push((first, last));
                        let guard = records.lock().unwrap();
                        let data: Vec<crate::contracts::RecordData> = guard
                            .iter()
                            .filter(|r| r.pos >= first && r.pos <= last)
                            .map(crate::contracts::RecordData::from)
                            .collect();
                        lua.to_value(&data)
                    })
                    .unwrap(),
                )
                .unwrap();
        }
        {
            let records = Arc::clone(&shared_records);
            let latest_error_flag = Arc::clone(&latest_error);
            history
                .set(
                    "latest",
                    lua.create_function(move |lua, (owner, key): (String, String)| {
                        if latest_error_flag.load(Ordering::SeqCst) {
                            return Err(mlua::Error::RuntimeError("latest boom".to_string()));
                        }
                        let guard = records.lock().unwrap();
                        let found = guard.iter().rev().find(|r| match &r.entry {
                            Entry::Extension(ext) => {
                                ext.owner == owner && ext.payload.get(&key).is_some()
                            }
                            _ => false,
                        });
                        match found {
                            Some(record) => {
                                lua.to_value(&crate::contracts::RecordData::from(record))
                            }
                            None => Ok(mlua::Value::Nil),
                        }
                    })
                    .unwrap(),
                )
                .unwrap();
        }
        {
            let boundary_calls = Arc::clone(&boundary_calls);
            history
                .set(
                    "boundaries",
                    lua.create_function(move |lua, value: mlua::Value| {
                        let data: Vec<crate::contracts::RecordData> = lua.from_value(value)?;
                        let records: Vec<Record> = data.into_iter().map(Into::into).collect();
                        boundary_calls
                            .lock()
                            .unwrap()
                            .push(records.iter().map(|r| r.pos).collect());
                        let bounds = crate::store::history_boundaries(&records);
                        lua.to_value(&bounds)
                    })
                    .unwrap(),
                )
                .unwrap();
        }
        mote.set("history", history.clone()).unwrap();

        let recorded = Arc::new(Mutex::new(Vec::new()));
        {
            let recorded = Arc::clone(&recorded);
            let record_error_flag = Arc::clone(&record_error);
            history
                .set(
                    "record_extension",
                    lua.create_function(move |lua, (kind, payload): (String, mlua::Value)| {
                        if record_error_flag.load(Ordering::SeqCst) {
                            return Err(mlua::Error::RuntimeError(
                                "record_extension boom".to_string(),
                            ));
                        }
                        let json: JsonValue = lua.from_value(payload)?;
                        let mut guard = recorded.lock().unwrap();
                        guard.push((kind, json));
                        Ok(100 + guard.len() as u64)
                    })
                    .unwrap(),
                )
                .unwrap();
        }

        let tokens = lua.create_table().unwrap();
        tokens
            .set(
                "estimate",
                lua.create_function(move |_lua, text: String| Ok(text.len().div_ceil(4)))
                    .unwrap(),
            )
            .unwrap();
        tokens
            .set(
                "estimate_message",
                lua.create_function(move |lua, value: mlua::Value| {
                    let data: MessageData = lua.from_value(value)?;
                    let message: crate::contracts::Message = data.into();
                    Ok(CharEstimator.message(&message))
                })
                .unwrap(),
            )
            .unwrap();
        mote.set("tokens", tokens).unwrap();

        let model_calls = install_scripted_model(&lua, &mote, scripted_summaries);
        install_json_stub(&lua, &mote);

        crate::extensions::host::domain(&lua, &mote, "context")
            .unwrap()
            .set(
                "register",
                lua.create_function(move |lua, table: mlua::Table| {
                    let select: mlua::Function = table.get("select")?;
                    lua.set_named_registry_value("bundled_select", select)?;
                    if let Ok(compact) = table.get::<mlua::Function>("compact") {
                        lua.set_named_registry_value("bundled_compact", compact)?;
                    }
                    Ok(())
                })
                .unwrap(),
            )
            .unwrap();
        crate::extensions::host::domain(&lua, &mote, "prompt")
            .unwrap()
            .set(
                "register_builder",
                lua.create_function(move |lua, f: mlua::Function| {
                    lua.set_named_registry_value("bundled_prompt_fn", f)
                })
                .unwrap(),
            )
            .unwrap();
        crate::extensions::host::domain(&lua, &mote, "prompt")
            .unwrap()
            .set(
                "register_contributor",
                lua.create_function(move |lua, f: mlua::Function| {
                    let table: mlua::Result<mlua::Table> =
                        lua.named_registry_value("bundled_contribs");
                    let table = match table {
                        Ok(table) => table,
                        Err(_) => {
                            let table = lua.create_table()?;
                            lua.set_named_registry_value("bundled_contribs", table.clone())?;
                            table
                        }
                    };
                    let len: i64 = table.len()?;
                    table.raw_set(len + 1, f)
                })
                .unwrap(),
            )
            .unwrap();

        lua.globals().set("mote", mote).unwrap();
        Harness {
            lua,
            _home: home,
            records: shared_records,
            reads,
            boundary_calls,
            recorded,
            model_calls,
            latest_error,
            record_error,
        }
    }

    fn load_bundled(h: &Harness, owner: &str) {
        load_bundled_with_opts(h, owner, &json!({})).unwrap();
    }

    fn load_bundled_with_opts(
        h: &Harness,
        owner: &str,
        opts: &JsonValue,
    ) -> Result<(), mlua::Error> {
        let source = bundled()
            .into_iter()
            .find(|(o, _)| o == owner)
            .map(|(_, source)| source)
            .unwrap();
        let table: mlua::Table = h.lua.load(source).call(())?;
        let setup: mlua::Function = table.get("setup")?;
        let opts = h.lua.to_value(opts)?;
        setup.call::<()>(opts).map(|_| ())
    }

    fn call_registered(h: &Harness, name: &str, ctx: &JsonValue) -> JsonValue {
        call_registered_result(h, name, ctx).unwrap()
    }

    fn call_registered_result(
        h: &Harness,
        name: &str,
        ctx: &JsonValue,
    ) -> Result<JsonValue, mlua::Error> {
        let f: mlua::Function = h.lua.named_registry_value(name).unwrap();
        let arg = h.lua.to_value(ctx).unwrap();
        let value: mlua::Value = f.call(arg)?;
        h.lua.from_value(value)
    }

    fn select_ctx(through: Pos, remaining: usize) -> JsonValue {
        json!({
            "session_id": "s1",
            "generation": 1,
            "owner": BUNDLED_CONTEXT_OWNER,
            "through": through,
            "guidance": "guide",
            "remaining_tokens": remaining,
            "tools": [],
            "model": null,
        })
    }

    fn user(pos: Pos, text: &str) -> Record {
        record(pos, Entry::User(text.into()))
    }

    fn summary_record(pos: Pos, owner: &str, payload: JsonValue) -> Record {
        record(
            pos,
            Entry::Extension(ExtensionEntry {
                owner: owner.into(),
                kind: SUMMARY_KIND.into(),
                payload,
            }),
        )
    }

    fn select_ctx_with_owner(through: Pos, remaining: usize, owner: &str) -> JsonValue {
        let mut ctx = select_ctx(through, remaining);
        ctx["owner"] = json!(owner);
        ctx
    }

    fn select_ctx_without_guidance(through: Pos, remaining: usize) -> JsonValue {
        let mut ctx = select_ctx(through, remaining);
        ctx["guidance"] = json!("");
        ctx
    }

    #[test]
    fn lua_select_fits_without_compaction() {
        let h = harness(vec![user(1, "hello"), user(2, "world")], vec![]);
        load_bundled(&h, BUNDLED_CONTEXT_OWNER);
        let items = call_registered(&h, "bundled_select", &select_ctx(2, 1000));
        assert_eq!(items[0]["kind"], "new");
        assert_eq!(items[0]["message"]["text"], "guide");
        // Explicit messages from the cache, never history references
        // (Rust resolution must not re-read the range every step).
        assert_eq!(
            items[1],
            json!({"kind": "new", "message": {"kind": "conversation", "entry": {"kind": "user", "text": "hello"}}})
        );
        assert_eq!(items[2]["message"]["entry"]["text"], "world");
        assert!(items.as_array().unwrap().iter().all(|i| i["kind"] == "new"));
        assert!(h.model_calls.lock().unwrap().is_empty());
        assert!(h.recorded.lock().unwrap().is_empty());
        assert_eq!(*h.reads.lock().unwrap(), vec![(1, 2)]);
    }

    #[test]
    fn lua_select_warm_reads_are_incremental() {
        let h = harness(
            vec![user(1, "a"), user(2, "b"), user(3, "c"), user(4, "d")],
            vec![],
        );
        load_bundled(&h, BUNDLED_CONTEXT_OWNER);
        call_registered(&h, "bundled_select", &select_ctx(2, 1000));
        let items = call_registered(&h, "bundled_select", &select_ctx(4, 1000));
        assert_eq!(items.as_array().unwrap().len(), 5);
        assert!(items.as_array().unwrap().iter().all(|i| i["kind"] == "new"));
        assert_eq!(items[4]["message"]["entry"]["text"], "d");
        // Only incremental store reads across both warm steps; Rust
        // resolution receives explicit messages and reads nothing.
        assert_eq!(*h.reads.lock().unwrap(), vec![(1, 2), (3, 4)]);
    }

    #[test]
    fn lua_select_rewound_through_does_not_leak_records() {
        let h = harness(
            vec![user(1, "a"), user(2, "b"), user(3, "c"), user(4, "d")],
            vec![],
        );
        load_bundled(&h, BUNDLED_CONTEXT_OWNER);
        let items = call_registered(&h, "bundled_select", &select_ctx(4, 1000));
        assert_eq!(items.as_array().unwrap().len(), 5);
        // Same session, lower bound (rewound/forked history): the
        // manager must reset and re-read cold, never emitting the
        // cached records past the new bound.
        let items = call_registered(&h, "bundled_select", &select_ctx(2, 1000));
        assert_eq!(items.as_array().unwrap().len(), 3);
        assert_eq!(items[1]["message"]["entry"]["text"], "a");
        assert_eq!(items[2]["message"]["entry"]["text"], "b");
        assert_eq!(*h.reads.lock().unwrap(), vec![(1, 4), (1, 2)]);
        assert!(h.model_calls.lock().unwrap().is_empty());
    }

    #[test]
    fn lua_select_cold_start_uses_latest_summary() {
        let summary = record(
            2,
            Entry::Extension(ExtensionEntry {
                owner: BUNDLED_CONTEXT_OWNER.into(),
                kind: SUMMARY_KIND.into(),
                payload: json!({"covered_through": 1, "summary": "earlier work"}),
            }),
        );
        let h = harness(
            vec![user(1, "old"), summary, user(3, "next"), user(4, "more")],
            vec![],
        );
        load_bundled(&h, BUNDLED_CONTEXT_OWNER);
        let items = call_registered(&h, "bundled_select", &select_ctx(4, 1000));
        assert_eq!(*h.reads.lock().unwrap(), vec![(2, 4)]);
        assert_eq!(items[1]["kind"], "new");
        assert!(
            items[1]["message"]["text"]
                .as_str()
                .unwrap()
                .contains("earlier work")
        );
        assert_eq!(items[2]["message"]["entry"]["text"], "next");
        assert_eq!(items[3]["message"]["entry"]["text"], "more");
        assert!(h.model_calls.lock().unwrap().is_empty());
        assert!(h.boundary_calls.lock().unwrap().is_empty());
    }

    #[test]
    fn lua_automatic_compaction_preserves_groups_and_feedback() {
        let records = vec![
            user(1, &"o".repeat(80)),
            record(
                2,
                Entry::Assistant(Reply {
                    thinking: String::new(),
                    sources: Vec::new(),
                    effort: None,
                    replay: None,

                    usage: None,
                    metadata: None,
                    text: String::new(),
                    calls: vec![Call {
                        id: "r1".into(),
                        name: "read".into(),
                        args: "{}".into(),
                    }],
                }),
            ),
            record(
                3,
                Entry::Tool(Outcome {
                    children: Vec::new(),
                    images: Vec::new(),
                    id: "r1".into(),
                    status: Status::Succeeded,
                    content: "x".repeat(80),
                }),
            ),
            record(
                4,
                Entry::Extension(ExtensionEntry {
                    owner: "reviewer".into(),
                    kind: crate::contracts::FEEDBACK_KIND.into(),
                    payload: json!({"text": "cite the file"}),
                }),
            ),
            user(5, &"n".repeat(40)),
            record(
                6,
                Entry::Assistant(Reply {
                    thinking: String::new(),
                    sources: Vec::new(),
                    effort: None,
                    replay: None,

                    usage: None,
                    metadata: None,
                    text: "editing".into(),
                    calls: vec![Call {
                        id: "e1".into(),
                        name: "edit".into(),
                        args: "{}".into(),
                    }],
                }),
            ),
            record(
                7,
                Entry::Tool(Outcome {
                    children: Vec::new(),
                    images: Vec::new(),
                    id: "e1".into(),
                    status: Status::Succeeded,
                    content: "y".repeat(40),
                }),
            ),
        ];
        let h = harness(records, vec!["scripted summary"]);
        load_bundled(&h, BUNDLED_CONTEXT_OWNER);
        let items = call_registered(&h, "bundled_select", &select_ctx(7, 37));

        // Tiny budget: the recent window (50% net of guidance) keeps
        // only the e1 call group (positions 6..=7); the r1 group and
        // the following user turn stay intact inside the summary
        // input (cutoff 5), the older feedback is rendered as an
        // instruction there (not pinned verbatim), and no private
        // extension entry reaches the model.
        let calls = h.model_calls.lock().unwrap();
        assert_eq!(calls.len(), 1);
        let input = calls[0]["input"].as_array().unwrap();
        assert_eq!(
            input.len(),
            6,
            "instruction + user/asst/tool + feedback + last user: {input:?}"
        );
        assert_eq!(input[1]["entry"]["kind"], "user");
        assert_eq!(input[2]["entry"]["kind"], "assistant");
        assert_eq!(input[2]["entry"]["reply"]["calls"][0]["id"], "r1");
        assert_eq!(input[3]["entry"]["kind"], "tool");
        assert_eq!(input[3]["entry"]["outcome"]["id"], "r1");
        assert_eq!(input[4]["kind"], "instruction");
        assert!(input[4]["text"].as_str().unwrap().contains("cite the file"));
        assert_eq!(input[5]["entry"]["kind"], "user");
        assert!(input.iter().all(|m| m["entry"]["kind"] != "extension"));
        drop(calls);

        let recorded = h.recorded.lock().unwrap();
        assert_eq!(recorded.len(), 1);
        assert_eq!(recorded[0].0, SUMMARY_KIND);
        assert_eq!(recorded[0].1["covered_through"], 5);
        assert_eq!(recorded[0].1["summary"], "scripted summary");
        drop(recorded);

        assert!(
            items[1]["message"]["text"]
                .as_str()
                .unwrap()
                .contains("scripted summary")
        );
        assert_eq!(items.as_array().unwrap().len(), 4);
        assert_eq!(items[2]["message"]["entry"]["kind"], "assistant");
        assert_eq!(
            items[2]["message"]["entry"]["reply"]["calls"][0]["id"],
            "e1"
        );
        assert_eq!(items[3]["message"]["entry"]["kind"], "tool");
        assert!(items.as_array().unwrap().iter().all(|i| i["kind"] == "new"));
        // Safe cutoffs come from the host boundary service, once per
        // compaction over the cached records.
        assert_eq!(
            *h.boundary_calls.lock().unwrap(),
            vec![vec![1, 2, 3, 4, 5, 6, 7]]
        );
    }

    #[test]
    fn lua_manual_compact_returns_draft() {
        let records = vec![
            user(1, &"o".repeat(80)),
            user(2, &"p".repeat(80)),
            user(3, "tiny"),
            user(4, "tiny"),
            user(5, "tiny"),
        ];
        let h = harness(records, vec!["manual summary"]);
        load_bundled(&h, BUNDLED_CONTEXT_OWNER);
        let draft = call_registered(&h, "bundled_compact", &select_ctx(5, 50));
        assert_eq!(draft["covered_through"], 1);
        assert_eq!(draft["payload"], "manual summary");
        let calls = h.model_calls.lock().unwrap();
        assert_eq!(calls[0]["input"].as_array().unwrap().len(), 2);
    }

    #[test]
    fn lua_manual_compact_short_history_still_summarizes() {
        // One short turn with a huge window: manual compaction must
        // still fold everything before the final record.
        let records = vec![
            user(1, "make the change"),
            record(
                2,
                Entry::Assistant(Reply {
                    thinking: String::new(),
                    sources: Vec::new(),
                    effort: None,
                    replay: None,

                    usage: None,
                    metadata: None,
                    text: String::new(),
                    calls: vec![Call {
                        id: "r1".into(),
                        name: "read".into(),
                        args: "{}".into(),
                    }],
                }),
            ),
            record(
                3,
                Entry::Tool(Outcome {
                    children: Vec::new(),
                    images: Vec::new(),
                    id: "r1".into(),
                    status: Status::Succeeded,
                    content: "file contents".into(),
                }),
            ),
            record(
                4,
                Entry::Assistant(Reply {
                    thinking: String::new(),
                    sources: Vec::new(),
                    effort: None,
                    replay: None,

                    usage: None,
                    metadata: None,
                    text: "done".into(),
                    calls: Vec::new(),
                }),
            ),
        ];
        let h = harness(records, vec!["short summary"]);
        load_bundled(&h, BUNDLED_CONTEXT_OWNER);
        let draft = call_registered(&h, "bundled_compact", &select_ctx(4, 100_000));
        assert_eq!(draft["covered_through"], 3);
        assert_eq!(draft["payload"], "short summary");
        let calls = h.model_calls.lock().unwrap();
        assert_eq!(calls[0]["input"].as_array().unwrap().len(), 4);
    }

    #[test]
    fn lua_manual_summary_applies_to_next_warm_step() {
        let h = harness(
            vec![user(1, "a"), user(2, "b"), user(3, "c")],
            vec!["manual text"],
        );
        load_bundled(&h, BUNDLED_CONTEXT_OWNER);
        let draft = call_registered(&h, "bundled_compact", &select_ctx(3, 100_000));
        assert_eq!(draft["covered_through"], 2);
        // Rust appends the stamped summary at the next position.
        h.records.lock().unwrap().push(record(
            4,
            Entry::Extension(ExtensionEntry {
                owner: BUNDLED_CONTEXT_OWNER.into(),
                kind: SUMMARY_KIND.into(),
                payload: json!({"covered_through": 2, "summary": "manual text"}),
            }),
        ));
        let items = call_registered(&h, "bundled_select", &select_ctx(4, 100_000));
        assert!(
            items[1]["message"]["text"]
                .as_str()
                .unwrap()
                .contains("manual text")
        );
        assert_eq!(items[2]["message"]["entry"]["text"], "c");
        assert_eq!(items.as_array().unwrap().len(), 3);
        assert_eq!(*h.reads.lock().unwrap(), vec![(1, 3), (4, 4)]);
        assert_eq!(h.model_calls.lock().unwrap().len(), 1);
    }

    #[test]
    fn lua_ignores_malformed_summaries_without_dropping_history() {
        let wrong_kind = record(
            6,
            Entry::Extension(ExtensionEntry {
                owner: BUNDLED_CONTEXT_OWNER.into(),
                kind: "note".into(),
                payload: json!({"covered_through": 1, "summary": "wrong kind"}),
            }),
        );
        let h = harness(
            vec![
                summary_record(
                    1,
                    BUNDLED_CONTEXT_OWNER,
                    json!({"covered_through": "one", "summary": "non-integer"}),
                ),
                summary_record(
                    2,
                    BUNDLED_CONTEXT_OWNER,
                    json!({"covered_through": 2, "summary": "not before itself"}),
                ),
                summary_record(
                    3,
                    BUNDLED_CONTEXT_OWNER,
                    json!({"covered_through": 1, "summary": "  \n\t"}),
                ),
                summary_record(
                    4,
                    BUNDLED_CONTEXT_OWNER,
                    json!({"covered_through": 9, "summary": "beyond bound"}),
                ),
                summary_record(
                    5,
                    BUNDLED_CONTEXT_OWNER,
                    json!({"covered_through": 1, "summary": 5}),
                ),
                wrong_kind,
                user(7, "kept one"),
                user(8, "kept two"),
            ],
            vec![],
        );
        load_bundled(&h, BUNDLED_CONTEXT_OWNER);
        let items = call_registered(&h, "bundled_select", &select_ctx(8, 1000));
        assert_eq!(*h.reads.lock().unwrap(), vec![(1, 8)]);
        assert_eq!(items[0]["message"]["text"], "guide");
        assert_eq!(items[1]["message"]["entry"]["text"], "kept one");
        assert_eq!(items[2]["message"]["entry"]["text"], "kept two");
        assert_eq!(items.as_array().unwrap().len(), 3);
        assert!(h.recorded.lock().unwrap().is_empty());
        assert!(h.model_calls.lock().unwrap().is_empty());
    }

    #[test]
    fn lua_warm_malformed_summary_does_not_prune_history() {
        let h = harness(vec![user(1, "first"), user(2, "second")], vec![]);
        load_bundled(&h, BUNDLED_CONTEXT_OWNER);
        call_registered(&h, "bundled_select", &select_ctx(2, 1000));
        {
            let mut records = h.records.lock().unwrap();
            records.push(summary_record(
                3,
                BUNDLED_CONTEXT_OWNER,
                json!({"covered_through": 2, "summary": ""}),
            ));
            records.push(user(4, "fourth"));
        }
        let items = call_registered(&h, "bundled_select", &select_ctx(4, 1000));
        assert_eq!(*h.reads.lock().unwrap(), vec![(1, 2), (3, 4)]);
        assert_eq!(items[1]["message"]["entry"]["text"], "first");
        assert_eq!(items[2]["message"]["entry"]["text"], "second");
        assert_eq!(items[3]["message"]["entry"]["text"], "fourth");
        assert_eq!(items.as_array().unwrap().len(), 4);
    }

    #[test]
    fn lua_summary_adoption_uses_actual_ctx_owner() {
        let h = harness(
            vec![
                user(1, "old"),
                summary_record(
                    2,
                    BUNDLED_CONTEXT_OWNER,
                    json!({"covered_through": 1, "summary": "bundled only"}),
                ),
                user(3, "three"),
                user(4, "four"),
            ],
            vec![],
        );
        load_bundled(&h, BUNDLED_CONTEXT_OWNER);
        let custom = "custom.manager";
        let items = call_registered(
            &h,
            "bundled_select",
            &select_ctx_with_owner(4, 1000, custom),
        );
        assert_eq!(*h.reads.lock().unwrap(), vec![(1, 4)]);
        assert_eq!(items[1]["message"]["entry"]["text"], "old");
        assert_eq!(items[2]["message"]["entry"]["text"], "three");
        assert_eq!(items[3]["message"]["entry"]["text"], "four");

        {
            let mut records = h.records.lock().unwrap();
            records.push(summary_record(
                5,
                custom,
                json!({"covered_through": 3, "summary": "custom summary"}),
            ));
            records.push(user(6, "six"));
        }
        let items = call_registered(
            &h,
            "bundled_select",
            &select_ctx_with_owner(6, 1000, custom),
        );
        assert_eq!(*h.reads.lock().unwrap(), vec![(1, 4), (5, 6)]);
        assert!(
            items[1]["message"]["text"]
                .as_str()
                .unwrap()
                .contains("custom summary")
        );
        assert_eq!(items[2]["message"]["entry"]["text"], "four");
        assert_eq!(items[3]["message"]["entry"]["text"], "six");
    }

    #[test]
    fn lua_setup_validates_options() {
        let h = harness(vec![], vec![]);
        for opts in [
            json!("not a table"),
            json!({"unknown": true}),
            json!({"compact_at": 0}),
            json!({"compact_at": 1.5}),
            json!({"keep_recent": "half"}),
            json!({"manual_keep_recent": -0.1}),
        ] {
            assert!(
                load_bundled_with_opts(&h, BUNDLED_CONTEXT_OWNER, &opts).is_err(),
                "options should be rejected: {opts}"
            );
        }
        load_bundled(&h, BUNDLED_CONTEXT_OWNER);
    }

    #[test]
    fn lua_compact_at_option_controls_trigger() {
        let records = vec![
            user(1, &"a".repeat(40)),
            user(2, &"b".repeat(40)),
            user(3, &"c".repeat(40)),
        ];
        let h = harness(records.clone(), vec!["sum"]);
        load_bundled(&h, BUNDLED_CONTEXT_OWNER);
        call_registered(&h, "bundled_select", &select_ctx(3, 35));
        assert_eq!(h.model_calls.lock().unwrap().len(), 1);
        assert_eq!(h.recorded.lock().unwrap().len(), 1);

        let h = harness(records, vec!["sum"]);
        load_bundled_with_opts(&h, BUNDLED_CONTEXT_OWNER, &json!({"compact_at": 0.99})).unwrap();
        let items = call_registered(&h, "bundled_select", &select_ctx(3, 35));
        assert_eq!(items.as_array().unwrap().len(), 4);
        assert_eq!(items[1]["message"]["entry"]["text"], "a".repeat(40));
        assert_eq!(items[2]["message"]["entry"]["text"], "b".repeat(40));
        assert_eq!(items[3]["message"]["entry"]["text"], "c".repeat(40));
        assert!(h.model_calls.lock().unwrap().is_empty());
        assert!(h.recorded.lock().unwrap().is_empty());
    }

    #[test]
    fn lua_keep_recent_options_control_automatic_cutoff() {
        let records = vec![
            user(1, &"a".repeat(80)),
            user(2, &"b".repeat(80)),
            user(3, &"c".repeat(80)),
        ];
        let h = harness(records.clone(), vec!["sum"]);
        load_bundled(&h, BUNDLED_CONTEXT_OWNER);
        call_registered(&h, "bundled_select", &select_ctx(3, 65));
        assert_eq!(h.recorded.lock().unwrap()[0].1["covered_through"], 1);

        let h = harness(records, vec!["sum"]);
        load_bundled_with_opts(&h, BUNDLED_CONTEXT_OWNER, &json!({"keep_recent": 0.1})).unwrap();
        call_registered(&h, "bundled_select", &select_ctx(3, 65));
        assert_eq!(h.recorded.lock().unwrap()[0].1["covered_through"], 2);
    }

    #[test]
    fn lua_manual_keep_recent_option_controls_cutoff() {
        let records = vec![
            user(1, &"a".repeat(80)),
            user(2, &"b".repeat(80)),
            user(3, &"c".repeat(80)),
        ];
        let h = harness(records.clone(), vec!["sum"]);
        load_bundled(&h, BUNDLED_CONTEXT_OWNER);
        let draft = call_registered(&h, "bundled_compact", &select_ctx(3, 100));
        assert_eq!(draft["covered_through"], 1);

        let h = harness(records, vec!["sum"]);
        load_bundled_with_opts(
            &h,
            BUNDLED_CONTEXT_OWNER,
            &json!({"manual_keep_recent": 0.1}),
        )
        .unwrap();
        let draft = call_registered(&h, "bundled_compact", &select_ctx(3, 100));
        assert_eq!(draft["covered_through"], 2);
    }

    #[test]
    fn lua_select_counts_emitted_feedback_prefix() {
        let feedback = record(
            1,
            Entry::Extension(ExtensionEntry {
                owner: "reviewer".into(),
                kind: crate::contracts::FEEDBACK_KIND.into(),
                payload: json!({"text": "f".repeat(80)}),
            }),
        );
        let h = harness(
            vec![
                feedback,
                user(2, &"a".repeat(80)),
                user(3, &"b".repeat(80)),
                user(4, &"c".repeat(80)),
            ],
            vec!["structured summary"],
        );
        load_bundled(&h, BUNDLED_CONTEXT_OWNER);
        // Structured cost: feedback instruction (19-byte prefix + 80)
        // is ceil(99/4)=25, plus three 20-token users = 85 >
        // floor(99 * 0.85)=84, so compaction triggers. The old
        // heuristic (21 + 3*21 = 84) would not have triggered.
        let items = call_registered(&h, "bundled_select", &select_ctx_without_guidance(4, 99));
        assert_eq!(h.model_calls.lock().unwrap().len(), 1);
        let calls = h.model_calls.lock().unwrap();
        let input = calls[0]["input"].as_array().unwrap();
        assert_eq!(input.len(), 2);
        assert_eq!(input[1]["kind"], "instruction");
        assert!(
            input[1]["text"]
                .as_str()
                .unwrap()
                .starts_with("Workflow feedback: ")
        );
        drop(calls);
        assert_eq!(h.recorded.lock().unwrap()[0].1["covered_through"], 1);
        assert_eq!(items.as_array().unwrap().len(), 4);
    }

    #[test]
    fn lua_select_counts_emitted_summary_prefix() {
        let h = harness(
            vec![
                user(1, "old"),
                summary_record(
                    2,
                    BUNDLED_CONTEXT_OWNER,
                    json!({"covered_through": 1, "summary": "s".repeat(40)}),
                ),
                user(3, "tiny"),
                user(4, &"c".repeat(80)),
            ],
            vec!["new summary"],
        );
        load_bundled(&h, BUNDLED_CONTEXT_OWNER);
        // Emitted summary costs the exact message (prefix + 40 bytes) =
        // 22 tokens; old/new records cost 1+20. Total 43 exceeds
        // floor(40 * 0.85)=34, so compaction triggers. Ignoring the
        // prefix (10 + 1 + 20 = 31) would leave it uncompacted.
        let items = call_registered(&h, "bundled_select", &select_ctx_without_guidance(4, 40));
        assert_eq!(h.model_calls.lock().unwrap().len(), 1);
        assert_eq!(h.recorded.lock().unwrap()[0].1["covered_through"], 3);
        assert_eq!(items.as_array().unwrap().len(), 2);
        assert_eq!(items[1]["message"]["entry"]["text"], "c".repeat(80));
    }

    #[test]
    fn unusable_automatic_summary_is_never_saved_and_history_stays_whole() {
        for summary in ["  \n\t  ".to_string(), "z".repeat(1000)] {
            let h = harness(
                vec![
                    user(1, &"a".repeat(80)),
                    user(2, &"b".repeat(80)),
                    user(3, &"c".repeat(80)),
                ],
                vec![&summary],
            );
            load_bundled(&h, BUNDLED_CONTEXT_OWNER);
            let items = call_registered(&h, "bundled_select", &select_ctx(3, 30));
            assert_eq!(h.boundary_calls.lock().unwrap().len(), 1);
            assert_eq!(h.model_calls.lock().unwrap().len(), 1);
            assert!(h.recorded.lock().unwrap().is_empty());
            assert_eq!(items.as_array().unwrap().len(), 4);
            for (index, letter) in ["a", "b", "c"].iter().enumerate() {
                assert_eq!(
                    items[index + 1]["message"]["entry"]["text"],
                    letter.repeat(80)
                );
            }
        }
    }

    #[test]
    fn lua_latest_error_propagates() {
        let h = harness(vec![user(1, "a")], vec![]);
        load_bundled(&h, BUNDLED_CONTEXT_OWNER);
        h.latest_error.store(true, Ordering::SeqCst);
        let result = call_registered_result(&h, "bundled_select", &select_ctx(1, 1000));
        assert!(result.is_err(), "latest failure must not be swallowed");
    }

    #[test]
    fn lua_record_extension_error_propagates() {
        let records = vec![
            user(1, &"o".repeat(80)),
            user(2, &"p".repeat(80)),
            user(3, &"q".repeat(80)),
        ];
        let h = harness(records, vec!["sum"]);
        load_bundled(&h, BUNDLED_CONTEXT_OWNER);
        h.record_error.store(true, Ordering::SeqCst);
        let result = call_registered_result(&h, "bundled_select", &select_ctx(3, 35));
        assert!(result.is_err(), "record_extension failure must propagate");
        assert!(h.recorded.lock().unwrap().is_empty());
    }

    /// What the contributor `owner` says for `directory`.
    fn guidance(h: &Harness, owner: &str, directory: &Path) -> Option<String> {
        load_bundled(h, owner);
        let registered: mlua::Table = h.lua.named_registry_value("bundled_contribs").unwrap();
        let contribute: mlua::Function = registered.get(registered.len().unwrap()).unwrap();
        let ctx = json!({ "directory": directory.display().to_string() });
        contribute.call(h.lua.to_value(&ctx).unwrap()).unwrap()
    }

    fn project_files(files: &[(&Path, &str)]) -> String {
        let mut text = "Follow these files. Where two disagree, the later one counts.".to_string();
        for (path, rules) in files {
            text += &format!("\n\n<file path=\"{}\">\n{rules}\n</file>", path.display());
        }
        text
    }

    #[test]
    fn project_guidance_goes_from_home_through_the_root_to_the_directory() {
        let h = harness(vec![], vec![]);
        let home = h._home.path();
        write_file(home, "AGENTS.md", "home rules");
        let outer = tempfile::tempdir().unwrap();
        write_file(outer.path(), "AGENTS.md", "outside the project");
        let root = outer.path().join("repo");
        // A worktree has a file here, not a folder.
        write_file(&root, ".git", "gitdir: elsewhere");
        write_file(&root, "AGENTS.md", "root rules");
        write_file(&root, "a/AGENTS.md", "");
        write_file(&root, "a/b/AGENTS.md", "near rules");
        assert_eq!(
            guidance(&h, BUNDLED_PROJECT_GUIDANCE_OWNER, &root.join("a/b")).unwrap(),
            project_files(&[
                (&home.join("AGENTS.md"), "home rules"),
                (&root.join("AGENTS.md"), "root rules"),
                (&root.join("a/b/AGENTS.md"), "near rules")
            ])
        );
        // Without a repository, only the directory itself counts.
        let plain = outer.path().join("plain/sub");
        write_file(&plain, "AGENTS.md", "plain rules");
        write_file(outer.path(), "plain/AGENTS.md", "not this");
        assert_eq!(
            guidance(&h, BUNDLED_PROJECT_GUIDANCE_OWNER, &plain).unwrap(),
            project_files(&[
                (&home.join("AGENTS.md"), "home rules"),
                (&plain.join("AGENTS.md"), "plain rules")
            ])
        );
        // The home directory's file is read once when it is also the project.
        assert_eq!(
            guidance(&h, BUNDLED_PROJECT_GUIDANCE_OWNER, home).unwrap(),
            project_files(&[(&home.join("AGENTS.md"), "home rules")])
        );
    }

    #[test]
    fn project_guidance_is_bounded_per_file_and_in_files() {
        let h = harness(vec![], vec![]);
        let dir = tempfile::tempdir().unwrap();
        // The text also has the path, in which a letter can turn up by chance.
        write_file(dir.path(), "AGENTS.md", &"!".repeat(64 * 1024 + 100));
        let text = guidance(&h, BUNDLED_PROJECT_GUIDANCE_OWNER, dir.path()).unwrap();
        assert_eq!(text.matches('!').count(), 64 * 1024);

        let root = tempfile::tempdir().unwrap();
        write_file(root.path(), ".git", "");
        let mut deep = root.path().to_path_buf();
        for level in 1..=40 {
            write_file(&deep, "AGENTS.md", &format!("<{level}>"));
            deep.push("d");
        }
        let text = guidance(&h, BUNDLED_PROJECT_GUIDANCE_OWNER, deep.parent().unwrap()).unwrap();
        assert!(text.contains("<32>") && !text.contains("<33>"), "{text}");
    }

    #[test]
    fn skill_guidance_lists_the_nearest_of_a_name_in_order() {
        let h = harness(vec![], vec![]);
        let folder = |at: &str| format!(".agents/skills/{at}/SKILL.md");
        write_file(h._home.path(), &folder("fmt"), &skill("fmt", "from home"));
        write_file(h._home.path(), &folder("own"), &skill("own", "mine"));
        let root = tempfile::tempdir().unwrap();
        write_file(root.path(), ".git", "");
        write_file(root.path(), &folder("fmt"), &skill("fmt", "from root"));
        write_file(root.path(), &folder("zip"), &skill("zip", ""));
        let near = root.path().join("sub");
        write_file(&near, &folder("other"), &skill("fmt", "from sub"));
        let late = "-".repeat(130 * 1024) + &skill("late", "too far in");
        write_file(&near, &folder("big"), &late);
        let text = guidance(&h, BUNDLED_SKILL_GUIDANCE_OWNER, &near).unwrap();
        let rows: Vec<&str> = text.lines().skip(1).collect();
        let at = |base: &Path, name: &str| base.join(folder(name)).display().to_string();
        assert_eq!(
            rows,
            [
                format!("- big ({})", at(&near, "big")),
                format!("- fmt: from sub ({})", at(&near, "other")),
                format!("- own: mine ({})", at(h._home.path(), "own")),
                format!("- zip ({})", at(root.path(), "zip")),
            ]
        );
    }

    /// A team's own skills plugin, with only what any plugin gets.
    #[tokio::test]
    async fn skills_can_come_from_elsewhere_while_instructions_stay() {
        let dir = tempfile::tempdir().unwrap();
        write_file(dir.path(), "work/AGENTS.md", "project rules");
        write_file(
            dir.path(),
            "work/.agents/skills/a/SKILL.md",
            &skill("a", ""),
        );
        write_file(dir.path(), "team/deploy/SKILL.md", &skill("deploy", "Ship"));
        let init = format!(
            r#"return {{
                {{ name = "{BUNDLED_SKILL_GUIDANCE_OWNER}", enabled = false }},
                function()
                    mote.prompt.register_contributor(function()
                        local names = {{}}
                        for i, skill in ipairs(mote.discovery.list_skills("{team}")) do
                            names[i] = skill.name .. "=" .. skill.description
                        end
                        return table.concat(names, ",")
                    end)
                end,
            }}"#,
            team = dir.path().join("team").display()
        );
        write_file(dir.path(), "init.lua", &init);
        let init = dir.path().join("init.lua");
        let home = Some(dir.path().join("home"));
        let loaded = crate::extensions::host::load_with_home(Some(&init), bundled(), home)
            .await
            .unwrap();
        let mut said = Vec::new();
        for contributor in loaded.contributors() {
            let request = InvokeRequest::new(
                loaded.host.generation(),
                loaded.host.cancel_token(),
                &contributor.owner,
                &contributor.export,
                CallbackKind::PromptContribution,
                vec![json!({ "directory": dir.path().join("work") })],
            );
            said.push(loaded.host.invoke(request).await.unwrap());
        }
        said.retain(|text| !text.is_null());
        assert_eq!(
            said,
            [
                json!(project_files(&[(
                    &dir.path().join("work/AGENTS.md"),
                    "project rules"
                )])),
                json!("deploy=Ship")
            ]
        );
    }

    #[test]
    fn lua_prompt_builder_with_real_contributors() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("AGENTS.md"), "Always run cargo fmt.").unwrap();
        let skill_dir = dir.path().join(".agents/skills/fmt");
        std::fs::create_dir_all(&skill_dir).unwrap();
        std::fs::write(
            skill_dir.join("SKILL.md"),
            "---\nname: fmt\ndescription: Format Rust code\n---\nbody",
        )
        .unwrap();

        let h = harness(vec![], vec![]);
        load_bundled(&h, BUNDLED_PROMPT_OWNER);
        load_bundled(&h, BUNDLED_PROJECT_GUIDANCE_OWNER);
        load_bundled(&h, BUNDLED_SKILL_GUIDANCE_OWNER);

        let directory = dir.path().to_string_lossy().into_owned();
        let contribs: mlua::Table = h.lua.named_registry_value("bundled_contribs").unwrap();
        let mut contributions = Vec::new();
        for i in 1..=contribs.len().unwrap() {
            let f: mlua::Function = contribs.get(i).unwrap();
            let arg = h.lua.to_value(&json!({"directory": directory})).unwrap();
            let value: mlua::Value = f.call(arg).unwrap();
            let text: Option<String> = h.lua.from_value(value).unwrap();
            contributions.push(json!({"owner": "contributor", "text": text}));
        }
        assert_eq!(contributions.len(), 2);

        let guidance = call_registered(
            &h,
            "bundled_prompt_fn",
            &json!({
                "contributions": contributions,
                "tools": [{"name": "read", "schema": "{\"path\":\"string\"}"}],
                "model": {"model": "scripted"},
            }),
        );
        let text = guidance.as_str().unwrap();
        assert!(text.contains("Always run cargo fmt."), "{text}");
        assert!(text.contains("fmt: Format Rust code"), "{text}");
        assert!(!text.contains("- read:"), "{text}");
        assert!(!text.contains("\"path\":\"string\""), "{text}");
    }
}
