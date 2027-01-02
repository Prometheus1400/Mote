//! Filesystem byte storage: the rooted [`ByteStore`] that the Lua store
//! policy runs on. Each append takes the file's exclusive lock, checks the
//! length the caller expects and flushes the bytes before it confirms them.

use std::collections::HashMap;
use std::fs::{File, OpenOptions, TryLockError};
use std::io;
#[cfg(unix)]
use std::os::unix::fs::FileExt;
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use crate::contracts::{ByteStore, Fault, Pending, ResultOf};

/// Byte/read counters snapshot for the rooted [`FileByteStore`]. Comparing
/// a cold scan with a warm range read shows how much rescan work the
/// Lua index avoids: cold open reads the whole file, warm reads only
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
    path: PathBuf,
}

/// How long an append waits for another writer's exclusive lock on the
/// same file. A locked append only writes and flushes one batch, so a
/// longer wait means the lock holder is stuck.
const APPEND_LOCK_WAIT: Duration = Duration::from_secs(5);

/// Exclusive lock on a session file for one append. Dropping it unlocks,
/// so every return path, including errors, releases the lock.
struct AppendLock<'a>(&'a File);

impl Drop for AppendLock<'_> {
    fn drop(&mut self) {
        let _ = self.0.unlock();
    }
}

/// What an append does when the OS cannot take the lock.
#[derive(Debug, PartialEq, Eq)]
enum LockFailure {
    /// The filesystem has no lock support (some NFS, SMB and FUSE mounts).
    /// The append continues unlocked, with the length check still running.
    Unsupported,
    /// Any other error. The save fails and writes nothing.
    Fatal,
}

/// Decide how to handle a failed lock attempt. std does not map every
/// "no lock support" code to `ErrorKind::Unsupported`, so the raw Unix
/// codes are checked too.
fn lock_failure(err: &io::Error) -> LockFailure {
    if err.kind() == io::ErrorKind::Unsupported || unsupported_os_code(err.raw_os_error()) {
        LockFailure::Unsupported
    } else {
        LockFailure::Fatal
    }
}

#[cfg(unix)]
fn unsupported_os_code(code: Option<i32>) -> bool {
    matches!(
        code,
        Some(code) if code == libc::ENOLCK || code == libc::ENOTSUP || code == libc::EOPNOTSUPP
    )
}

#[cfg(not(unix))]
fn unsupported_os_code(_code: Option<i32>) -> bool {
    false
}

/// Take the file's exclusive OS lock, waiting at most `wait`. The lock is
/// per open file, so two handles in one process conflict too. `None`
/// means the filesystem cannot lock at all: the caller then writes
/// unlocked, so two writers are not fully protected on such a filesystem.
fn lock_for_append<'a>(
    file: &'a File,
    path: &Path,
    wait: Duration,
) -> ResultOf<Option<AppendLock<'a>>> {
    let deadline = Instant::now() + wait;
    loop {
        match file.try_lock() {
            Ok(()) => return Ok(Some(AppendLock(file))),
            Err(TryLockError::WouldBlock) if Instant::now() < deadline => {
                std::thread::sleep(Duration::from_millis(2));
            }
            Err(TryLockError::WouldBlock) => {
                return Err(Fault::Save(format!(
                    "timed out waiting for the lock on {}",
                    path.display()
                )));
            }
            Err(TryLockError::Error(err)) => match lock_failure(&err) {
                LockFailure::Unsupported => return Ok(None),
                LockFailure::Fatal => {
                    return Err(Fault::Save(format!(
                        "cannot lock {}: {err}",
                        path.display()
                    )));
                }
            },
        }
    }
}

/// Rooted [`ByteStore`] over a configured directory: every path is
/// resolved inside the root (lexical `..` escapes and symlinked escapes
/// are rejected), handles are issued only for files under the root, and
/// `append` checks the expected length, writes and flushes durably
/// (`sync_all`) under the file's exclusive lock, returning the confirmed
/// byte length, so a confirmed length is always a contiguous durable prefix.
/// Handles live until `close`; the Lua `mote.store.io` surface has no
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
    lock_wait: Duration,
}

impl FileByteStore {
    pub fn new(root: &Path) -> ResultOf<FileByteStore> {
        Self::with_lock_wait(root, APPEND_LOCK_WAIT)
    }

    fn with_lock_wait(root: &Path, lock_wait: Duration) -> ResultOf<FileByteStore> {
        Ok(FileByteStore {
            inner: Arc::new(FileByteStoreInner::new(root, lock_wait)?),
        })
    }

    pub fn root(&self) -> &Path {
        &self.inner.root
    }

    pub fn counters(&self) -> ByteStoreCounters {
        self.inner.counters.snapshot()
    }
}

/// Write `bytes` at `offset` and flush them durably (`sync_all`). Callers
/// hold the append lock, so the offset is the end of the file.
fn write_and_flush(file: &File, offset: u64, bytes: &[u8]) -> ResultOf<()> {
    let mut done = 0usize;
    let mut at = offset;
    while done < bytes.len() {
        #[cfg(unix)]
        let written = file.write_at(&bytes[done..], at);
        #[cfg(not(unix))]
        let written = {
            use std::io::{Seek, SeekFrom, Write};
            let mut file = file;
            file.seek(SeekFrom::Start(at))
                .and_then(|_| file.write(&bytes[done..]))
        };
        match written {
            Ok(0) => return Err(Fault::Save("append wrote 0 bytes".to_string())),
            Ok(n) => {
                done += n;
                at += n as u64;
            }
            Err(err) if err.kind() == io::ErrorKind::Interrupted => continue,
            Err(err) => return Err(Fault::Save(format!("append failed: {err}"))),
        }
    }
    file.sync_all()
        .map_err(|err| Fault::Save(format!("sync failed: {err}")))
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
    fn new(root: &Path, lock_wait: Duration) -> ResultOf<FileByteStoreInner> {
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
            lock_wait,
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

    fn register(&self, file: File, path: PathBuf) -> crate::contracts::StoreHandle {
        let id = self.next_handle.fetch_add(1, Ordering::SeqCst);
        self.files
            .lock()
            .unwrap()
            .insert(id, Arc::new(Mutex::new(OpenFile { file, path })));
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
        Ok(self.register(file, resolved))
    }

    fn open_sync(&self, path: PathBuf) -> ResultOf<crate::contracts::StoreHandle> {
        let resolved = self.resolve(&path)?;
        let file = OpenOptions::new()
            .read(true)
            .write(true)
            .open(&resolved)
            .map_err(|err| Fault::Read(format!("cannot open {}: {err}", resolved.display())))?;
        self.counters.files_opened.fetch_add(1, Ordering::SeqCst);
        Ok(self.register(file, resolved))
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

    /// Length check, write and flush under one exclusive lock. A mismatch
    /// writes nothing. A failed write or flush is rolled back to the
    /// expected length, so a failed append never leaves bytes behind.
    fn append_sync(
        &self,
        handle: crate::contracts::StoreHandle,
        expected_len: u64,
        bytes: Vec<u8>,
    ) -> ResultOf<Option<u64>> {
        let open = self.handle_file(handle)?;
        let guard = open.lock().unwrap();
        let _lock = lock_for_append(&guard.file, &guard.path, self.lock_wait)?;
        let len = guard
            .file
            .metadata()
            .map_err(|err| Fault::Save(format!("append failed: {err}")))?
            .len();
        if len != expected_len {
            return Ok(None);
        }
        let written = write_and_flush(&guard.file, expected_len, &bytes);
        if let Err(err) = written {
            let _ = guard.file.set_len(expected_len);
            return Err(err);
        }
        let confirmed = guard
            .file
            .metadata()
            .map_err(|err| Fault::Save(format!("sync failed: {err}")))?
            .len();
        self.counters.append_calls.fetch_add(1, Ordering::SeqCst);
        self.counters
            .bytes_written
            .fetch_add(bytes.len() as u64, Ordering::SeqCst);
        self.counters.sync_calls.fetch_add(1, Ordering::SeqCst);
        Ok(Some(confirmed))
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
    fn root(&self) -> Option<&Path> {
        Some(&self.inner.root)
    }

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
        expected_len: u64,
        bytes: Vec<u8>,
    ) -> Pending<'_, ResultOf<Option<u64>>> {
        let inner = self.inner.clone();
        Box::pin(async move {
            run_blocking(inner, move |inner| {
                inner.append_sync(handle, expected_len, bytes)
            })
            .await
        })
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

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn byte_store_is_rooted_exclusive_and_counted() {
        let dir = tempfile::tempdir().unwrap();
        let store = Arc::new(FileByteStore::new(&dir.path().join("root")).unwrap());
        let handle = store.create_exclusive(Path::new("a.jsonl")).await.unwrap();
        assert!(matches!(
            store.create_exclusive(Path::new("a.jsonl")).await,
            Err(Fault::Save(_))
        ));
        assert_eq!(
            store.append(handle, 0, b"hello\n".to_vec()).await.unwrap(),
            Some(6)
        );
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

    /// Opens `path` as a separate handle and reports whether it can take
    /// the exclusive lock now, i.e. no append still holds it.
    fn lock_is_free(path: &Path) -> bool {
        let probe = OpenOptions::new().read(true).open(path).unwrap();
        let free = probe.try_lock().is_ok();
        let _ = probe.unlock();
        free
    }

    #[tokio::test]
    async fn append_checks_length_under_lock_and_writes_nothing_on_mismatch() {
        let dir = tempfile::tempdir().unwrap();
        let store = FileByteStore::new(dir.path()).unwrap();
        let path = store.root().join("a.jsonl");
        let first = store.create_exclusive(Path::new("a.jsonl")).await.unwrap();
        // A second handle on the same file, as a second host would hold.
        let second = store.open(path.clone()).await.unwrap();
        assert_eq!(
            store.append(first, 0, b"one\n".to_vec()).await.unwrap(),
            Some(4)
        );
        assert!(lock_is_free(&path));
        // The second handle still expects an empty file: refused, nothing written.
        assert_eq!(
            store.append(second, 0, b"two\n".to_vec()).await.unwrap(),
            None
        );
        assert_eq!(std::fs::read(&path).unwrap(), b"one\n");
        assert!(lock_is_free(&path));
        assert_eq!(
            store.append(second, 4, b"two\n".to_vec()).await.unwrap(),
            Some(8)
        );
        assert_eq!(std::fs::read(&path).unwrap(), b"one\ntwo\n");
        assert!(lock_is_free(&path));
    }

    #[tokio::test]
    async fn append_gives_up_on_a_held_lock_and_writes_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let wait = Duration::from_millis(100);
        let store = FileByteStore::with_lock_wait(dir.path(), wait).unwrap();
        let path = store.root().join("a.jsonl");
        let handle = store.create_exclusive(Path::new("a.jsonl")).await.unwrap();
        let holder = OpenOptions::new()
            .read(true)
            .write(true)
            .open(&path)
            .unwrap();
        holder.lock().unwrap();
        let started = Instant::now();
        let err = store
            .append(handle, 0, b"blocked\n".to_vec())
            .await
            .unwrap_err();
        assert!(
            format!("{err:?}").contains("timed out waiting for the lock"),
            "{err:?}"
        );
        assert!(started.elapsed() >= wait);
        assert_eq!(std::fs::read(&path).unwrap(), b"");
        holder.unlock().unwrap();
        assert_eq!(
            store
                .append(handle, 0, b"blocked\n".to_vec())
                .await
                .unwrap(),
            Some(8)
        );
    }

    #[test]
    fn lock_failure_proceeds_only_where_the_filesystem_cannot_lock() {
        assert_eq!(
            lock_failure(&io::Error::from(io::ErrorKind::Unsupported)),
            LockFailure::Unsupported
        );
        assert_eq!(
            lock_failure(&io::Error::from(io::ErrorKind::PermissionDenied)),
            LockFailure::Fatal
        );
        #[cfg(unix)]
        {
            for code in [libc::ENOLCK, libc::ENOTSUP, libc::EOPNOTSUPP] {
                assert_eq!(
                    lock_failure(&io::Error::from_raw_os_error(code)),
                    LockFailure::Unsupported,
                    "os code {code}"
                );
            }
            assert_eq!(
                lock_failure(&io::Error::from_raw_os_error(libc::EIO)),
                LockFailure::Fatal
            );
        }
    }
}
