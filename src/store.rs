//! Session backend adapter: the selected backend is invoked through the
//! host with owned DTOs, and [`BackendWriter`] adapts any
//! [`SessionBackend`] to the append-only [`Store`] used by the session
//! writer. The JSONL policy lives in `bundled/store/jsonl.luau` and uses
//! the `ByteStore` primitives exposed as `mote.store.io.*` (exclusive
//! creation, listing, buffered reads at byte offsets, appends, sync
//! returning the confirmed byte count).
//!
//! Luau contract: the selected backend owner exports
//! `store.list`, `store.create(id, directory)`, `store.open(id)`,
//! `store.read(id, first, last)`, `store.fork(req)` and
//! `store.append(record)` returning the DTOs in `crate::contracts`
//! (`Vec<SessionDescriptor>`, `SessionDescriptor`, `OpenedSession`,
//! `PageData`, `SessionDescriptor`, confirmed `Pos`). Only the selected
//! backend is ever invoked for list/create/open.

use std::collections::HashMap;
use std::fs::{File, OpenOptions};
use std::io;
#[cfg(unix)]
use std::os::unix::fs::FileExt;
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};

use serde_json::json;

use crate::contracts::{
    ByteStore, CharEstimator, DirectModel, Fault, ForkRequest, JsonValue, OpenedSession, Page,
    PageData, Pending, Pos, Record, RecordData, ResultOf, SessionBackend, SessionDescriptor, Store,
};
use crate::runtime::{CallbackKind, HostHandle, HostServices, InvokeRequest};

pub struct LuauSessionBackend {
    host: HostHandle,
    owner: String,
    store_io: Option<Arc<dyn ByteStore>>,
    direct_model: Option<Arc<dyn DirectModel>>,
}

impl LuauSessionBackend {
    pub fn new(host: HostHandle, owner: impl Into<String>) -> LuauSessionBackend {
        LuauSessionBackend {
            host,
            owner: owner.into(),
            store_io: None,
            direct_model: None,
        }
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
        let generation = self.host.generation();
        let cancel = self.host.cancel_token();
        let mut services = HostServices::new(generation, cancel.clone(), Arc::new(CharEstimator));
        services.store_io = self.store_io.clone();
        services.direct_model = self.direct_model.clone();
        InvokeRequest::new(generation, cancel, self.owner.clone(), export, kind, args)
            .with_services(services)
    }
}

impl SessionBackend for LuauSessionBackend {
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

    fn fork(&self, req: ForkRequest) -> Pending<'_, ResultOf<SessionDescriptor>> {
        let host = self.host.clone();
        let parent = req.parent.clone();
        let through = req.through;
        let mut arg = json!({ "parent": parent, "through": through });
        if let Some(dir) = &req.directory_override {
            arg["directory_override"] = json!(dir);
        }
        let invoke = self.request("store.fork", CallbackKind::StoreFork, vec![arg]);
        Box::pin(async move {
            let value = host.invoke(invoke).await?;
            serde_json::from_value(value).map_err(|err| {
                Fault::extension("store", format!("backend returned invalid fork: {err}"))
            })
        })
    }

    fn append(&self, record: Record) -> Pending<'_, ResultOf<Pos>> {
        let host = self.host.clone();
        let data = RecordData::from(&record);
        let args = vec![serde_json::to_value(&data).unwrap_or(JsonValue::Null)];
        let req = self.request("store.append", CallbackKind::StoreAppend, args);
        Box::pin(async move {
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
    bundled_with(crate::extensions::assets::BundledSources::default_mode())
}

/// [`bundled`] over an explicit source set (tests: temporary tree).
pub fn bundled_with(sources: crate::extensions::assets::BundledSources) -> Vec<(String, String)> {
    sources.specs_for(&[BUNDLED_OWNER])
}

/// [`bundled`] with the disk mode rooted at `root` (a `bundled/`
/// shaped temporary tree in tests).
pub fn bundled_with_root(root: &std::path::Path) -> Vec<(String, String)> {
    bundled_with(crate::extensions::assets::BundledSources::with_disk_root(
        root.to_path_buf(),
    ))
}

/// Byte/read counters snapshot for the rooted [`FileByteStore`]. Comparing
/// a cold scan with a warm range read shows how much rescan work the
/// Luau index avoids: cold open reads the whole file, warm reads only
/// the requested record ranges.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ByteStoreCounters {
    pub list_calls: u64,
    pub files_created: u64,
    pub files_opened: u64,
    pub read_calls: u64,
    pub bytes_read: u64,
    pub append_calls: u64,
    pub bytes_written: u64,
    pub sync_calls: u64,
}

#[derive(Default)]
struct CounterSet {
    list_calls: AtomicU64,
    files_created: AtomicU64,
    files_opened: AtomicU64,
    read_calls: AtomicU64,
    bytes_read: AtomicU64,
    append_calls: AtomicU64,
    bytes_written: AtomicU64,
    sync_calls: AtomicU64,
}

impl CounterSet {
    fn snapshot(&self) -> ByteStoreCounters {
        ByteStoreCounters {
            list_calls: self.list_calls.load(Ordering::SeqCst),
            files_created: self.files_created.load(Ordering::SeqCst),
            files_opened: self.files_opened.load(Ordering::SeqCst),
            read_calls: self.read_calls.load(Ordering::SeqCst),
            bytes_read: self.bytes_read.load(Ordering::SeqCst),
            append_calls: self.append_calls.load(Ordering::SeqCst),
            bytes_written: self.bytes_written.load(Ordering::SeqCst),
            sync_calls: self.sync_calls.load(Ordering::SeqCst),
        }
    }
}

struct OpenFile {
    file: File,
}

/// Rooted [`ByteStore`] over a configured directory: every path is
/// resolved inside the root (lexical `..` escapes and symlinked escapes
/// are rejected), handles are issued only for files under the root, and
/// `sync` flushes durably (`sync_all`) returning the confirmed byte
/// length, so a confirmed length is always a contiguous durable prefix.
/// Handles live until `close`; the Luau `mote.store.io` surface has no
/// close, so policy-opened handles live for the load's lifetime.
/// Every filesystem operation runs on Tokio blocking pool via
/// run_blocking, never inline on the async executor.
pub struct FileByteStore {
    inner: Arc<FileByteStoreInner>,
}

struct FileByteStoreInner {
    root: PathBuf,
    files: Mutex<HashMap<u64, Arc<Mutex<OpenFile>>>>,
    next_handle: AtomicU64,
    counters: CounterSet,
}

impl FileByteStore {
    pub fn new(root: &Path) -> ResultOf<FileByteStore> {
        Ok(FileByteStore {
            inner: Arc::new(FileByteStoreInner::new(root)?),
        })
    }

    pub fn root(&self) -> &Path {
        &self.inner.root
    }

    pub fn counters(&self) -> ByteStoreCounters {
        self.inner.counters.snapshot()
    }
}

/// Run one blocking filesystem operation on Tokio's blocking pool,
/// keeping `std::fs` work (including `sync_all`) off the async
/// executor and the VM owner task.
async fn run_blocking<T>(
    inner: Arc<FileByteStoreInner>,
    work: impl FnOnce(Arc<FileByteStoreInner>) -> ResultOf<T> + Send + 'static,
) -> ResultOf<T>
where
    T: Send + 'static,
{
    tokio::task::spawn_blocking(move || work(inner))
        .await
        .map_err(|err| Fault::Read(format!("store task failed: {err}")))?
}

impl FileByteStoreInner {
    fn new(root: &Path) -> ResultOf<FileByteStoreInner> {
        std::fs::create_dir_all(root).map_err(|err| {
            Fault::Read(format!(
                "cannot create store root {}: {err}",
                root.display()
            ))
        })?;
        let canonical = root.canonicalize().map_err(|err| {
            Fault::Read(format!(
                "cannot resolve store root {}: {err}",
                root.display()
            ))
        })?;
        Ok(FileByteStoreInner {
            root: canonical,
            files: Mutex::new(HashMap::new()),
            next_handle: AtomicU64::new(1),
            counters: CounterSet::default(),
        })
    }

    fn resolve(&self, path: &Path) -> ResultOf<PathBuf> {
        let escapes = || Fault::Invalid(format!("path escapes store root: {}", path.display()));
        let candidate = if path.is_absolute() {
            let mut abs = PathBuf::from("/");
            for component in path.components() {
                match component {
                    Component::RootDir | Component::CurDir => {}
                    Component::Normal(part) => abs.push(part),
                    Component::ParentDir => {
                        abs.pop();
                    }
                    Component::Prefix(_) => return Err(escapes()),
                }
            }
            if abs != self.root && !abs.starts_with(&self.root) {
                return Err(escapes());
            }
            abs
        } else {
            let mut rel = PathBuf::new();
            for component in path.components() {
                match component {
                    Component::CurDir => {}
                    Component::Normal(part) => rel.push(part),
                    Component::ParentDir => {
                        if !rel.pop() {
                            return Err(escapes());
                        }
                    }
                    Component::RootDir | Component::Prefix(_) => return Err(escapes()),
                }
            }
            self.root.join(rel)
        };
        // Reject symlink escapes via the nearest existing ancestor.
        let mut ancestor = candidate.clone();
        loop {
            if ancestor.exists() {
                let canonical = ancestor.canonicalize().map_err(|err| {
                    Fault::Read(format!("cannot resolve {}: {err}", ancestor.display()))
                })?;
                if canonical != self.root && !canonical.starts_with(&self.root) {
                    return Err(escapes());
                }
                break;
            }
            if !ancestor.pop() {
                break;
            }
        }
        Ok(candidate)
    }

    fn register(&self, file: File) -> crate::contracts::StoreHandle {
        let id = self.next_handle.fetch_add(1, Ordering::SeqCst);
        self.files
            .lock()
            .unwrap()
            .insert(id, Arc::new(Mutex::new(OpenFile { file })));
        crate::contracts::StoreHandle(id)
    }

    fn handle_file(&self, handle: crate::contracts::StoreHandle) -> ResultOf<Arc<Mutex<OpenFile>>> {
        self.files
            .lock()
            .unwrap()
            .get(&handle.0)
            .cloned()
            .ok_or_else(|| Fault::Invalid(format!("unknown store handle {}", handle.0)))
    }

    fn list_sync(&self, directory: &Path) -> ResultOf<Vec<crate::contracts::StoreFile>> {
        let dir = self.resolve(directory)?;
        let mut out = Vec::new();
        let entries = std::fs::read_dir(&dir)
            .map_err(|err| Fault::Read(format!("cannot list {}: {err}", dir.display())))?;
        for entry in entries {
            let entry = entry.map_err(|err| Fault::Read(format!("cannot list store: {err}")))?;
            let kind = entry
                .file_type()
                .map_err(|err| Fault::Read(format!("cannot stat store entry: {err}")))?;
            if !kind.is_file() {
                continue;
            }
            let len = entry
                .metadata()
                .map_err(|err| Fault::Read(format!("cannot stat store entry: {err}")))?
                .len();
            out.push(crate::contracts::StoreFile {
                name: entry.file_name().to_string_lossy().into_owned(),
                len,
            });
        }
        out.sort_by(|a, b| a.name.cmp(&b.name));
        self.counters.list_calls.fetch_add(1, Ordering::SeqCst);
        Ok(out)
    }

    fn create_exclusive_sync(&self, path: &Path) -> ResultOf<crate::contracts::StoreHandle> {
        let resolved = self.resolve(path)?;
        let parent = resolved.parent().ok_or_else(|| {
            Fault::Save(format!("store path has no parent: {}", resolved.display()))
        })?;
        if !parent.is_dir() {
            return Err(Fault::Save(format!(
                "store directory does not exist: {}",
                parent.display()
            )));
        }
        let file = OpenOptions::new()
            .read(true)
            .write(true)
            .create_new(true)
            .open(&resolved)
            .map_err(|err| {
                Fault::Save(format!(
                    "cannot create {} exclusively: {err}",
                    resolved.display()
                ))
            })?;
        self.counters.files_created.fetch_add(1, Ordering::SeqCst);
        Ok(self.register(file))
    }

    fn open_sync(&self, path: PathBuf) -> ResultOf<crate::contracts::StoreHandle> {
        let resolved = self.resolve(&path)?;
        let file = OpenOptions::new()
            .read(true)
            .write(true)
            .open(&resolved)
            .map_err(|err| Fault::Read(format!("cannot open {}: {err}", resolved.display())))?;
        self.counters.files_opened.fetch_add(1, Ordering::SeqCst);
        Ok(self.register(file))
    }

    fn read_at_sync(
        &self,
        handle: crate::contracts::StoreHandle,
        offset: u64,
        len: usize,
    ) -> ResultOf<Vec<u8>> {
        let open = self.handle_file(handle)?;
        let mut buf = vec![0u8; len];
        let mut done = 0usize;
        {
            let guard = open.lock().unwrap();
            #[cfg(unix)]
            {
                while done < len {
                    match guard.file.read_at(&mut buf[done..], offset + done as u64) {
                        Ok(0) => break,
                        Ok(n) => done += n,
                        Err(err) if err.kind() == io::ErrorKind::Interrupted => continue,
                        Err(err) => return Err(Fault::Read(format!("read_at failed: {err}"))),
                    }
                }
            }
            #[cfg(not(unix))]
            {
                use std::io::{Read, Seek, SeekFrom};
                let mut file = &guard.file;
                file.seek(SeekFrom::Start(offset))
                    .map_err(|err| Fault::Read(format!("seek failed: {err}")))?;
                while done < len {
                    match file.read(&mut buf[done..]) {
                        Ok(0) => break,
                        Ok(n) => done += n,
                        Err(err) if err.kind() == io::ErrorKind::Interrupted => continue,
                        Err(err) => return Err(Fault::Read(format!("read_at failed: {err}"))),
                    }
                }
            }
        }
        buf.truncate(done);
        self.counters.read_calls.fetch_add(1, Ordering::SeqCst);
        self.counters
            .bytes_read
            .fetch_add(done as u64, Ordering::SeqCst);
        Ok(buf)
    }

    fn append_sync(&self, handle: crate::contracts::StoreHandle, bytes: Vec<u8>) -> ResultOf<()> {
        let open = self.handle_file(handle)?;
        let guard = open.lock().unwrap();
        let mut offset = guard
            .file
            .metadata()
            .map_err(|err| Fault::Save(format!("append failed: {err}")))?
            .len();
        let mut done = 0usize;
        while done < bytes.len() {
            #[cfg(unix)]
            let written = guard.file.write_at(&bytes[done..], offset);
            #[cfg(not(unix))]
            let written = {
                use std::io::{Seek, SeekFrom, Write};
                let mut file = &guard.file;
                file.seek(SeekFrom::Start(offset))
                    .and_then(|_| file.write(&bytes[done..]))
            };
            match written {
                Ok(0) => return Err(Fault::Save("append wrote 0 bytes".to_string())),
                Ok(n) => {
                    done += n;
                    offset += n as u64;
                }
                Err(err) if err.kind() == io::ErrorKind::Interrupted => continue,
                Err(err) => return Err(Fault::Save(format!("append failed: {err}"))),
            }
        }
        drop(guard);
        self.counters.append_calls.fetch_add(1, Ordering::SeqCst);
        self.counters
            .bytes_written
            .fetch_add(bytes.len() as u64, Ordering::SeqCst);
        Ok(())
    }

    fn sync_sync(&self, handle: crate::contracts::StoreHandle) -> ResultOf<u64> {
        let open = self.handle_file(handle)?;
        let guard = open.lock().unwrap();
        guard
            .file
            .sync_all()
            .map_err(|err| Fault::Save(format!("sync failed: {err}")))?;
        let len = guard
            .file
            .metadata()
            .map_err(|err| Fault::Save(format!("sync failed: {err}")))?
            .len();
        self.counters.sync_calls.fetch_add(1, Ordering::SeqCst);
        Ok(len)
    }

    fn len_sync(&self, handle: crate::contracts::StoreHandle) -> ResultOf<u64> {
        let open = self.handle_file(handle)?;
        let guard = open.lock().unwrap();
        Ok(guard
            .file
            .metadata()
            .map_err(|err| Fault::Read(format!("len failed: {err}")))?
            .len())
    }

    fn close_sync(&self, handle: crate::contracts::StoreHandle) -> ResultOf<()> {
        if self.files.lock().unwrap().remove(&handle.0).is_some() {
            Ok(())
        } else {
            Err(Fault::Invalid(format!("unknown store handle {}", handle.0)))
        }
    }
}

impl ByteStore for FileByteStore {
    fn list(&self, directory: &Path) -> Pending<'_, ResultOf<Vec<crate::contracts::StoreFile>>> {
        let inner = self.inner.clone();
        let directory = directory.to_path_buf();
        Box::pin(async move { run_blocking(inner, move |inner| inner.list_sync(&directory)).await })
    }

    fn create_exclusive(
        &self,
        path: &Path,
    ) -> Pending<'_, ResultOf<crate::contracts::StoreHandle>> {
        let inner = self.inner.clone();
        let path = path.to_path_buf();
        Box::pin(async move {
            run_blocking(inner, move |inner| inner.create_exclusive_sync(&path)).await
        })
    }

    fn open(&self, path: PathBuf) -> Pending<'_, ResultOf<crate::contracts::StoreHandle>> {
        let inner = self.inner.clone();
        Box::pin(async move { run_blocking(inner, move |inner| inner.open_sync(path)).await })
    }

    fn read_at(
        &self,
        handle: crate::contracts::StoreHandle,
        offset: u64,
        len: usize,
    ) -> Pending<'_, ResultOf<Vec<u8>>> {
        let inner = self.inner.clone();
        Box::pin(async move {
            run_blocking(inner, move |inner| inner.read_at_sync(handle, offset, len)).await
        })
    }

    fn append(
        &self,
        handle: crate::contracts::StoreHandle,
        bytes: Vec<u8>,
    ) -> Pending<'_, ResultOf<()>> {
        let inner = self.inner.clone();
        Box::pin(
            async move { run_blocking(inner, move |inner| inner.append_sync(handle, bytes)).await },
        )
    }

    fn sync(&self, handle: crate::contracts::StoreHandle) -> Pending<'_, ResultOf<u64>> {
        let inner = self.inner.clone();
        Box::pin(async move { run_blocking(inner, move |inner| inner.sync_sync(handle)).await })
    }

    fn len(&self, handle: crate::contracts::StoreHandle) -> Pending<'_, ResultOf<u64>> {
        let inner = self.inner.clone();
        Box::pin(async move { run_blocking(inner, move |inner| inner.len_sync(handle)).await })
    }

    fn close(&self, handle: crate::contracts::StoreHandle) -> Pending<'_, ResultOf<()>> {
        let inner = self.inner.clone();
        Box::pin(async move { run_blocking(inner, move |inner| inner.close_sync(handle)).await })
    }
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
    use tempfile::TempDir;

    /// Load the real extension host with only the bundled store spec and
    /// drive it through [`LuauSessionBackend`], exactly as production
    /// wiring does. No test-only Luau shim.
    async fn backend(store: Arc<FileByteStore>) -> (Loaded, LuauSessionBackend) {
        let loaded = load_host(None, bundled()).await.unwrap();
        assert!(
            loaded.diagnostics.is_empty(),
            "load diagnostics: {:?}",
            loaded.diagnostics
        );
        assert_eq!(loaded.selected(ROLE_SESSION_STORE), Some(BUNDLED_OWNER));
        let backend =
            LuauSessionBackend::new(loaded.host.clone(), BUNDLED_OWNER).with_store_io(store);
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
            entry: Entry::User(text.to_string()),
        }
    }

    fn assistant(pos: Pos, text: &str, calls: &[(&str, &str)]) -> Record {
        Record {
            pos,
            entry: Entry::Assistant(Reply {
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
            parent: parent.to_string(),
            through,
            directory_override: None,
        }
    }

    fn positions(page: &Page) -> Vec<Pos> {
        page.records.iter().map(|r| r.pos).collect()
    }

    #[test]
    fn bundled_reads_disk_source() {
        let specs = bundled();
        assert_eq!(specs.len(), 1);
        assert_eq!(specs[0].0, BUNDLED_OWNER);
        assert!(specs[0].1.contains("register_store"));
        let disk = std::fs::read_to_string(
            Path::new(env!("CARGO_MANIFEST_DIR")).join("bundled/store/jsonl.luau"),
        )
        .unwrap();
        assert_eq!(specs[0].1, disk);
    }

    #[tokio::test]
    async fn byte_store_is_rooted_exclusive_and_counted() {
        let dir = tempfile::tempdir().unwrap();
        let store = Arc::new(FileByteStore::new(&dir.path().join("root")).unwrap());
        let handle = store.create_exclusive(Path::new("a.jsonl")).await.unwrap();
        assert!(matches!(
            store.create_exclusive(Path::new("a.jsonl")).await,
            Err(Fault::Save(_))
        ));
        store.append(handle, b"hello\n".to_vec()).await.unwrap();
        assert_eq!(store.sync(handle).await.unwrap(), 6);
        assert_eq!(store.len(handle).await.unwrap(), 6);
        assert_eq!(store.read_at(handle, 0, 4).await.unwrap(), b"hell");
        assert_eq!(store.read_at(handle, 4, 100).await.unwrap(), b"o\n");
        let listed = store.list(Path::new("")).await.unwrap();
        assert_eq!(listed.len(), 1);
        assert_eq!(listed[0].name, "a.jsonl");
        assert_eq!(listed[0].len, 6);
        // Absolute path inside the root resolves; escapes are rejected.
        assert!(store.open(store.root().join("a.jsonl")).await.is_ok());
        assert!(matches!(
            store.create_exclusive(Path::new("../evil.jsonl")).await,
            Err(Fault::Invalid(_))
        ));
        assert!(matches!(
            store
                .open(PathBuf::from("/tmp/mote-store-escape.jsonl"))
                .await,
            Err(Fault::Invalid(_))
        ));
        let counters = store.counters();
        assert_eq!(counters.bytes_written, 6);
        assert!(counters.bytes_read >= 6);
        assert!(counters.sync_calls >= 1);
        store.close(handle).await.unwrap();
        assert!(store.read_at(handle, 0, 1).await.is_err());
    }

    #[tokio::test]
    async fn luau_policy_create_append_read_and_counters() {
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
    async fn luau_policy_fork_boundaries_and_summaries() {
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

    #[tokio::test(flavor = "multi_thread")]
    async fn luau_policy_torn_tail_recovers() {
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
    async fn luau_policy_corrupt_interior_fails() {
        let dir = TempDir::new().unwrap();
        let root = dir.path().join("sessions");
        let store = Arc::new(FileByteStore::new(&root).unwrap());
        let file = root.join("c.jsonl");
        let original: Vec<String>;
        {
            let (_loaded, backend) = backend(store.clone()).await;
            backend.create("c", Path::new("/work")).await.unwrap();
            backend.append(user(1, "one")).await.unwrap();
            backend.append(assistant(2, "two", &[])).await.unwrap();
            backend.append(user(3, "three")).await.unwrap();
        }
        original = std::fs::read_to_string(&file)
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

    impl crate::runtime::VmOwner for NullOwner {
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
        let host = crate::runtime::spawn_owner(NullOwner);
        let bare = LuauSessionBackend::new(host.clone(), "owner");
        let req = bare.request("store.list", CallbackKind::StoreList, vec![]);
        assert!(req.services.direct_model.is_none());

        let wired = LuauSessionBackend::new(host, "owner")
            .with_direct_model(Arc::new(NullDirectModel) as Arc<dyn DirectModel>);
        let req = wired.request("store.list", CallbackKind::StoreList, vec![]);
        assert!(req.services.direct_model.is_some());
    }
}
