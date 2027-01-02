//! Session backend adapter: the selected backend is invoked through the
//! host with owned DTOs, and [`BackendWriter`] adapts any
//! [`SessionBackend`] to the append-only [`Store`] used by the session
//! writer. The JSONL policy lives in `bundled/store/jsonl.lua` and uses
//! the `ByteStore` primitives exposed as `mote.store.io.*` (exclusive
//! creation, listing, buffered reads at byte offsets, and appends that
//! take the length the caller expects and return the confirmed length).
//!
//! Lua contract: the selected backend owner exports
//! `store.ready()` (optional), `store.list`,
//! `store.create(id, directory)`, `store.open(id)`,
//! `store.read(id, first, last)`, `store.fork(req)` and
//! `store.append(record)` returning the DTOs in `crate::contracts`
//! (`Vec<SessionDescriptor>`, `SessionDescriptor`, `OpenedSession`,
//! `PageData`, `SessionDescriptor`, confirmed `Pos`). Only the selected
//! backend is ever invoked for list/create/open.

use anyhow::Context as _;
use std::collections::HashMap;
use std::sync::Arc;
use std::sync::Mutex;

use serde_json::json;

use crate::contracts::{
    ByteStore, CharEstimator, DirectModel, Fault, ForkRequest, JsonValue, OpenedSession, Page,
    PageData, Pending, Pos, Record, RecordData, ResultOf, SessionBackend, SessionDescriptor, Store,
};
use crate::extensions::runtime::{CallbackKind, HostHandle, HostServices, InvokeRequest};

mod file;

pub use file::{ByteStoreCounters, FileByteStore};

/// One record's call-tracking shape, independent of entry payloads.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub(crate) enum ForkEntry {
    User,
    Assistant {
        #[serde(default)]
        calls: Vec<String>,
    },
    Tool {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        outcome_id: Option<String>,
    },
    Extension,
}

impl ForkEntry {
    /// Extracts the compact shape from a raw record (`{pos, entry}`) without
    /// requiring the full payload to deserialize.
    pub(crate) fn from_record_json(value: &JsonValue) -> anyhow::Result<ForkEntry> {
        let entry = value
            .get("entry")
            .and_then(JsonValue::as_object)
            .context("record has no entry object")?;
        match entry.get("kind").and_then(JsonValue::as_str) {
            Some("user") => Ok(ForkEntry::User),
            Some("assistant") => {
                let target = entry
                    .get("reply")
                    .and_then(JsonValue::as_object)
                    .unwrap_or(entry);
                let mut calls = Vec::new();
                if let Some(JsonValue::Array(items)) = target.get("calls") {
                    for item in items {
                        let id = match item {
                            JsonValue::String(id) => Some(id.as_str()),
                            JsonValue::Object(call) => call.get("id").and_then(JsonValue::as_str),
                            _ => None,
                        };
                        if let Some(id) = id {
                            calls.push(id.to_string());
                        }
                    }
                }
                Ok(ForkEntry::Assistant { calls })
            }
            Some("tool") => {
                let outcome_id = entry
                    .get("outcome")
                    .and_then(JsonValue::as_object)
                    .and_then(|outcome| outcome.get("id"))
                    .and_then(JsonValue::as_str)
                    .map(str::to_string);
                Ok(ForkEntry::Tool { outcome_id })
            }
            Some("extension") => Ok(ForkEntry::Extension),
            Some(other) => Err(anyhow::anyhow!("unknown entry kind '{other}'")),
            None => Err(anyhow::anyhow!("record entry has no kind")),
        }
    }
}

/// Why a fork may not end at a record.
#[derive(Clone, Copy)]
enum Refusal {
    /// Two calls were open under one ID, so their results can't be told apart.
    /// A fork would keep them, so nothing that follows repairs this.
    SharedId,
    Splits,
    Incomplete,
}

impl Refusal {
    fn describe(self, through: Pos) -> String {
        match self {
            Refusal::SharedId => {
                format!("fork through {through} keeps two tool calls with one ID")
            }
            Refusal::Splits => format!("fork through {through} splits a call group"),
            Refusal::Incomplete => format!(
                "fork through {through} is not a complete boundary (bare user prompt or incomplete turn)"
            ),
        }
    }
}

#[derive(Default)]
pub(crate) struct CallTracker {
    /// How many calls wait for a result, by ID. Each takes one of its own.
    pending: HashMap<String, usize>,
    shared_id: bool,
    complete: bool,
}

impl CallTracker {
    pub(crate) fn observe_entry(&mut self, entry: &crate::contracts::Entry) {
        match entry {
            crate::contracts::Entry::User(_) | crate::contracts::Entry::Message(_) => {
                self.observe_user()
            }
            crate::contracts::Entry::Assistant(reply) => {
                self.observe_assistant(reply.calls.iter().map(|call| call.id.as_str()));
            }
            crate::contracts::Entry::Tool(outcome) => self.observe_tool(Some(&outcome.id)),
            crate::contracts::Entry::Extension(_) => {}
        }
    }

    fn observe_meta(&mut self, entry: &ForkEntry) {
        match entry {
            ForkEntry::User => self.observe_user(),
            ForkEntry::Assistant { calls } => {
                self.observe_assistant(calls.iter().map(String::as_str));
            }
            ForkEntry::Tool { outcome_id } => self.observe_tool(outcome_id.as_deref()),
            ForkEntry::Extension => {}
        }
    }

    fn observe_user(&mut self) {
        self.complete = false;
    }

    fn observe_assistant<'a>(&mut self, calls: impl IntoIterator<Item = &'a str>) {
        let mut any_calls = false;
        for call in calls {
            any_calls = true;
            let open = self.pending.entry(call.to_string()).or_default();
            self.shared_id |= *open > 0;
            *open += 1;
        }
        self.complete = !any_calls;
    }

    fn observe_tool(&mut self, id: Option<&str>) {
        if let Some(id) = id
            && let Some(open) = self.pending.get_mut(id)
        {
            *open -= 1;
            if *open == 0 {
                self.pending.remove(id);
            }
            self.complete = self.pending.is_empty();
        }
    }

    /// Whether a fork may end after what has been observed.
    pub(crate) fn is_boundary(&self) -> bool {
        self.check_fork().is_ok()
    }

    fn has_open_calls(&self) -> bool {
        !self.pending.is_empty()
    }

    fn check_fork(&self) -> Result<(), Refusal> {
        if self.shared_id {
            Err(Refusal::SharedId)
        } else if self.has_open_calls() {
            Err(Refusal::Splits)
        } else if !self.complete {
            Err(Refusal::Incomplete)
        } else {
            Ok(())
        }
    }
}

/// One boolean per record: true when no tool call opened at or before that
/// record remains open after it. Bare user prompts and extension entries do
/// not themselves open calls, so they inherit the current open-call state.
pub(crate) fn history_boundaries(records: &[crate::contracts::Record]) -> Vec<bool> {
    let mut tracker = CallTracker::default();
    let mut out = Vec::with_capacity(records.len());
    for record in records {
        tracker.observe_entry(&record.entry);
        out.push(!tracker.has_open_calls());
    }
    out
}

/// Canonical record shape across stores: assistant `calls` is always a JSON
/// array, including when absent/null or supplied as an empty object.
pub(crate) fn canonicalize_record_json(record: &mut JsonValue) {
    let Some(object) = record.as_object_mut() else {
        return;
    };
    let Some(entry) = object.get_mut("entry").and_then(JsonValue::as_object_mut) else {
        return;
    };
    if entry.get("kind").and_then(JsonValue::as_str) != Some("assistant") {
        return;
    }
    let reply_is_object = matches!(entry.get("reply"), Some(JsonValue::Object(_)));
    let target = if reply_is_object {
        entry
            .get_mut("reply")
            .and_then(JsonValue::as_object_mut)
            .expect("checked reply object")
    } else {
        entry
    };
    let canonical_empty_array = match target.get("calls") {
        None | Some(JsonValue::Null) => true,
        Some(JsonValue::Object(map)) => map.is_empty(),
        _ => false,
    };
    if canonical_empty_array {
        target.insert("calls".to_string(), JsonValue::Array(Vec::new()));
    }
}

pub(crate) fn validate_fork_entries(entries: &[ForkEntry], through: Pos) -> anyhow::Result<()> {
    let through_usize = usize::try_from(through).unwrap_or(usize::MAX);
    if through_usize == 0 || entries.len() < through_usize {
        anyhow::bail!("fork through {through} unconfirmed position {through}");
    }
    let mut tracker = CallTracker::default();
    for entry in &entries[..through_usize] {
        tracker.observe_meta(entry);
    }
    tracker
        .check_fork()
        .map_err(|refusal| anyhow::anyhow!(refusal.describe(through)))
}

pub struct LuaSessionBackend {
    host: HostHandle,
    owner: String,
    store_io: Option<Arc<dyn ByteStore>>,
    direct_model: Option<Arc<dyn DirectModel>>,
    has_latest: bool,
    has_ready: bool,
    unsaved: UnsavedSession,
}

/// The open session while the store does not know it yet: a new one, or a
/// fork of the parent in its lineage, which is read from the parent. The first
/// append creates or forks it there and empties this.
pub type UnsavedSession = Arc<Mutex<Option<SessionDescriptor>>>;

impl LuaSessionBackend {
    pub fn new(host: HostHandle, owner: impl Into<String>) -> LuaSessionBackend {
        LuaSessionBackend {
            host,
            owner: owner.into(),
            store_io: None,
            direct_model: None,
            has_latest: false,
            has_ready: false,
            unsaved: UnsavedSession::default(),
        }
    }

    /// Open a session without saving it: the store hears of it with the
    /// first record. A store that cannot be used has to fail now instead of at
    /// the first prompt, so it is asked whether it is `ready`. One without
    /// `ready` is listed, which also finds a taken ID here. Otherwise `create`
    /// or `fork` refuses a taken ID with the first record.
    pub async fn open_unsaved(&self, session: SessionDescriptor) -> ResultOf<()> {
        if self.has_ready {
            let req = self.request("store.ready", CallbackKind::StoreOpen, vec![]);
            self.host.invoke(req).await?;
        } else if self
            .list()
            .await?
            .iter()
            .any(|saved| saved.id == session.id)
        {
            return Err(Fault::Invalid(format!(
                "session already exists: {}",
                session.id
            )));
        }
        *self.unsaved.lock().unwrap() = Some(session);
        Ok(())
    }

    pub fn unsaved(&self) -> UnsavedSession {
        Arc::clone(&self.unsaved)
    }

    /// The open session, if it is `id` and not saved yet.
    fn unsaved_session(&self, id: &str) -> Option<SessionDescriptor> {
        let unsaved = self.unsaved.lock().unwrap();
        unsaved.as_ref().filter(|open| open.id == id).cloned()
    }

    pub fn with_latest(mut self, supported: bool) -> Self {
        self.has_latest = supported;
        self
    }

    pub fn with_ready(mut self, supported: bool) -> Self {
        self.has_ready = supported;
        self
    }

    pub fn with_store_io(mut self, io: Arc<dyn ByteStore>) -> Self {
        self.store_io = Some(io);
        self
    }

    /// Attach the injected direct model handed to store callbacks
    /// as a host service, alongside the byte store.
    pub fn with_direct_model(mut self, direct_model: Arc<dyn DirectModel>) -> Self {
        self.direct_model = Some(direct_model);
        self
    }

    fn request(&self, export: &str, kind: CallbackKind, args: Vec<JsonValue>) -> InvokeRequest {
        let (generation, cancel) = self.host.generation_scope();
        let mut services = HostServices::new(generation, cancel.clone(), Arc::new(CharEstimator));
        services.store_io = self.store_io.clone();
        services.direct_model = self.direct_model.clone();
        InvokeRequest::new(generation, cancel, self.owner.clone(), export, kind, args)
            .with_services(services)
    }
}

impl SessionBackend for LuaSessionBackend {
    fn list(&self) -> Pending<'_, ResultOf<Vec<SessionDescriptor>>> {
        let host = self.host.clone();
        let req = self.request("store.list", CallbackKind::StoreList, vec![]);
        Box::pin(async move {
            let value = host.invoke(req).await?;
            serde_json::from_value(value).map_err(|err| {
                Fault::extension("store", format!("backend returned invalid list: {err}"))
            })
        })
    }

    fn create(
        &self,
        id: &str,
        directory: &std::path::Path,
    ) -> Pending<'_, ResultOf<SessionDescriptor>> {
        let host = self.host.clone();
        let req = self.request(
            "store.create",
            CallbackKind::StoreCreate,
            vec![json!(id), json!(directory)],
        );
        Box::pin(async move {
            let value = host.invoke(req).await?;
            serde_json::from_value(value).map_err(|err| {
                Fault::extension("store", format!("backend returned invalid create: {err}"))
            })
        })
    }

    fn open(&self, id: &str) -> Pending<'_, ResultOf<OpenedSession>> {
        if let Some(descriptor) = self.unsaved_session(id) {
            return Box::pin(async move { Ok(OpenedSession { descriptor }) });
        }
        let host = self.host.clone();
        let req = self.request("store.open", CallbackKind::StoreOpen, vec![json!(id)]);
        Box::pin(async move {
            let value = host.invoke(req).await?;
            serde_json::from_value(value).map_err(|err| {
                Fault::extension("store", format!("backend returned invalid open: {err}"))
            })
        })
    }

    fn read(&self, id: &str, first: Pos, last: Pos) -> Pending<'_, ResultOf<Page>> {
        if let Some(unsaved) = self.unsaved_session(id) {
            // An unsaved fork holds its parent's records up to the fork point.
            let through = unsaved.confirmed;
            let parent = unsaved.lineage.parent.filter(|_| first <= through);
            return Box::pin(async move {
                let Some(parent) = parent else {
                    return Ok(Page {
                        records: Vec::new(),
                        next: None,
                    });
                };
                let mut page = self.read(&parent, first, last.min(through)).await?;
                page.next = page.next.filter(|next| *next <= through);
                Ok(page)
            });
        }
        let host = self.host.clone();
        let req = self.request(
            "store.read",
            CallbackKind::StoreRead,
            vec![json!(id), json!(first), json!(last)],
        );
        Box::pin(async move {
            let value = host.invoke(req).await?;
            let data: PageData = serde_json::from_value(value).map_err(|err| {
                Fault::extension("store", format!("backend returned invalid page: {err}"))
            })?;
            Ok(Page::from(data))
        })
    }

    fn latest(
        &self,
        id: &str,
        through: Pos,
        owner: &str,
        key: &str,
    ) -> Pending<'_, ResultOf<Option<Record>>> {
        if let Some(unsaved) = self.unsaved_session(id)
            && let Some(parent) = unsaved.lineage.parent
        {
            let (through, owner, key) = (
                through.min(unsaved.confirmed),
                owner.to_owned(),
                key.to_owned(),
            );
            return Box::pin(async move { self.latest(&parent, through, &owner, &key).await });
        }
        if !self.has_latest || through == 0 {
            return crate::contracts::scan_latest(self, id, through, owner, key);
        }
        let req = self.request(
            "store.latest",
            CallbackKind::StoreRead,
            vec![json!(id), json!(through), json!(owner), json!(key)],
        );
        let (owner, key) = (owner.to_owned(), key.to_owned());
        Box::pin(async move {
            let value = self.host.invoke(req).await?;
            let Some(data) = serde_json::from_value::<Option<RecordData>>(value)
                .map_err(|err| Fault::extension(&self.owner, format!("invalid latest: {err}")))?
            else {
                return Ok(None);
            };
            let record = Record::from(data);
            if !(1..=through).contains(&record.pos)
                || !matches!(&record.entry, crate::contracts::Entry::Extension(ext) if ext.owner == owner && ext.payload.get(&key).is_some())
            {
                return Err(Fault::extension(
                    &self.owner,
                    "latest returned a record outside the requested history or key",
                ));
            }
            Ok(Some(record))
        })
    }

    fn fork(&self, mut req: ForkRequest) -> Pending<'_, ResultOf<SessionDescriptor>> {
        if let Some(unsaved) = self.unsaved_session(&req.parent) {
            // The store has not seen an unsaved fork; its history is the
            // parent's, so fork that.
            match unsaved.lineage.parent {
                Some(parent) if req.through <= unsaved.confirmed => req.parent = parent,
                _ => {
                    return Box::pin(async {
                        Err(Fault::Invalid(
                            "there is nothing to fork before the first prompt".into(),
                        ))
                    });
                }
            }
        }
        let host = self.host.clone();
        let parent = req.parent.clone();
        let through = req.through;
        let metadata_req = self.request(
            "store.fork_metadata",
            CallbackKind::StoreFork,
            vec![json!(parent), json!(through)],
        );
        let mut arg = json!({ "parent": parent, "through": through });
        if let Some(dir) = &req.directory_override {
            arg["directory_override"] = json!(dir);
        }
        let wanted = req.id;
        if let Some(id) = &wanted {
            arg["id"] = json!(id);
        }
        let fork_req = self.request(
            "store.fork",
            CallbackKind::StoreFork,
            vec![arg, json!(true)],
        );
        Box::pin(async move {
            let value = host.invoke(metadata_req).await?;
            let entries: Vec<ForkEntry> = serde_json::from_value(value).map_err(|err| {
                Fault::extension(
                    "store",
                    format!("backend returned invalid fork metadata: {err}"),
                )
            })?;
            validate_fork_entries(&entries, through)
                .map_err(|error| Fault::Invalid(format!("{error:#}")))?;
            let value = host.invoke(fork_req).await?;
            let child: SessionDescriptor = serde_json::from_value(value).map_err(|err| {
                Fault::extension("store", format!("backend returned invalid fork: {err}"))
            })?;
            match wanted {
                Some(id) if child.id != id => Err(Fault::extension(
                    "store",
                    format!("backend forked to {} instead of {id}", child.id),
                )),
                _ => Ok(child),
            }
        })
    }

    fn append(&self, record: Record) -> Pending<'_, ResultOf<Pos>> {
        let host = self.host.clone();
        let data = RecordData::from(&record);
        let args = vec![serde_json::to_value(&data).unwrap_or(JsonValue::Null)];
        let req = self.request("store.append", CallbackKind::StoreAppend, args);
        Box::pin(async move {
            let unsaved = self.unsaved.lock().unwrap().clone();
            if let Some(new) = unsaved {
                match new.lineage.parent {
                    Some(parent) => {
                        self.fork(ForkRequest {
                            parent,
                            through: new.confirmed,
                            directory_override: Some(new.directory),
                            id: Some(new.id.clone()),
                        })
                        .await?;
                    }
                    None => {
                        self.create(&new.id, &new.directory).await?;
                    }
                }
                *self.unsaved.lock().unwrap() = None;
                self.open(&new.id).await?;
            }
            let value = host.invoke(req).await?;
            value.as_u64().ok_or_else(|| {
                Fault::extension("store", "backend append did not return a position")
            })
        })
    }
}

/// Owner id of the bundled JSONL store plugin.
pub const BUNDLED_OWNER: &str = "bundled.store";

/// Bundled store spec as an `(owner, source)` pair for
/// `extensions::host::load`, through the unified 6A asset loader
/// (debug: disk so idle reload sees edits; release: embedded only —
/// the previous always-disk read violated decision 0057).
pub fn bundled() -> Vec<(String, String)> {
    bundled_with(&crate::extensions::assets::BundledSources::default_mode())
}

/// [`bundled`] over an explicit source set (tests: temporary tree).
pub fn bundled_with(sources: &crate::extensions::assets::BundledSources) -> Vec<(String, String)> {
    sources.specs_for(&[BUNDLED_OWNER])
}

/// [`bundled`] with the disk mode rooted at `root` (a `bundled/`
/// shaped temporary tree in tests).
pub fn bundled_with_root(root: &std::path::Path) -> Vec<(String, String)> {
    bundled_with(&crate::extensions::assets::BundledSources::with_disk_root(
        root.to_path_buf(),
    ))
}

/// Adapts a selected backend to the writer's append-only [`Store`].
/// A backend append returning a position other than the record's own is a
/// save fault (the session writer also verifies this).
pub struct BackendWriter {
    backend: Arc<dyn SessionBackend>,
}

impl BackendWriter {
    pub fn new(backend: Arc<dyn SessionBackend>) -> BackendWriter {
        BackendWriter { backend }
    }
}

impl Store for BackendWriter {
    fn append(&self, record: Record) -> Pending<'_, ResultOf<Pos>> {
        let backend = self.backend.clone();
        let expected = record.pos;
        Box::pin(async move {
            let confirmed = backend.append(record).await?;
            if confirmed == expected {
                Ok(confirmed)
            } else {
                Err(Fault::Save(format!(
                    "backend acknowledged position {confirmed} for record {expected}"
                )))
            }
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::contracts::{Call, Entry, ForkRequest, Outcome, Reply, SessionBackend, Status};
    use crate::extensions::host::{Loaded, ROLE_SESSION_STORE, load as load_host};
    use std::path::{Path, PathBuf};
    use tempfile::TempDir;

    /// Exercise the JSONL file layout and byte-level recovery rules.
    async fn backend(store: Arc<FileByteStore>) -> (Loaded, LuaSessionBackend) {
        let init = store.root().join("init.lua");
        std::fs::write(
            &init,
            "return {{name='bundled.store',opts={backend='jsonl'}}}",
        )
        .unwrap();
        let loaded = load_host(Some(&init), bundled()).await.unwrap();
        assert!(
            loaded.diagnostics.is_empty(),
            "load diagnostics: {:?}",
            loaded.diagnostics
        );
        assert_eq!(loaded.selected(ROLE_SESSION_STORE), Some(BUNDLED_OWNER));
        let backend =
            LuaSessionBackend::new(loaded.host.clone(), BUNDLED_OWNER).with_store_io(store);
        (loaded, backend)
    }

    fn err_text<T: std::fmt::Debug>(result: Result<T, Fault>) -> String {
        match result {
            Ok(value) => panic!("expected error, got {value:?}"),
            Err(err) => format!("{err:?}"),
        }
    }

    fn user(pos: Pos, text: &str) -> Record {
        Record {
            pos,
            entry: Entry::User(text.into()),
        }
    }

    fn assistant(pos: Pos, text: &str, calls: &[(&str, &str)]) -> Record {
        Record {
            pos,
            entry: Entry::Assistant(Reply {
                thinking: String::new(),
                sources: Vec::new(),
                effort: None,
                replay: None,

                usage: None,
                metadata: None,
                text: text.to_string(),
                calls: calls
                    .iter()
                    .map(|(id, name)| Call {
                        id: id.to_string(),
                        name: name.to_string(),
                        args: "{}".to_string(),
                    })
                    .collect(),
            }),
        }
    }

    fn tool(pos: Pos, id: &str, content: &str) -> Record {
        Record {
            pos,
            entry: Entry::Tool(Outcome {
                children: Vec::new(),
                images: Vec::new(),
                id: id.to_string(),
                status: Status::Succeeded,
                content: content.to_string(),
            }),
        }
    }

    fn ext(pos: Pos, owner: &str, kind: &str, payload: JsonValue) -> Record {
        Record {
            pos,
            entry: Entry::Extension(crate::contracts::ExtensionEntry {
                owner: owner.to_string(),
                kind: kind.to_string(),
                payload,
            }),
        }
    }

    fn fork_req(parent: &str, through: Pos) -> ForkRequest {
        ForkRequest {
            id: None,
            parent: parent.to_string(),
            through,
            directory_override: None,
        }
    }

    fn positions(page: &Page) -> Vec<Pos> {
        page.records.iter().map(|r| r.pos).collect()
    }

    #[tokio::test]
    async fn indexed_misses_and_errors_never_fall_back_to_scan() {
        let source = r#"return { setup = function()
            mote.store.register({
                read = function() error('unexpected read') end,
                latest = function(id, through, owner, key)
                    if key == 'missing' then return nil end
                    if key == 'error' then error('index failed') end
                    return {pos=through+1,entry={kind='extension',owner=owner,entry_kind='state',payload={a=true}}}
                end,
            })
        end }"#;
        let loaded = load_host(None, vec![("custom".into(), source.into())])
            .await
            .unwrap();
        assert!(loaded.store_implements("custom", "latest"));
        let backend = LuaSessionBackend::new(loaded.host.clone(), "custom").with_latest(true);
        assert_eq!(backend.latest("s", 9, "x", "missing").await.unwrap(), None);
        assert!(err_text(backend.latest("s", 9, "x", "error").await).contains("index failed"));
        assert!(
            err_text(backend.latest("s", 9, "x", "a").await)
                .contains("outside the requested history")
        );
    }

    /// Runs only in a child process, which sets its own file size limit.
    /// The parent test below starts it, so the shared test process never
    /// gets a limit or an ignored SIGXFSZ.
    #[cfg(unix)]
    #[tokio::test]
    async fn child_partial_write_rolls_back() {
        let Some(root) = std::env::var_os(CHILD_ROLLBACK_ROOT) else {
            return;
        };
        let root = PathBuf::from(root);
        let (_host, session) = backend(Arc::new(FileByteStore::new(&root).unwrap())).await;
        session.create("rb", Path::new("/work/proj")).await.unwrap();
        assert_eq!(session.append(user(1, "small")).await.unwrap(), 1);
        let path = root.join("rb.jsonl");
        let before = std::fs::metadata(&path).unwrap().len();
        // Allow a few bytes more, so the big record's write stops partway.
        // SIGXFSZ is ignored so the write reports EFBIG instead of dying.
        let limit = libc::rlimit {
            rlim_cur: (before + 64) as libc::rlim_t,
            rlim_max: libc::RLIM_INFINITY,
        };
        // SAFETY: ignoring a signal installs no handler, and `limit` is a live,
        // initialised `rlimit`.
        unsafe {
            libc::signal(libc::SIGXFSZ, libc::SIG_IGN);
            assert_eq!(libc::setrlimit(libc::RLIMIT_FSIZE, &limit), 0);
        }
        let big = "x".repeat(4096);
        let failed = session.append(user(2, &big)).await;
        assert!(failed.is_err(), "the write should hit the size limit");
        assert_eq!(
            std::fs::metadata(&path).unwrap().len(),
            before,
            "a failed partial write must leave the old length"
        );
        // A fresh host still opens the session and sees only the first record.
        let (_fresh_host, fresh) = backend(Arc::new(FileByteStore::new(&root).unwrap())).await;
        fresh.open("rb").await.unwrap();
        assert_eq!(positions(&fresh.read("rb", 1, 2).await.unwrap()), vec![1]);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn partial_write_rolls_back_and_session_reopens() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("store");
        let child = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "store::tests::child_partial_write_rolls_back",
                "--nocapture",
            ])
            .env(CHILD_ROLLBACK_ROOT, &root)
            .output()
            .unwrap();
        assert!(
            child.status.success(),
            "{}{}",
            String::from_utf8_lossy(&child.stdout),
            String::from_utf8_lossy(&child.stderr)
        );
    }

    const RACE_TRIALS: usize = 100;
    /// Environment variable naming the store root a child appender uses.
    const CHILD_ROOT: &str = "MOTE_JSONL_RACE_ROOT";
    const CHILD_READY: &str = "RACE ready";
    /// Environment variable naming the root for the rollback child process.
    const CHILD_ROLLBACK_ROOT: &str = "MOTE_JSONL_ROLLBACK_ROOT";
    /// Text in the clear error a losing append returns.
    const CHANGED: &str = "changed on disk since it was opened";

    fn race_id(trial: usize) -> String {
        format!("race{trial}")
    }

    /// Reopen `id` with a fresh host and check that the stored history holds
    /// exactly the winner's record and that the session still takes writes.
    async fn assert_reopens_with_winner(root: &Path, id: &str, winner: &str, trial: usize) {
        let (_loaded, fresh) = backend(Arc::new(FileByteStore::new(root).unwrap())).await;
        fresh
            .open(id)
            .await
            .unwrap_or_else(|err| panic!("trial {trial}: {id} cannot reopen: {err:?}"));
        let page = fresh.read(id, 1, 1).await.unwrap();
        assert_eq!(positions(&page), vec![1], "trial {trial}");
        match &page.records[0].entry {
            Entry::User(text) => assert_eq!(text, winner, "trial {trial}"),
            other => panic!("trial {trial}: unexpected record {other:?}"),
        }
        let next = fresh.append(user(2, "after")).await;
        assert!(
            next.is_ok(),
            "trial {trial}: reopened session cannot write: {next:?}"
        );
    }

    /// Two hosts in one process, each with its own store handles on the
    /// same session file, append the same position at the same moment.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn jsonl_two_hosts_race_one_saves_and_session_reopens() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("store");
        let (_host_a, a) = backend(Arc::new(FileByteStore::new(&root).unwrap())).await;
        let (_host_b, b) = backend(Arc::new(FileByteStore::new(&root).unwrap())).await;
        for trial in 0..RACE_TRIALS {
            let id = race_id(trial);
            a.create(&id, Path::new("/work/proj")).await.unwrap();
            b.open(&id).await.unwrap();
            let text_a = format!("A-{trial}");
            let text_b = format!("B-{trial}");
            let (ra, rb) = tokio::join!(a.append(user(1, &text_a)), b.append(user(1, &text_b)));
            let (winner, loser) = match (&ra, &rb) {
                (Ok(1), Err(err)) => (text_a, format!("{err:?}")),
                (Err(err), Ok(1)) => (text_b, format!("{err:?}")),
                _ => panic!("trial {trial}: want exactly one save: a={ra:?} b={rb:?}"),
            };
            assert!(loser.contains(CHANGED), "trial {trial}: {loser}");
            assert_reopens_with_winner(&root, &id, &winner, trial).await;
        }
    }

    /// Does nothing unless started by the test below. Opens every session,
    /// then for each trial waits for a `go` line from the parent, appends
    /// one position and prints its outcome.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn child_appender() {
        let Some(root) = std::env::var_os(CHILD_ROOT) else {
            return;
        };
        let (_host, child) = backend(Arc::new(FileByteStore::new(Path::new(&root)).unwrap())).await;
        for trial in 0..RACE_TRIALS {
            child.open(&race_id(trial)).await.unwrap();
        }
        println!("{CHILD_READY}");
        for trial in 0..RACE_TRIALS {
            let mut go = String::new();
            if std::io::stdin().read_line(&mut go).unwrap() == 0 {
                return;
            }
            child.open(&race_id(trial)).await.unwrap();
            let result = child.append(user(1, &format!("child-{trial}"))).await;
            let outcome = match result {
                Ok(pos) => format!("ok {pos}"),
                Err(err) => format!("err {err:?}"),
            };
            println!("RACE {trial} {outcome}");
        }
    }

    /// Reads child lines on a blocking thread until one starts with `prefix`.
    async fn next_child_line(
        mut reader: std::io::BufReader<std::process::ChildStdout>,
        prefix: String,
    ) -> (std::io::BufReader<std::process::ChildStdout>, String) {
        tokio::task::spawn_blocking(move || {
            use std::io::BufRead;
            loop {
                let mut line = String::new();
                let read = reader.read_line(&mut line).unwrap();
                assert!(read > 0, "child exited before printing {prefix:?}");
                if line.starts_with(&prefix) {
                    return (reader, line.trim_end().to_string());
                }
            }
        })
        .await
        .unwrap()
    }

    /// Two real processes append to the same session files. The parent
    /// re-runs this test binary as the child, as the settings test does.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn jsonl_two_processes_race_one_saves_and_session_reopens() {
        use std::io::Write;
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("store");
        let (_host, parent) = backend(Arc::new(FileByteStore::new(&root).unwrap())).await;
        for trial in 0..RACE_TRIALS {
            parent
                .create(&race_id(trial), Path::new("/work/proj"))
                .await
                .unwrap();
        }
        let mut child = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "store::tests::child_appender", "--nocapture"])
            .env(CHILD_ROOT, &root)
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped())
            .spawn()
            .unwrap();
        let mut child_in = child.stdin.take().unwrap();
        let reader = std::io::BufReader::new(child.stdout.take().unwrap());
        // The child opens every session before it reports ready.
        let (mut reader, ready) = next_child_line(reader, CHILD_READY.to_string()).await;
        assert_eq!(ready, CHILD_READY);
        for trial in 0..RACE_TRIALS {
            child_in.write_all(b"go\n").unwrap();
            child_in.flush().unwrap();
            parent.open(&race_id(trial)).await.unwrap();
            let mine = parent.append(user(1, &format!("parent-{trial}"))).await;
            let prefix = format!("RACE {trial} ");
            let (next, line) = next_child_line(reader, prefix.clone()).await;
            reader = next;
            let theirs = line[prefix.len()..].to_string();
            let (winner, loser) = match (mine.is_ok(), theirs.starts_with("ok ")) {
                (true, false) => (format!("parent-{trial}"), theirs),
                (false, true) => (
                    format!("child-{trial}"),
                    format!("{:?}", mine.as_ref().unwrap_err()),
                ),
                _ => panic!("trial {trial}: want exactly one save: parent={mine:?} child={theirs}"),
            };
            assert!(loser.contains(CHANGED), "trial {trial}: {loser}");
            assert_reopens_with_winner(&root, &race_id(trial), &winner, trial).await;
        }
        drop(child_in);
        let output = child.wait_with_output().unwrap();
        assert!(
            output.status.success(),
            "{}{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
    }

    #[tokio::test]
    async fn refused_fork_leaves_no_file_behind() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("store");
        let store = Arc::new(FileByteStore::new(&root).unwrap());
        let (_loaded, backend) = backend(store).await;
        backend.create("s", Path::new("/work")).await.unwrap();
        backend.append(user(1, "fix it")).await.unwrap();
        backend.append(assistant(2, "done", &[])).await.unwrap();
        let listing = || {
            let mut names: Vec<_> = std::fs::read_dir(&root)
                .unwrap()
                .map(|entry| entry.unwrap().file_name())
                .collect();
            names.sort();
            names
        };
        let before = listing();
        // Through 1 is a bare prompt and through 99 is unconfirmed: both
        // are refused before the child file is created.
        let err = err_text(backend.fork(fork_req("s", 1)).await);
        assert!(err.contains("not a complete boundary"), "{err}");
        let err = err_text(backend.fork(fork_req("s", 99)).await);
        assert!(err.contains("unconfirmed"), "{err}");
        assert_eq!(listing(), before);
    }

    #[tokio::test]
    async fn lua_policy_create_append_read_and_counters() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("store");
        let store = Arc::new(FileByteStore::new(&root).unwrap());
        {
            let (_loaded, backend) = backend(store.clone()).await;
            let created = backend.create("s1", Path::new("/work/proj")).await.unwrap();
            assert_eq!(created.id, "s1");
            assert_eq!(created.directory, Path::new("/work/proj"));
            assert_eq!(created.lineage.parent, None);
            assert_eq!(created.confirmed, 0);

            assert_eq!(backend.append(user(1, "fix README")).await.unwrap(), 1);
            backend
                .append(assistant(2, "", &[("r1", "read")]))
                .await
                .unwrap();
            backend
                .append(ext(3, "checklist", "note", json!({"open": 1})))
                .await
                .unwrap();
            backend.append(tool(4, "r1", "recieve")).await.unwrap();
            backend.append(assistant(5, "editing", &[])).await.unwrap();
            backend
                .append(assistant(6, "", &[("e1", "edit")]))
                .await
                .unwrap();
            assert_eq!(backend.append(tool(7, "e1", "done")).await.unwrap(), 7);

            let dup = err_text(backend.append(tool(7, "e1", "again")).await);
            assert!(dup.contains("out of order"), "{dup}");
            let gap = err_text(backend.append(user(9, "skipped")).await);
            assert!(gap.contains("gap"), "{gap}");
            // Cached create of the same id is rejected too.
            let again = err_text(backend.create("s1", Path::new("/work/proj")).await);
            assert!(again.contains("already exists"), "{again}");

            let raw = std::fs::read_to_string(root.join("s1.jsonl")).unwrap();
            assert!(
                raw.contains("\"calls\":[]"),
                "empty calls must encode as []: {raw}"
            );

            let page = backend.read("s1", 2, 4).await.unwrap();
            assert_eq!(positions(&page), vec![2, 3, 4]);
            assert_eq!(page.next, Some(5));
            match &page.records[2].entry {
                Entry::Tool(outcome) => assert_eq!(outcome.content, "recieve"),
                other => panic!("expected tool record, got {other:?}"),
            }
        }

        // Cold open in a fresh VM scans once (and never lists); warm
        // range reads reuse the cached index, read only the requested
        // ranges, and still never list the directory.
        let cold_store = Arc::new(FileByteStore::new(&root).unwrap());
        let (_loaded, backend) = backend(cold_store.clone()).await;
        let before = cold_store.counters();
        let opened = backend.open("s1").await.unwrap();
        let after_open = cold_store.counters();
        let cold_bytes = after_open.bytes_read - before.bytes_read;
        assert_eq!(after_open.list_calls - before.list_calls, 0);
        assert_eq!(opened.descriptor.directory, Path::new("/work/proj"));
        assert_eq!(opened.descriptor.confirmed, 7);
        let file_len = std::fs::metadata(root.join("s1.jsonl")).unwrap().len();
        assert_eq!(cold_bytes, file_len);

        let before = cold_store.counters();
        let tail = backend.read("s1", 6, 7).await.unwrap();
        let after_warm = cold_store.counters();
        let warm_bytes = after_warm.bytes_read - before.bytes_read;
        assert_eq!(positions(&tail), vec![6, 7]);
        assert_eq!(tail.next, None);
        assert!(
            warm_bytes > 0 && warm_bytes < cold_bytes,
            "warm {warm_bytes} cold {cold_bytes}"
        );
        assert_eq!(
            after_warm.list_calls - before.list_calls,
            0,
            "warm reads must not re-list the directory"
        );

        let empty = backend.read("s1", 8, 9).await.unwrap();
        assert!(empty.records.is_empty());
        let bad = err_text(backend.read("s1", 5, 3).await);
        assert!(bad.contains("invalid history range"), "{bad}");
        let missing = err_text(backend.open("missing").await);
        assert!(missing.contains("missing.jsonl"), "{missing}");
        assert_eq!(cold_store.counters().list_calls - before.list_calls, 0);

        // The list operation itself lists exactly once.
        let before = cold_store.counters();
        let listed = backend.list().await.unwrap();
        assert_eq!(cold_store.counters().list_calls - before.list_calls, 1);
        assert_eq!(listed.len(), 1);
        assert_eq!(listed[0].id, "s1");
        assert_eq!(listed[0].directory, Path::new("/work/proj"));
        assert_eq!(listed[0].confirmed, 7);
    }

    #[tokio::test]
    async fn lua_policy_fork_boundaries_and_summaries() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("store");
        let store = Arc::new(FileByteStore::new(&root).unwrap());
        let (_loaded, backend) = backend(store).await;
        backend.create("s", Path::new("/work")).await.unwrap();
        backend.append(user(1, "fix it")).await.unwrap();
        backend
            .append(assistant(2, "", &[("r1", "read")]))
            .await
            .unwrap();
        // An extension entry carrying summary-shaped data inside the
        // read group. The store treats payloads as opaque: it covers
        // "through 999" yet is copied verbatim by position.
        let opaque = json!({"covered_through": 999, "summary": "opaque future", "through": 999});
        backend
            .append(ext(3, "bundled.context", "summary", opaque.clone()))
            .await
            .unwrap();
        backend.append(tool(4, "r1", "recieve")).await.unwrap();
        backend
            .append(assistant(5, "", &[("e1", "edit")]))
            .await
            .unwrap();
        backend.append(tool(6, "e1", "receive")).await.unwrap();
        backend.append(assistant(7, "done", &[])).await.unwrap();
        // A later summary, recorded after the answer.
        backend
            .append(ext(
                8,
                "bundled.context",
                "summary",
                json!({"covered_through": 6, "summary": "past edit"}),
            ))
            .await
            .unwrap();
        backend.append(user(9, "next prompt")).await.unwrap();
        backend
            .append(assistant(10, "second answer", &[]))
            .await
            .unwrap();

        // Bare user prompts are not fork boundaries.
        for through in [1u64, 9] {
            let err = err_text(backend.fork(fork_req("s", through)).await);
            assert!(
                err.contains("not a complete boundary"),
                "through {through}: {err}"
            );
        }
        // Splits inside a call group (an interleaved extension entry
        // does not close the group) are not boundaries either.
        for through in [2u64, 3, 5] {
            let err = err_text(backend.fork(fork_req("s", through)).await);
            assert!(
                err.contains("splits a call group"),
                "through {through}: {err}"
            );
        }
        let err = err_text(backend.fork(fork_req("s", 99)).await);
        assert!(err.contains("unconfirmed"), "{err}");

        // Fork at the finished read group: the opaque entry inside the
        // prefix is inherited verbatim, later entries are excluded.
        let child = backend.fork(fork_req("s", 4)).await.unwrap();
        assert_eq!(child.id, "s-f4");
        assert_eq!(child.directory, Path::new("/work"));
        assert_eq!(child.lineage.parent.as_deref(), Some("s"));
        assert_eq!(child.lineage.forked_through, Some(4));
        assert_eq!(child.confirmed, 4);
        let page = backend.read("s-f4", 1, 4).await.unwrap();
        assert_eq!(positions(&page), vec![1, 2, 3, 4]);
        match &page.records[2].entry {
            Entry::Extension(entry) => {
                assert_eq!(entry.owner, "bundled.context");
                assert_eq!(entry.kind, "summary");
                assert_eq!(entry.payload, opaque);
            }
            other => panic!("expected opaque extension record, got {other:?}"),
        }
        let child_text = format!("{:?}", page.records);
        assert!(!child_text.contains("past edit"), "{child_text}");
        assert!(!child_text.contains("\"receive\""), "{child_text}");
        assert!(!child_text.contains("receive\""), "{child_text}");

        // Forking at the answer excludes the later summary by position.
        let child7 = backend.fork(fork_req("s", 7)).await.unwrap();
        assert_eq!(child7.id, "s-f7");
        let page = backend.read("s-f7", 1, 7).await.unwrap();
        assert_eq!(positions(&page), vec![1, 2, 3, 4, 5, 6, 7]);

        // A trailing extension entry after a finished answer is a
        // valid boundary and is inherited verbatim, directory aside.
        let mut req8 = fork_req("s", 8);
        req8.directory_override = Some(PathBuf::from("/elsewhere"));
        let child8 = backend.fork(req8).await.unwrap();
        assert_eq!(child8.id, "s-f8");
        assert_eq!(child8.directory, Path::new("/elsewhere"));
        let page = backend.read("s-f8", 1, 8).await.unwrap();
        assert_eq!(positions(&page), vec![1, 2, 3, 4, 5, 6, 7, 8]);

        // Forking must not switch the active session: the next append
        // still lands in the parent at its next position.
        assert_eq!(
            backend.append(user(11, "parent continues")).await.unwrap(),
            11
        );
        let page = backend.read("s", 11, 11).await.unwrap();
        match &page.records[0].entry {
            Entry::User(text) => assert_eq!(text, "parent continues"),
            other => panic!("expected parent user record, got {other:?}"),
        }
        let page = backend.read("s-f8", 1, 11).await.unwrap();
        assert_eq!(positions(&page), vec![1, 2, 3, 4, 5, 6, 7, 8]);
        assert!(!format!("{:?}", page.records).contains("parent continues"));

        // Only an explicit open switches: appending to the opened
        // fork stays in the child and leaves the parent untouched.
        backend.open("s-f4").await.unwrap();
        assert_eq!(
            backend
                .append(assistant(5, "child branch", &[]))
                .await
                .unwrap(),
            5
        );
        let page = backend.read("s-f4", 5, 5).await.unwrap();
        match &page.records[0].entry {
            Entry::Assistant(reply) => assert_eq!(reply.text, "child branch"),
            other => panic!("expected child assistant record, got {other:?}"),
        }
        let page = backend.read("s", 5, 6).await.unwrap();
        match &page.records[0].entry {
            Entry::Assistant(reply) => {
                assert_eq!(reply.calls.len(), 1);
                assert_eq!(reply.calls[0].id, "e1");
            }
            other => panic!("expected parent assistant record, got {other:?}"),
        }
        match &page.records[1].entry {
            Entry::Tool(outcome) => assert_eq!(outcome.content, "receive"),
            other => panic!("expected parent tool record, got {other:?}"),
        }
    }

    #[test]
    fn history_boundaries_track_open_calls_for_context() {
        let records = vec![
            user(1, "question"),
            assistant(2, "calling", &[("a", "read"), ("b", "search")]),
            ext(3, "ctx", "summary", json!({})),
            tool(4, "a", "one"),
            tool(5, "b", "two"),
            assistant(6, "answer", &[]),
            assistant(7, "more", &[]),
            user(8, "next"),
        ];
        assert_eq!(
            history_boundaries(&records),
            vec![true, false, false, false, true, true, true, true]
        );
    }

    /// Whether a fork may end after each record.
    fn forkable(records: &[Record]) -> Vec<bool> {
        let entries: Vec<ForkEntry> = records
            .iter()
            .map(|record| {
                let data = serde_json::to_value(RecordData::from(record)).unwrap();
                ForkEntry::from_record_json(&data).unwrap()
            })
            .collect();
        (1..=records.len() as u64)
            .map(|through| validate_fork_entries(&entries, through).is_ok())
            .collect()
    }

    #[test]
    fn two_calls_with_one_id_take_two_results_and_are_never_forked_over() {
        let records = vec![
            assistant(1, "hello", &[]),
            assistant(2, "calling", &[("a", "read"), ("a", "read")]),
            tool(3, "a", "one"),
            tool(4, "a", "two"),
            assistant(5, "done", &[]),
        ];
        // A summary may cut once both have a result, and drop the group.
        assert_eq!(
            history_boundaries(&records),
            vec![true, false, false, true, true]
        );
        // A fork would keep the group, whatever follows it.
        assert_eq!(forkable(&records), vec![true, false, false, false, false]);
    }

    #[test]
    fn a_later_group_may_use_an_id_again() {
        let records = vec![
            assistant(1, "calling", &[("a", "read")]),
            tool(2, "a", "one"),
            assistant(3, "done", &[]),
            user(4, "again"),
            assistant(5, "calling", &[("a", "read")]),
            tool(6, "a", "two"),
        ];
        assert_eq!(
            forkable(&records),
            vec![false, true, true, false, false, true]
        );
    }

    #[test]
    fn canonicalize_record_json_normalizes_empty_assistant_calls() {
        for mut record in [
            json!({"pos": 1, "entry": {"kind": "assistant", "reply": {"text": "a"}}}),
            json!({"pos": 1, "entry": {"kind": "assistant", "reply": {"text": "a", "calls": null}}}),
            json!({"pos": 1, "entry": {"kind": "assistant", "reply": {"text": "a", "calls": {}}}}),
            json!({"pos": 1, "entry": {"kind": "assistant", "text": "a", "calls": {}}}),
        ] {
            canonicalize_record_json(&mut record);
            let target = record["entry"].get("reply").unwrap_or(&record["entry"]);
            assert_eq!(target["calls"], json!([]));
        }
        let mut nonempty = json!({
            "pos": 1,
            "entry": {"kind": "assistant", "reply": {"calls": [{"id": "a"}]}}
        });
        canonicalize_record_json(&mut nonempty);
        assert_eq!(nonempty["entry"]["reply"]["calls"][0]["id"], json!("a"));
        let mut user_record = json!({"pos": 1, "entry": {"kind": "user", "text": "hi"}});
        canonicalize_record_json(&mut user_record);
        assert_eq!(user_record["entry"], json!({"kind": "user", "text": "hi"}));
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn cold_listing_is_bounded_isolates_corruption_and_measures_io() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("store");
        let store = Arc::new(FileByteStore::new(&root).unwrap());
        {
            let (_loaded, backend) = backend(store.clone()).await;
            for id in ["s1", "s2", "s3"] {
                backend.create(id, Path::new("/work")).await.unwrap();
                for step in 0..6 {
                    let user_pos = step * 2 + 1;
                    let answer_pos = user_pos + 1;
                    backend
                        .append(user(
                            user_pos,
                            &format!("{id} question {step} {}", "u".repeat(180)),
                        ))
                        .await
                        .unwrap();
                    backend
                        .append(assistant(
                            answer_pos,
                            &format!("{id} answer {step} {}", "a".repeat(240)),
                            &[],
                        ))
                        .await
                        .unwrap();
                }
            }
        }
        std::fs::write(root.join("broken.jsonl"), "not a header\n").unwrap();
        std::fs::write(
            root.join("corrupt-record.jsonl"),
            "{\"mote_header\":1,\"id\":\"corrupt-record\",\"directory\":\"/work\"}\nnot json\n",
        )
        .unwrap();
        let file_len = std::fs::metadata(root.join("s1.jsonl")).unwrap().len();
        let total_good_len: u64 = ["s1", "s2", "s3"]
            .iter()
            .map(|id| {
                std::fs::metadata(root.join(format!("{id}.jsonl")))
                    .unwrap()
                    .len()
            })
            .sum();

        // Cold list: one directory listing, descriptors from header + tail
        // probes only, corrupt unrelated file omitted, nothing cached.
        let list_store = Arc::new(FileByteStore::new(&root).unwrap());
        let (_loaded, list_backend) = backend(list_store.clone()).await;
        let before = list_store.counters();
        let listed = list_backend.list().await.unwrap();
        let list_counters = {
            let now = list_store.counters();
            ByteStoreCounters {
                list_calls: now.list_calls - before.list_calls,
                files_created: now.files_created - before.files_created,
                files_opened: now.files_opened - before.files_opened,
                read_calls: now.read_calls - before.read_calls,
                bytes_read: now.bytes_read - before.bytes_read,
                append_calls: now.append_calls - before.append_calls,
                bytes_written: now.bytes_written - before.bytes_written,
                sync_calls: now.sync_calls - before.sync_calls,
            }
        };
        assert_eq!(list_counters.list_calls, 1);
        assert_eq!(
            listed.iter().map(|d| d.id.as_str()).collect::<Vec<_>>(),
            vec!["s1", "s2", "s3"]
        );
        for desc in &listed {
            assert_eq!(desc.directory, Path::new("/work"));
            assert_eq!(desc.confirmed, 12);
        }
        assert!(
            list_counters.bytes_read > 0 && list_counters.bytes_read < total_good_len,
            "cold list read {} of {total_good_len} bytes: {list_counters:?}",
            list_counters.bytes_read
        );

        // The cold list retained no index: opening s1 in that VM still scans
        // the whole file once.
        let before = list_store.counters();
        let opened = list_backend.open("s1").await.unwrap();
        let open_counters = {
            let now = list_store.counters();
            ByteStoreCounters {
                list_calls: now.list_calls - before.list_calls,
                files_created: now.files_created - before.files_created,
                files_opened: now.files_opened - before.files_opened,
                read_calls: now.read_calls - before.read_calls,
                bytes_read: now.bytes_read - before.bytes_read,
                append_calls: now.append_calls - before.append_calls,
                bytes_written: now.bytes_written - before.bytes_written,
                sync_calls: now.sync_calls - before.sync_calls,
            }
        };
        assert_eq!(opened.descriptor.confirmed, 12);
        assert_eq!(open_counters.list_calls, 0);
        assert_eq!(open_counters.bytes_read, file_len);

        // Warm fork after open uses the cached index: it copies only the
        // indexed prefix bytes and never rescans the parent payload.
        let before = list_store.counters();
        let child = list_backend.fork(fork_req("s1", 8)).await.unwrap();
        let warm_fork_counters = {
            let now = list_store.counters();
            ByteStoreCounters {
                list_calls: now.list_calls - before.list_calls,
                files_created: now.files_created - before.files_created,
                files_opened: now.files_opened - before.files_opened,
                read_calls: now.read_calls - before.read_calls,
                bytes_read: now.bytes_read - before.bytes_read,
                append_calls: now.append_calls - before.append_calls,
                bytes_written: now.bytes_written - before.bytes_written,
                sync_calls: now.sync_calls - before.sync_calls,
            }
        };
        assert_eq!(child.id, "s1-f8");
        assert!(
            warm_fork_counters.bytes_read > 0 && warm_fork_counters.bytes_read < file_len,
            "warm fork read {} of {file_len} bytes: {warm_fork_counters:?}",
            warm_fork_counters.bytes_read
        );

        // Cold fork in a fresh VM scans the parent once for its index, then
        // copies the prefix from that index.
        let cold_fork_store = Arc::new(FileByteStore::new(&root).unwrap());
        let (_loaded, cold_fork_backend) = backend(cold_fork_store.clone()).await;
        let before = cold_fork_store.counters();
        let cold_child = cold_fork_backend.fork(fork_req("s2", 8)).await.unwrap();
        let cold_fork_counters = {
            let now = cold_fork_store.counters();
            ByteStoreCounters {
                list_calls: now.list_calls - before.list_calls,
                files_created: now.files_created - before.files_created,
                files_opened: now.files_opened - before.files_opened,
                read_calls: now.read_calls - before.read_calls,
                bytes_read: now.bytes_read - before.bytes_read,
                append_calls: now.append_calls - before.append_calls,
                bytes_written: now.bytes_written - before.bytes_written,
                sync_calls: now.sync_calls - before.sync_calls,
            }
        };
        assert_eq!(cold_child.id, "s2-f8");
        assert!(
            cold_fork_counters.bytes_read > file_len
                && cold_fork_counters.bytes_read < file_len + total_good_len,
            "cold fork read {} for {file_len}-byte parent: {cold_fork_counters:?}",
            cold_fork_counters.bytes_read
        );

        println!(
            "storage audit counters (workload: 3 sessions x 12 records, {file_len} bytes per session):"
        );
        println!("  cold list:  {list_counters:?}");
        println!("  cold open:  {open_counters:?}");
        println!("  warm fork:  {warm_fork_counters:?}");
        println!("  cold fork:  {cold_fork_counters:?}");

        // Cold descriptors of forked files keep lineage and confirmed position.
        let final_store = Arc::new(FileByteStore::new(&root).unwrap());
        let (_loaded, final_backend) = backend(final_store).await;
        let final_listed = final_backend.list().await.unwrap();
        let forked = final_listed
            .iter()
            .find(|desc| desc.id == "s1-f8")
            .expect("forked descriptor listed");
        assert_eq!(forked.directory, Path::new("/work"));
        assert_eq!(forked.confirmed, 8);
        assert_eq!(forked.lineage.parent.as_deref(), Some("s1"));
        assert_eq!(forked.lineage.forked_through, Some(8));
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn cold_listing_probe_matches_scan_and_handles_long_malformed_files() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("store");
        std::fs::create_dir_all(&root).unwrap();
        let header = |id: &str, directory: &str| {
            json!({"mote_header": 1, "id": id, "directory": directory}).to_string()
        };
        let user_line = |pos: u64, text: &str| {
            json!({"pos": pos, "entry": {"kind": "user", "text": text}}).to_string()
        };
        let h = header("unterminated", "/work");
        std::fs::write(
            root.join("unterminated.jsonl"),
            format!("{h}\n{}\n{}", user_line(1, "one"), user_line(2, "two")),
        )
        .unwrap();
        let h = header("torn", "/work");
        std::fs::write(
            root.join("torn.jsonl"),
            format!("{h}\n{}\n{{\"pos\":2,", user_line(1, "one")),
        )
        .unwrap();
        let h = header("only-torn", "/work");
        std::fs::write(root.join("only-torn.jsonl"), format!("{h}\n{{\"pos\":1,")).unwrap();
        for (id, value) in [
            (
                "bad-dir",
                json!({"mote_header": 1, "id": "bad-dir", "directory": ["/work"]}),
            ),
            (
                "bad-parent",
                json!({"mote_header": 1, "id": "bad-parent", "directory": "/work", "parent": 7}),
            ),
            (
                "bad-through",
                json!({
                    "mote_header": 1,
                    "id": "bad-through",
                    "directory": "/work",
                    "forked_through": "3"
                }),
            ),
        ] {
            std::fs::write(root.join(format!("{id}.jsonl")), format!("{value}\n")).unwrap();
        }

        let list_store = Arc::new(FileByteStore::new(&root).unwrap());
        let (_loaded, list_backend) = backend(list_store).await;
        let listed = list_backend.list().await.unwrap();
        assert_eq!(
            listed.iter().map(|d| d.id.as_str()).collect::<Vec<_>>(),
            vec!["only-torn", "torn", "unterminated"]
        );
        assert_eq!(listed[0].confirmed, 0);
        assert_eq!(listed[1].confirmed, 1);
        assert_eq!(listed[2].confirmed, 2);
        for desc in &listed {
            assert_eq!(desc.directory, Path::new("/work"));
        }

        let open_store = Arc::new(FileByteStore::new(&root).unwrap());
        let (_loaded, open_backend) = backend(open_store).await;
        for (id, confirmed) in [("only-torn", 0), ("torn", 1), ("unterminated", 2)] {
            let opened = open_backend.open(id).await.unwrap();
            assert_eq!(opened.descriptor.confirmed, confirmed, "{id}");
        }
        let page = open_backend.read("unterminated", 1, 2).await.unwrap();
        assert_eq!(positions(&page), vec![1, 2]);
        for id in ["bad-dir", "bad-parent", "bad-through"] {
            let err = err_text(open_backend.open(id).await);
            assert!(err.contains("corrupt session header"), "{id}: {err}");
        }

        let long_root = dir.path().join("long-store");
        std::fs::create_dir_all(&long_root).unwrap();
        let long_dir = format!("/work/{}", "d".repeat(20_000));
        let long_text = "x".repeat(20_000);
        let long_h = header("long", &long_dir);
        let long_line = user_line(1, &long_text);
        let long_file = long_root.join("long.jsonl");
        std::fs::write(&long_file, format!("{long_h}\n{long_line}\n")).unwrap();
        let long_len = std::fs::metadata(&long_file).unwrap().len();
        let long_store = Arc::new(FileByteStore::new(&long_root).unwrap());
        let (_loaded, long_backend) = backend(long_store.clone()).await;
        let before = long_store.counters();
        let long_listed = long_backend.list().await.unwrap();
        let now = long_store.counters();
        let read_calls = now.read_calls - before.read_calls;
        let bytes_read = now.bytes_read - before.bytes_read;
        assert_eq!(long_listed.len(), 1);
        assert_eq!(long_listed[0].id, "long");
        assert_eq!(long_listed[0].directory, Path::new(&long_dir));
        assert_eq!(long_listed[0].confirmed, 1);
        assert!(
            read_calls <= 16,
            "long-line probe used {read_calls} read calls ({bytes_read} bytes) for {long_len} bytes"
        );
        println!(
            "long-line cold list counters: file_len={long_len}, read_calls={read_calls}, bytes_read={bytes_read}"
        );
        let (_loaded, long_open_backend) = backend(long_store).await;
        let opened = long_open_backend.open("long").await.unwrap();
        assert_eq!(opened.descriptor.confirmed, 1);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn legacy_custom_store_without_fork_metadata_validates_boundaries() {
        let source = r#"
local function record(pos, entry)
    return { pos = pos, entry = entry }
end
local function records_for(id)
    if id == "badseq" then
        return {
            record(1, { kind = "user", text = "question" }),
            record(3, { kind = "user", text = "gap" }),
        }
    elseif id == "beyond" then
        return {
            record(1, { kind = "user", text = "question" }),
            record(2, { kind = "user", text = "extra" }),
            record(3, { kind = "user", text = "more" }),
        }
    end
    local calls = mote.json.array()
    calls[1] = { id = "c1", name = "read", args = "{}" }
    return {
        record(1, { kind = "user", text = "question" }),
        record(2, {
            kind = "assistant",
            reply = { text = "", calls = calls },
        }),
        record(3, {
            kind = "tool",
            outcome = { id = "c1", status = "succeeded", content = "ok" },
        }),
        record(4, { kind = "assistant", reply = { text = "done", calls = mote.json.array() } }),
    }
end
mote.store.register({
    read = function(id, first, last)
        local all = records_for(id)
        local records = mote.json.array()
        local limit = math.min(last, #all)
        if id == "beyond" then
            limit = #all
        end
        for i = first, limit do
            records[#records + 1] = all[i]
        end
        return { records = records }
    end,
    fork = function(req)
        return {
            id = req.parent .. "-f" .. tostring(req.through),
            directory = req.directory_override or "/work",
            lineage = { parent = req.parent, forked_through = req.through },
            confirmed = req.through,
        }
    end,
})
"#;
        let loaded = load_host(None, vec![("legacy.store".to_string(), source.to_string())])
            .await
            .unwrap();
        assert!(loaded.diagnostics.is_empty(), "{:?}", loaded.diagnostics);
        let backend = LuaSessionBackend::new(loaded.host.clone(), "legacy.store");

        let child = backend.fork(fork_req("good", 4)).await.unwrap();
        assert_eq!(child.id, "good-f4");
        assert_eq!(child.confirmed, 4);

        let err = err_text(backend.fork(fork_req("good", 2)).await);
        assert!(err.contains("splits a call group"), "{err}");
        let err = err_text(backend.fork(fork_req("good", 1)).await);
        assert!(err.contains("not a complete boundary"), "{err}");

        let err = err_text(backend.fork(fork_req("badseq", 2)).await);
        assert!(err.contains("invalid fork record sequence"), "{err}");
        let err = err_text(backend.fork(fork_req("beyond", 2)).await);
        assert!(err.contains("beyond fork boundary"), "{err}");
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn lua_policy_torn_tail_recovers() {
        let dir = TempDir::new().unwrap();
        let root = dir.path().join("sessions");
        let store = Arc::new(FileByteStore::new(&root).unwrap());
        let file = root.join("t.jsonl");
        {
            let (_loaded, backend) = backend(store.clone()).await;
            backend.create("t", Path::new("/work")).await.unwrap();
            backend.append(user(1, "hello")).await.unwrap();
            backend.append(assistant(2, "hi", &[])).await.unwrap();
        }
        // Simulate a crash mid-append: partial record bytes, no newline.
        {
            use std::io::Write;
            let mut f = std::fs::OpenOptions::new()
                .append(true)
                .open(&file)
                .unwrap();
            write!(f, "{{\"pos\":3,\"entry\":{{\"kind\":\"user\"").unwrap();
        }
        {
            let (_loaded, backend) = backend(store.clone()).await;
            let opened = backend.open("t").await.unwrap();
            assert_eq!(
                opened.descriptor.confirmed, 2,
                "torn fragment is not confirmed"
            );
            // Appending terminates the fragment and retries position 3.
            assert_eq!(backend.append(user(3, "after torn")).await.unwrap(), 3);
        }
        {
            let (_loaded, backend) = backend(store.clone()).await;
            let page = backend.read("t", 1, 3).await.unwrap();
            assert_eq!(positions(&page), vec![1, 2, 3]);
            assert_eq!(page.records[2].pos, 3);
        }
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn lua_policy_corrupt_interior_fails() {
        let dir = TempDir::new().unwrap();
        let root = dir.path().join("sessions");
        let store = Arc::new(FileByteStore::new(&root).unwrap());
        let file = root.join("c.jsonl");

        {
            let (_loaded, backend) = backend(store.clone()).await;
            backend.create("c", Path::new("/work")).await.unwrap();
            backend.append(user(1, "one")).await.unwrap();
            backend.append(assistant(2, "two", &[])).await.unwrap();
            backend.append(user(3, "three")).await.unwrap();
        }
        let original: Vec<String> = std::fs::read_to_string(&file)
            .unwrap()
            .lines()
            .map(str::to_string)
            .collect();
        assert_eq!(original.len(), 4);

        // Warm reads validate the exact bytes at the indexed offsets:
        // same-length garbage over record 2 fails instead of skipping.
        {
            let (_loaded, backend) = backend(store.clone()).await;
            backend.open("c").await.unwrap();
            let mut lines = original.clone();
            lines[2] = "x".repeat(lines[2].len());
            std::fs::write(&file, lines.join("\n") + "\n").unwrap();
            let err = err_text(backend.read("c", 2, 2).await);
            assert!(err.contains("corrupt record 2"), "{err}");
        }

        let rewrite = |lines: &[String]| {
            std::fs::write(&file, format!("{}\n", lines.join("\n"))).unwrap();
        };
        // Interior garbage line: cold open fails rather than skipping it.
        {
            let mut lines = original.clone();
            lines[2] = "not json".to_string();
            rewrite(&lines);
            let (_loaded, backend) = backend(store.clone()).await;
            let err = err_text(backend.open("c").await);
            assert!(err.contains("corrupt"), "{err}");
        }
        // Gap: record 2 removed, position 3 follows position 1.
        {
            let mut lines = original.clone();
            lines.remove(2);
            rewrite(&lines);
            let (_loaded, backend) = backend(store.clone()).await;
            let err = err_text(backend.open("c").await);
            assert!(err.contains("corrupt"), "{err}");
        }
        // Duplicate: record 1 repeated.
        {
            let mut lines = original.clone();
            lines.insert(2, original[1].clone());
            rewrite(&lines);
            let (_loaded, backend) = backend(store.clone()).await;
            let err = err_text(backend.open("c").await);
            assert!(err.contains("corrupt"), "{err}");
        }
    }

    struct NullOwner;

    impl crate::extensions::runtime::VmOwner for NullOwner {
        fn invoke(&mut self, _req: InvokeRequest) -> Pending<'static, ResultOf<JsonValue>> {
            Box::pin(async { Ok(JsonValue::Null) })
        }
    }

    struct NullDirectModel;

    impl DirectModel for NullDirectModel {
        fn request(
            &self,
            _req: crate::contracts::DirectRequest,
            _cancel: crate::contracts::CancelToken,
        ) -> Pending<'_, ResultOf<crate::contracts::Reply>> {
            Box::pin(async {
                Ok(crate::contracts::Reply {
                    thinking: String::new(),
                    sources: Vec::new(),
                    effort: None,
                    replay: None,

                    usage: None,
                    metadata: None,
                    text: String::new(),
                    calls: Vec::new(),
                })
            })
        }
    }

    #[tokio::test]
    async fn direct_model_builder_attaches_to_store_requests() {
        let host = crate::extensions::runtime::spawn_owner(NullOwner);
        let bare = LuaSessionBackend::new(host.clone(), "owner");
        let req = bare.request("store.list", CallbackKind::StoreList, vec![]);
        assert!(req.services.direct_model.is_none());

        let wired = LuaSessionBackend::new(host, "owner")
            .with_direct_model(Arc::new(NullDirectModel) as Arc<dyn DirectModel>);
        let req = wired.request("store.list", CallbackKind::StoreList, vec![]);
        assert!(req.services.direct_model.is_some());
    }
}
