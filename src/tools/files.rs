use anyhow::Context as _;
use std::fs::{File, FileType, Metadata, OpenOptions};
use std::io::{Read, Seek, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use serde_json::{Map, Value, json};

use super::shell::{StreamSink, shell_schema};
use crate::contracts::{
    Call, CallReport, CancelToken, Definition, Image, Outcome, Pending, Status, ToolContext, Tools,
};
use crate::images::{self, ImageStore};

pub struct NativeTools {
    root: PathBuf,
    /// Where `read` keeps the images it returns.
    images: Option<ImageStore>,
    files: Arc<FileLock>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum NativeOperation {
    Read,
    Edit,
    Write,
    Shell,
}

impl NativeOperation {
    const ALL: [Self; 4] = [Self::Read, Self::Edit, Self::Write, Self::Shell];

    fn parse(name: &str) -> Option<Self> {
        Self::ALL
            .into_iter()
            .find(|operation| operation.name() == name)
    }

    fn name(self) -> &'static str {
        match self {
            Self::Read => "read",
            Self::Edit => "edit",
            Self::Write => "write",
            Self::Shell => "shell",
        }
    }

    fn schema(self) -> Value {
        match self {
            Self::Read => read_schema(),
            Self::Edit => edit_schema(),
            Self::Write => write_schema(),
            Self::Shell => shell_schema(),
        }
    }

    fn definition(self) -> Definition {
        let description = match self {
            Self::Read => {
                "Read a file. Returns the whole text of a UTF-8 file, or shows you an image, up to 10 MiB. Fails on a directory."
            }
            Self::Edit => {
                "Replace one piece of text in a file. `old` must match the file exactly, with its whitespace, and occur only once: add surrounding lines until it does. Use this and not `write` to change part of a file."
            }
            Self::Write => {
                "Create a file, or replace everything in one. Creates missing parent directories. To change part of a file, use `edit`."
            }
            Self::Shell => {
                "Run a shell command in the workspace root and return its output and exit status. Each call starts a new shell, so `cd` and variables do not last. There is no terminal, so a command cannot ask for input. Of long output you get the start and the end."
            }
        };
        Definition::new(self.name(), self.schema().to_string()).described(description)
    }
}

/// Held by `edit` from its read to its replacement, and by `write` while it
/// replaces, so that parallel calls cannot drop each other's changes. One lock
/// for every path also covers symlinks and hard links to a file. Other
/// processes do not take it.
#[derive(Default)]
struct FileLock {
    held: Mutex<()>,
    /// Told when a call finds the lock taken, so a test can wait for that.
    #[cfg(test)]
    contended: std::sync::OnceLock<tokio::sync::mpsc::UnboundedSender<()>>,
}

impl FileLock {
    fn hold(&self) -> MutexGuard<'_, ()> {
        #[cfg(test)]
        if let Some(contended) = self.contended.get()
            && matches!(
                self.held.try_lock(),
                Err(std::sync::TryLockError::WouldBlock)
            )
        {
            let _ = contended.send(());
        }
        // It guards no data, so a panic while it was held leaves nothing broken.
        self.held.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// The lock for a change, or nothing if the call was cancelled while it
    /// waited, so that no change starts after that.
    fn hold_unless(&self, cancel: &CancelToken) -> Option<MutexGuard<'_, ()>> {
        let held = self.hold();
        (!cancel.is_cancelled()).then_some(held)
    }
}

impl NativeTools {
    pub fn new(root: PathBuf) -> NativeTools {
        NativeTools {
            root,
            images: None,
            files: Arc::default(),
        }
    }

    /// Let `read` return images, keeping their bytes in `store`.
    pub fn with_images(mut self, store: ImageStore) -> NativeTools {
        self.images = Some(store);
        self
    }

    fn cancelled(id: &str) -> Outcome {
        Outcome {
            children: Vec::new(),
            images: Vec::new(),
            id: id.to_string(),
            status: Status::Cancelled,
            content: "cancelled".to_string(),
        }
    }

    fn dispatch(
        &self,
        call: &Call,
        operation: Option<NativeOperation>,
        cancel: &CancelToken,
        before_commit: impl FnOnce(&Path),
    ) -> Outcome {
        let Some(operation) = operation else {
            return failed(&call.id, format!("unknown tool `{}`", call.name));
        };
        let args = match validate_args(&operation.schema(), &call.args) {
            Ok(args) => args,
            Err(error) => return failed(&call.id, format!("{error:#}")),
        };
        let text = |done: Option<String>| done.map(|content| (content, Vec::new()));
        // `None` is a change that was cancelled before it began.
        let result = match operation {
            NativeOperation::Read => self.read(&args).map(Some),
            NativeOperation::Edit => self.edit(&args, cancel, before_commit).map(text),
            NativeOperation::Write => self.write(&args, cancel).map(text),
            // Shell runs as a process; `run_ctx` dispatches it async.
            NativeOperation::Shell => {
                return failed(&call.id, "shell tool must run via run_ctx".to_string());
            }
        };
        match result {
            Ok(None) => NativeTools::cancelled(&call.id),
            Ok(Some((content, images))) => Outcome {
                children: Vec::new(),
                images,
                id: call.id.clone(),
                status: Status::Succeeded,
                content,
            },
            Err(error) => failed(&call.id, format!("{error:#}")),
        }
    }

    fn resolve(&self, path: &str) -> anyhow::Result<PathBuf> {
        if path.is_empty() {
            anyhow::bail!("invalid arguments: `path` must not be empty");
        }
        Ok(self.root.join(path))
    }

    fn read(&self, args: &Map<String, Value>) -> anyhow::Result<(String, Vec<Image>)> {
        let path = string_arg(args, "path")?;
        let full = existing_spelling(self.resolve(path)?);
        let bytes = read_whole(&full, path)?;
        if let Some(store) = &self.images
            && images::is_image(&bytes)
        {
            let prepared =
                images::prepare(bytes).map_err(|reason| anyhow::anyhow!("{path} {reason:#}"))?;
            store.save(&prepared.image)?;
            return Ok((prepared.describe(path), vec![prepared.image]));
        }
        String::from_utf8(bytes)
            .map(|text| (text, Vec::new()))
            .map_err(|_| anyhow::anyhow!("{path} is not valid UTF-8"))
    }

    fn edit(
        &self,
        args: &Map<String, Value>,
        cancel: &CancelToken,
        before_commit: impl FnOnce(&Path),
    ) -> anyhow::Result<Option<String>> {
        let path = string_arg(args, "path")?;
        let old = string_arg(args, "old")?;
        let new = string_arg(args, "new")?;
        if old.is_empty() {
            anyhow::bail!("invalid arguments: `old` must not be empty");
        }
        let full = self.resolve(path)?;
        let Some(_held) = self.files.hold_unless(cancel) else {
            return Ok(None);
        };
        let snapshot = read_whole(&full, path)?;
        let old_bytes = old.as_bytes();
        let (first, ambiguous) = locate(&snapshot, old_bytes);
        if ambiguous {
            anyhow::bail!("ambiguous match: `old` matches more than once in {path}");
        }
        let Some(index) = first else {
            anyhow::bail!("missing match: `old` was not found in {path}");
        };

        let mut replacement = Vec::with_capacity(snapshot.len() - old_bytes.len() + new.len());
        replacement.extend_from_slice(&snapshot[..index]);
        replacement.extend_from_slice(new.as_bytes());
        replacement.extend_from_slice(&snapshot[index + old_bytes.len()..]);

        self.commit_checked(path, &full, &snapshot, &replacement, before_commit)?;
        Ok(Some(format!("Replaced 1 occurrence in {path}.")))
    }

    /// Checked commit shared by checked editors: invoke `before_commit`,
    /// then write only if the file still matches the snapshot it was
    /// read as. A competing write in between is a conflict. The caller holds
    /// the file lock, so such a writer is outside these tools; one that
    /// writes after the comparison is still overwritten.
    fn commit_checked(
        &self,
        path: &str,
        full: &Path,
        snapshot: &[u8],
        replacement: &[u8],
        before_commit: impl FnOnce(&Path),
    ) -> anyhow::Result<()> {
        before_commit(full);
        let current = read_whole(full, path)?;
        if current != snapshot {
            anyhow::bail!("conflict: {path} changed since it was read");
        }
        replace_file(full, path, replacement)
    }

    fn write(
        &self,
        args: &Map<String, Value>,
        cancel: &CancelToken,
    ) -> anyhow::Result<Option<String>> {
        let path = string_arg(args, "path")?;
        let content = string_arg(args, "content")?;
        let full = self.resolve(path)?;
        let Some(_held) = self.files.hold_unless(cancel) else {
            return Ok(None);
        };
        if let Some(parent) = full.parent()
            && !parent.as_os_str().is_empty()
        {
            std::fs::create_dir_all(parent)
                .with_context(|| format!("failed to create parent directory for {path}"))?;
        }
        replace_file(&full, path, content.as_bytes())?;
        Ok(Some(format!("Wrote {path}.")))
    }
}

impl Tools for NativeTools {
    fn definitions(&self) -> Vec<Definition> {
        NativeOperation::ALL
            .into_iter()
            .map(NativeOperation::definition)
            .collect()
    }

    fn run(&self, call: Call) -> Pending<'_, Outcome> {
        let ctx = ToolContext {
            scope: crate::contracts::ToolScope::OutsideCodeMode,
            call_id: call.id.clone(),
            generation: 0,
            cancel: crate::contracts::CancelToken::new(),
            parent: None,
            report: None,
        };
        self.run_ctx(call, ctx)
    }

    fn run_ctx(&self, call: Call, ctx: ToolContext) -> Pending<'_, Outcome> {
        let tools = NativeTools {
            root: self.root.clone(),
            images: self.images.clone(),
            files: Arc::clone(&self.files),
        };
        Box::pin(async move {
            if ctx.cancel.is_cancelled() {
                return NativeTools::cancelled(&call.id);
            }
            let operation = NativeOperation::parse(&call.name);
            if operation == Some(NativeOperation::Shell) {
                // Attribute streamed chunks to this call at dispatch
                // time: the per-call sink captures the call's
                // id/name/parent, so reports stay correctly labelled
                // even when dispatches overlap or this future is
                // dropped (no shared "current call" state).
                let sink: Option<StreamSink> = ctx.report.clone().map(|report| {
                    let id = ctx.call_id.clone();
                    let name = call.name.clone();
                    let parent = ctx.parent.clone();
                    Arc::new(move |chunk: String| {
                        report(CallReport::Provisional {
                            id: id.clone(),
                            name: name.clone(),
                            parent: parent.clone(),
                            preview: chunk,
                        });
                    }) as StreamSink
                });
                return super::shell::run(&tools.root, &call, &ctx.cancel, sink).await;
            }
            let id = call.id.clone();
            let cancel = ctx.cancel.clone();
            let task = tokio::task::spawn_blocking(move || {
                tools.dispatch(&call, operation, &cancel, |_| {})
            });
            match task.await {
                Ok(mut outcome) => {
                    if ctx.scope.inside_code_mode() && !outcome.images.is_empty() {
                        // A script's result is text.
                        outcome.images.clear();
                        outcome
                            .content
                            .push_str(". A script cannot see it: call read directly");
                    }
                    outcome
                }
                Err(err) => failed(&id, format!("tool task failed: {err}")),
            }
        })
    }
}

fn read_schema() -> Value {
    json!({
        "type": "object",
        "properties": {
            "path": {
                "type": "string",
                "description": "Path to read: a text file, or a PNG, JPEG, GIF or WebP image. Relative paths resolve from the workspace root; absolute paths are used as given."
            }
        },
        "required": ["path"],
        "additionalProperties": false
    })
}

fn edit_schema() -> Value {
    json!({
        "type": "object",
        "properties": {
            "path": {
                "type": "string",
                "description": "Path to edit. Relative paths resolve from the workspace root; absolute paths are used as given."
            },
            "old": {
                "type": "string",
                "description": "Exact text to replace; it must match once."
            },
            "new": {
                "type": "string",
                "description": "Replacement text."
            }
        },
        "required": ["path", "old", "new"],
        "additionalProperties": false
    })
}

fn write_schema() -> Value {
    json!({
        "type": "object",
        "properties": {
            "path": {
                "type": "string",
                "description": "Path to write. Relative paths resolve from the workspace root; absolute paths are used as given."
            },
            "content": {
                "type": "string",
                "description": "Full contents to write, creating or overwriting the file."
            }
        },
        "required": ["path", "content"],
        "additionalProperties": false
    })
}

pub(crate) fn validate_args(schema: &Value, raw: &str) -> anyhow::Result<Map<String, Value>> {
    let value: Value = serde_json::from_str(raw).context("invalid arguments")?;
    let Value::Object(object) = value else {
        anyhow::bail!("invalid arguments: expected an object");
    };
    if let Some(required) = schema.get("required").and_then(Value::as_array) {
        for name in required {
            let name = name.as_str().unwrap_or_default();
            if !object.contains_key(name) {
                anyhow::bail!("invalid arguments: missing `{name}`");
            }
        }
    }
    let properties = schema.get("properties").and_then(Value::as_object);
    let allow_additional = schema
        .get("additionalProperties")
        .and_then(Value::as_bool)
        .unwrap_or(true);
    for (name, value) in &object {
        if let Some(property) = properties.and_then(|properties| properties.get(name)) {
            if property.get("type").and_then(Value::as_str) == Some("string") && !value.is_string()
            {
                anyhow::bail!("invalid arguments: `{name}` must be a string");
            }
            if property.get("type").and_then(Value::as_str) == Some("integer") {
                let minimum = property
                    .get("minimum")
                    .and_then(Value::as_i64)
                    .unwrap_or(i64::MIN);
                // Whole numbers across the whole i64 and u64 range; a float such as 30.0 is refused.
                let whole = value
                    .as_i64()
                    .map(i128::from)
                    .or_else(|| value.as_u64().map(i128::from));
                if !whole.is_some_and(|number| number >= i128::from(minimum)) {
                    anyhow::bail!(
                        "invalid arguments: `{name}` must be a whole number of at least {minimum}"
                    );
                }
            }
        } else if !allow_additional {
            anyhow::bail!("invalid arguments: unexpected `{name}`");
        }
    }
    Ok(object)
}

pub(crate) fn string_arg<'a>(args: &'a Map<String, Value>, name: &str) -> anyhow::Result<&'a str> {
    args.get(name)
        .and_then(Value::as_str)
        .with_context(|| format!("invalid arguments: `{name}` must be a string"))
}

fn locate(haystack: &[u8], needle: &[u8]) -> (Option<usize>, bool) {
    if needle.is_empty() {
        return (None, false);
    }
    let Some(first) = haystack
        .windows(needle.len())
        .position(|window| window == needle)
    else {
        return (None, false);
    };
    let ambiguous = haystack[first + 1..]
        .windows(needle.len())
        .any(|window| window == needle);
    (Some(first), ambiguous)
}

fn failed(id: &str, content: String) -> Outcome {
    Outcome {
        children: Vec::new(),
        images: Vec::new(),
        id: id.to_string(),
        status: Status::Failed,
        content,
    }
}

/// Largest file that read and edit load whole.
const MAX_FILE_BYTES: u64 = 10 * 1024 * 1024;

/// Reads a regular file whole, refusing anything else and any file over
/// [`MAX_FILE_BYTES`]. At most one byte past the limit is read, so a file
/// that grows, or reports a size of zero, cannot load more.
fn read_whole(full: &Path, path: &str) -> anyhow::Result<Vec<u8>> {
    refuse_special_path(full, path)?;
    let file = open_nonblocking(OpenOptions::new().read(true), full)
        .with_context(|| format!("failed to read {path}"))?;
    check_regular(&file, path)?;
    let size = file
        .metadata()
        .with_context(|| format!("failed to read {path}"))?
        .len();
    if size > MAX_FILE_BYTES {
        return Err(too_large(path, Some(size)));
    }
    read_capped(file, path)
}

/// `path`, or the one file beside where it would be whose name differs only
/// in the kind of space or apostrophe. macOS names a screenshot with a narrow
/// no-break space before AM or PM, and models write a plain one.
fn existing_spelling(path: PathBuf) -> PathBuf {
    let plain = |name: &str| -> String {
        name.chars()
            .map(|c| match c {
                '\u{2019}' => '\'',
                c if c.is_whitespace() => ' ',
                c => c,
            })
            .collect()
    };
    let (Some(name), Some(parent)) = (
        path.file_name().and_then(|name| name.to_str()),
        path.parent(),
    ) else {
        return path;
    };
    let wanted = plain(name);
    if !wanted.contains([' ', '\'']) || std::fs::symlink_metadata(&path).is_ok() {
        return path;
    }
    let mut matches = std::fs::read_dir(parent)
        .into_iter()
        .flatten()
        .flatten()
        .filter(|entry| {
            entry
                .file_name()
                .to_str()
                .is_some_and(|name| plain(name) == wanted)
        });
    match (matches.next(), matches.next()) {
        (Some(only), None) => only.path(),
        _ => path,
    }
}

/// Reads at most one byte past [`MAX_FILE_BYTES`] from `source`.
fn read_capped(source: impl Read, path: &str) -> anyhow::Result<Vec<u8>> {
    let mut bytes = Vec::new();
    source
        .take(MAX_FILE_BYTES + 1)
        .read_to_end(&mut bytes)
        .with_context(|| format!("failed to read {path}"))?;
    if bytes.len() as u64 > MAX_FILE_BYTES {
        return Err(too_large(path, None));
    }
    Ok(bytes)
}

fn too_large(path: &str, size: Option<u64>) -> anyhow::Error {
    let size = size.map_or_else(
        || "over 10 MiB".to_string(),
        |bytes| format!("{bytes} bytes"),
    );
    anyhow::anyhow!(
        "{path} is {size}, above the 10 MiB limit for read and edit. Read part of it with the shell instead, for example `sed -n '1,200p' {path}` or `head -c 1048576 {path}`."
    )
}

/// Refuses a non-regular path before opening it, so a socket or device is
/// named rather than failing with an OS error.
fn refuse_special_path(full: &Path, path: &str) -> anyhow::Result<()> {
    match std::fs::metadata(full) {
        Ok(meta) if !meta.is_file() => Err(not_regular(path, meta.file_type())),
        _ => Ok(()),
    }
}

/// Checks the opened file itself, since the path may have been swapped
/// after the earlier check.
fn check_regular(file: &File, path: &str) -> anyhow::Result<()> {
    let file_type = file
        .metadata()
        .with_context(|| format!("failed to read {path}"))?
        .file_type();
    if file_type.is_file() {
        Ok(())
    } else {
        Err(not_regular(path, file_type))
    }
}

fn not_regular(path: &str, file_type: FileType) -> anyhow::Error {
    let kind = if file_type.is_dir() {
        "a directory"
    } else {
        special_kind(file_type)
    };
    anyhow::anyhow!(
        "{path} is not a regular file ({kind}); only regular files can be read or written"
    )
}

#[cfg(unix)]
fn special_kind(file_type: FileType) -> &'static str {
    use std::os::unix::fs::FileTypeExt;
    if file_type.is_fifo() {
        "a named pipe"
    } else if file_type.is_socket() {
        "a socket"
    } else if file_type.is_char_device() || file_type.is_block_device() {
        "a device"
    } else {
        "a special file"
    }
}

#[cfg(not(unix))]
fn special_kind(_file_type: FileType) -> &'static str {
    "a special file"
}

/// Opens without waiting for a peer: a FIFO opened without `O_NONBLOCK`
/// blocks until another process opens the other end.
fn open_nonblocking(options: &mut OpenOptions, full: &Path) -> std::io::Result<File> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(libc::O_NONBLOCK);
    }
    options.open(full)
}

/// Replaces a file's contents without ever leaving it cut off.
///
/// The bytes go to a temporary file beside the target, which is flushed
/// and then renamed over it, so a failed write leaves the old file. A
/// symlink is followed first: the link stays and its target is replaced.
/// The mode is kept. Where a rename would lose something or cannot be
/// done, the file is written in place instead: a read-only file (a rename
/// would bypass its mode), several hard links, a file owned by another
/// user or group, and a directory that will not take a new file. Any
/// other kind of file is refused.
fn replace_file(full: &Path, path: &str, bytes: &[u8]) -> anyhow::Result<()> {
    let real = match std::fs::canonicalize(full) {
        Ok(real) => real,
        // A dangling symlink: create its target, as a plain write does.
        Err(_) if std::fs::symlink_metadata(full).is_ok() => {
            return std::fs::write(full, bytes).with_context(|| format!("failed to write {path}"));
        }
        // A new file is created where it will live.
        Err(_) => full.to_path_buf(),
    };
    let meta = match std::fs::metadata(&real) {
        Ok(meta) => meta,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
            return replace_by_rename(&real, bytes, None)
                .with_context(|| format!("failed to write {path}"));
        }
        Err(err) => anyhow::bail!("failed to write {path}: {err}"),
    };
    if !meta.is_file() {
        return Err(not_regular(path, meta.file_type()));
    }
    if must_write_in_place(&meta) {
        return write_in_place(&real, path, bytes);
    }
    match replace_by_rename(&real, bytes, Some(&meta)) {
        Ok(()) => Ok(()),
        // The directory will not take a new file; the file itself may
        // still be writable.
        Err(ReplaceError::NoTempFile(_) | ReplaceError::Unsuitable) => {
            write_in_place(&real, path, bytes)
        }
        Err(ReplaceError::Failed(err)) => Err(anyhow::anyhow!("failed to write {path}: {err}")),
    }
}

#[derive(Debug, thiserror::Error)]
enum ReplaceError {
    /// No temporary file could be created beside the target.
    #[error(transparent)]
    NoTempFile(std::io::Error),
    /// The temporary file would take a different owner or group from the
    /// target (a new file takes its directory's group), so renaming it over
    /// the target would change the target's ownership.
    #[error("the temporary file would change the file's owner or group")]
    Unsuitable,
    /// The temporary file could not be written, flushed or renamed.
    #[error(transparent)]
    Failed(std::io::Error),
}

fn replace_by_rename(
    real: &Path,
    bytes: &[u8],
    existing: Option<&Metadata>,
) -> Result<(), ReplaceError> {
    let dir = real
        .parent()
        .filter(|dir| !dir.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    let (temp_path, mut temp) = create_temp(dir).map_err(ReplaceError::NoTempFile)?;
    let mut guard = TempFile(Some(temp_path.clone()));
    if let Some(meta) = existing {
        // Checked on the file itself: a new file's group comes from its
        // directory, which the process's own groups do not predict.
        if !same_owner_and_group(&temp, meta).map_err(ReplaceError::Failed)? {
            return Err(ReplaceError::Unsuitable);
        }
    }
    let written = (|| -> std::io::Result<()> {
        temp.write_all(bytes)?;
        if let Some(meta) = existing {
            copy_mode(&temp, meta)?;
        }
        temp.sync_all()
    })();
    written.map_err(ReplaceError::Failed)?;
    drop(temp);
    std::fs::rename(&temp_path, real).map_err(ReplaceError::Failed)?;
    // Renamed into place: the name no longer exists to remove.
    guard.0 = None;
    Ok(())
}

/// Removes a temporary file when it is dropped, unless it was renamed.
struct TempFile(Option<PathBuf>);

impl Drop for TempFile {
    fn drop(&mut self) {
        if let Some(path) = self.0.take() {
            let _ = std::fs::remove_file(path);
        }
    }
}

/// Creates a new hidden temporary file in `dir`, with a name unique to
/// this process and write. It leaves out the target's name, so a target
/// whose name is near the length limit can still be written.
fn create_temp(dir: &Path) -> std::io::Result<(PathBuf, File)> {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let mut last = None;
    for _ in 0..100 {
        let candidate = dir.join(format!(
            ".mote-tmp-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        match OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&candidate)
        {
            Ok(file) => return Ok((candidate, file)),
            Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => last = Some(err),
            Err(err) => return Err(err),
        }
    }
    Err(last.unwrap_or_else(|| std::io::Error::other("no free temporary file name")))
}

#[cfg(unix)]
fn copy_mode(file: &File, meta: &Metadata) -> std::io::Result<()> {
    use std::os::unix::fs::{MetadataExt, PermissionsExt};
    file.set_permissions(std::fs::Permissions::from_mode(meta.mode() & 0o7777))
}

#[cfg(not(unix))]
fn copy_mode(file: &File, meta: &Metadata) -> std::io::Result<()> {
    file.set_permissions(meta.permissions())
}

/// Whether a rename would lose something the target has: a read-only
/// mode or other names for the same inode. Owner and group are checked on
/// the temporary file (see `same_owner_and_group`).
#[cfg(unix)]
fn must_write_in_place(meta: &Metadata) -> bool {
    use std::os::unix::fs::MetadataExt;
    meta.permissions().readonly() || meta.nlink() > 1
}

/// Whether `temp` has the same owner and group as `target`.
#[cfg(unix)]
fn same_owner_and_group(temp: &File, target: &Metadata) -> std::io::Result<bool> {
    use std::os::unix::fs::MetadataExt;
    let temp = temp.metadata()?;
    Ok(temp.uid() == target.uid() && temp.gid() == target.gid())
}

#[cfg(not(unix))]
fn same_owner_and_group(_temp: &File, _target: &Metadata) -> std::io::Result<bool> {
    Ok(true)
}

#[cfg(not(unix))]
fn must_write_in_place(meta: &Metadata) -> bool {
    meta.permissions().readonly()
}

/// Writes an existing file in place. The original bytes are read first
/// and written back if the new bytes fail to land.
fn write_in_place(real: &Path, path: &str, bytes: &[u8]) -> anyhow::Result<()> {
    let fail =
        |err: std::io::Error| anyhow::Error::new(err).context(format!("failed to write {path}"));
    let mut file =
        open_nonblocking(OpenOptions::new().read(true).write(true), real).map_err(fail)?;
    check_regular(&file, path)?;
    let mut original = Vec::new();
    file.read_to_end(&mut original).map_err(fail)?;
    let Err(err) = store(&mut file, bytes) else {
        return Ok(());
    };
    match store(&mut file, &original) {
        Ok(()) => Err(fail(err)),
        Err(restore) => Err(anyhow::anyhow!(
            "{:#}; the original could not be restored: {restore}",
            fail(err)
        )),
    }
}

/// Replaces the whole contents of an open file and flushes them.
fn store(file: &mut File, bytes: &[u8]) -> std::io::Result<()> {
    file.rewind()?;
    file.set_len(0)?;
    file.write_all(bytes)?;
    file.sync_all()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{Duration, Instant};
    use tempfile::tempdir;

    fn call(id: &str, name: &str, args: &Value) -> Call {
        Call {
            id: id.to_string(),
            name: name.to_string(),
            args: args.to_string(),
        }
    }
    #[tokio::test]
    async fn write_creates_and_overwrites_files() {
        let dir = tempdir().unwrap();
        let tools = NativeTools::new(dir.path().to_path_buf());

        let created = tools
            .run(call(
                "w1",
                "write",
                &json!({"path": "notes/new.txt", "content": "first\n"}),
            ))
            .await;
        assert_eq!(
            created,
            Outcome {
                children: Vec::new(),
                images: Vec::new(),
                id: "w1".to_string(),
                status: Status::Succeeded,
                content: "Wrote notes/new.txt.".to_string(),
            }
        );
        assert_eq!(
            std::fs::read_to_string(dir.path().join("notes/new.txt")).unwrap(),
            "first\n"
        );

        let overwritten = tools
            .run(call(
                "w2",
                "write",
                &json!({"path": "notes/new.txt", "content": ""}),
            ))
            .await;
        assert_eq!(overwritten.status, Status::Succeeded);
        assert_eq!(
            std::fs::read(dir.path().join("notes/new.txt")).unwrap(),
            b""
        );
    }

    #[tokio::test]
    async fn invalid_write_arguments_fail_without_writing() {
        let dir = tempdir().unwrap();
        let tools = NativeTools::new(dir.path().to_path_buf());
        for case in [
            call("missing-content", "write", &json!({"path": "x.txt"})),
            call(
                "non-string-content",
                "write",
                &json!({"path": "x.txt", "content": 7}),
            ),
            call(
                "extra-field",
                "write",
                &json!({"path": "x.txt", "content": "y", "extra": true}),
            ),
            call("empty-path", "write", &json!({"path": "", "content": "y"})),
        ] {
            let outcome = tools.run(case).await;
            assert_eq!(outcome.status, Status::Failed, "{}", outcome.content);
        }
        assert!(!dir.path().join("x.txt").exists());
    }

    #[tokio::test]
    async fn cancelled_context_runs_no_tool() {
        let dir = tempdir().unwrap();
        std::fs::write(dir.path().join("README.md"), "alpha\n").unwrap();
        let tools = NativeTools::new(dir.path().to_path_buf());
        let cancel = crate::contracts::CancelToken::new();
        cancel.cancel();
        let ctx = |id: &str| ToolContext {
            scope: crate::contracts::ToolScope::OutsideCodeMode,
            call_id: id.to_string(),
            generation: 0,
            cancel: cancel.clone(),
            parent: None,
            report: None,
        };
        for (id, name, args) in [
            (
                "w1",
                "write",
                json!({"path": "README.md", "content": "changed"}),
            ),
            (
                "e1",
                "edit",
                json!({"path": "README.md", "old": "alpha", "new": "omega"}),
            ),
            ("s1", "shell", json!({"command": "touch ran.txt"})),
        ] {
            let outcome = tools.run_ctx(call(id, name, &args), ctx(id)).await;
            assert_eq!(outcome.status, Status::Cancelled, "{name}");
        }
        assert!(!dir.path().join("ran.txt").exists());
        assert_eq!(
            std::fs::read_to_string(dir.path().join("README.md")).unwrap(),
            "alpha\n"
        );
    }

    #[tokio::test]
    async fn read_returns_exact_contents_including_newline() {
        let dir = tempdir().unwrap();
        std::fs::write(dir.path().join("README.md"), "I recieve updates.\n").unwrap();
        let tools = NativeTools::new(dir.path().to_path_buf());

        let outcome = tools
            .run(call("r1", "read", &json!({"path": "README.md"})))
            .await;
        assert_eq!(
            outcome,
            Outcome {
                children: Vec::new(),
                images: Vec::new(),
                id: "r1".to_string(),
                status: Status::Succeeded,
                content: "I recieve updates.\n".to_string(),
            }
        );
    }

    #[tokio::test]
    async fn edit_replaces_single_exact_match_and_reports_path() {
        let dir = tempdir().unwrap();
        std::fs::write(dir.path().join("README.md"), "I recieve updates.\n").unwrap();
        let tools = NativeTools::new(dir.path().to_path_buf());

        let outcome = tools
            .run(call(
                "e1",
                "edit",
                &json!({"path": "README.md", "old": "recieve", "new": "receive"}),
            ))
            .await;
        assert_eq!(
            outcome,
            Outcome {
                children: Vec::new(),
                images: Vec::new(),
                id: "e1".to_string(),
                status: Status::Succeeded,
                content: "Replaced 1 occurrence in README.md.".to_string(),
            }
        );
        assert_eq!(
            std::fs::read(dir.path().join("README.md")).unwrap(),
            b"I receive updates.\n"
        );
    }

    #[tokio::test]
    async fn invalid_arguments_fail_without_writing() {
        let dir = tempdir().unwrap();
        let original = b"I recieve updates.\n";
        std::fs::write(dir.path().join("README.md"), original).unwrap();
        let tools = NativeTools::new(dir.path().to_path_buf());

        let cases = vec![
            Call {
                id: "bad-json".to_string(),
                name: "read".to_string(),
                args: "{".to_string(),
            },
            Call {
                id: "not-object".to_string(),
                name: "read".to_string(),
                args: "[]".to_string(),
            },
            call("missing-path", "read", &json!({})),
            call("non-string-path", "read", &json!({"path": 7})),
            call(
                "extra-field",
                "read",
                &json!({"path": "README.md", "extra": true}),
            ),
            call(
                "missing-old",
                "edit",
                &json!({"path": "README.md", "new": "receive"}),
            ),
            call(
                "missing-new",
                "edit",
                &json!({"path": "README.md", "old": "recieve"}),
            ),
            call(
                "non-string-old",
                "edit",
                &json!({"path": "README.md", "old": 1, "new": "receive"}),
            ),
            call(
                "empty-old",
                "edit",
                &json!({"path": "README.md", "old": "", "new": "receive"}),
            ),
            call("empty-path", "read", &json!({"path": ""})),
        ];
        for case in cases {
            let id = case.id.clone();
            let outcome = tools.run(case).await;
            assert_eq!(outcome.id, id);
            assert_eq!(
                outcome.status,
                Status::Failed,
                "expected failure for {id}: {}",
                outcome.content
            );
        }
        assert_eq!(
            std::fs::read(dir.path().join("README.md")).unwrap(),
            original
        );
    }

    #[tokio::test]
    async fn edits_without_one_exact_match_fail_and_write_nothing() {
        let dir = tempdir().unwrap();
        let tools = NativeTools::new(dir.path().to_path_buf());
        for (name, original, old, reason) in [
            ("absent", "I recieve updates.\n", "receive", "missing match"),
            ("twice", "recieve recieve\n", "recieve", "ambiguous match"),
            ("overlapping", "aaa\n", "aa", "ambiguous match"),
            // Line endings and composed characters are compared as bytes.
            ("lf-for-crlf", "one\r\ntwo\r\n", "one\ntwo", "missing match"),
            ("decomposed", "caf\u{e9}\n", "cafe\u{301}", "missing match"),
        ] {
            let path = dir.path().join(name);
            std::fs::write(&path, original).unwrap();
            let outcome = tools
                .run(call(
                    name,
                    "edit",
                    &json!({"path": name, "old": old, "new": "changed"}),
                ))
                .await;
            assert_eq!(outcome.status, Status::Failed, "{name}");
            assert!(
                outcome.content.contains(reason),
                "{name}: {}",
                outcome.content
            );
            assert_eq!(std::fs::read_to_string(&path).unwrap(), original, "{name}");
        }
    }

    #[tokio::test]
    async fn edit_leaves_every_other_byte_unchanged() {
        let dir = tempdir().unwrap();
        let tools = NativeTools::new(dir.path().to_path_buf());
        for (name, original, old, new, expected) in [
            (
                "crlf",
                &b"one\r\ntwo\r\nthree"[..],
                "two",
                "2",
                &b"one\r\n2\r\nthree"[..],
            ),
            (
                "unicode",
                "na\u{ef}ve \u{1f600} \u{65e5}\u{672c}\n".as_bytes(),
                "\u{1f600}",
                "\u{1f680}\u{1f680}",
                "na\u{ef}ve \u{1f680}\u{1f680} \u{65e5}\u{672c}\n".as_bytes(),
            ),
            (
                "not-utf8",
                &b"\xff\xfe keep old \x80"[..],
                "old",
                "new",
                &b"\xff\xfe keep new \x80"[..],
            ),
        ] {
            let path = dir.path().join(name);
            std::fs::write(&path, original).unwrap();
            let outcome = tools
                .run(call(
                    name,
                    "edit",
                    &json!({"path": name, "old": old, "new": new}),
                ))
                .await;
            assert_eq!(
                outcome.status,
                Status::Succeeded,
                "{name}: {}",
                outcome.content
            );
            assert_eq!(std::fs::read(&path).unwrap(), expected, "{name}");
        }
    }

    #[tokio::test]
    async fn unreadable_targets_fail_with_the_path() {
        let dir = tempdir().unwrap();
        std::fs::write(dir.path().join("image.png"), b"\x89PNG\xff").unwrap();
        std::fs::create_dir(dir.path().join("folder")).unwrap();
        let tools = NativeTools::new(dir.path().to_path_buf());
        for (path, reason) in [
            ("image.png", "not valid UTF-8"),
            ("folder", "not a regular file"),
        ] {
            let outcome = tools.run(call(path, "read", &json!({"path": path}))).await;
            assert_eq!(outcome.status, Status::Failed, "{path}");
            assert!(
                outcome.content.contains(reason) && outcome.content.contains(path),
                "{}",
                outcome.content
            );
        }
    }

    /// Native file tools are not confined to the session directory
    /// (ADR 0063): absolute and parent paths reach the real target.
    #[tokio::test]
    async fn absolute_and_parent_paths_reach_outside_the_session_directory() {
        let dir = tempdir().unwrap();
        let session = dir.path().join("session");
        std::fs::create_dir(&session).unwrap();
        let outside = dir.path().join("outside.txt");
        std::fs::write(&outside, "recieve\n").unwrap();
        let tools = NativeTools::new(session.clone());

        let read = tools
            .run(call("r", "read", &json!({"path": "../outside.txt"})))
            .await;
        assert_eq!(read.status, Status::Succeeded);
        assert_eq!(read.content, "recieve\n");

        let edit = tools
            .run(call(
                "e",
                "edit",
                &json!({"path": outside.to_str().unwrap(), "old": "recieve", "new": "receive"}),
            ))
            .await;
        assert_eq!(edit.status, Status::Succeeded, "{}", edit.content);
        assert_eq!(std::fs::read_to_string(&outside).unwrap(), "receive\n");
        assert!(std::fs::read_dir(&session).unwrap().next().is_none());
    }

    #[test]
    fn competing_write_between_snapshot_and_commit_is_a_conflict() {
        let dir = tempdir().unwrap();
        std::fs::write(dir.path().join("README.md"), "I recieve updates.\n").unwrap();
        let tools = NativeTools::new(dir.path().to_path_buf());
        let edit = call(
            "e1",
            "edit",
            &json!({"path": "README.md", "old": "recieve", "new": "receive"}),
        );
        let other = b"Another writer changed this.\n".to_vec();
        let other_for_hook = other.clone();

        let outcome = tools.dispatch(
            &edit,
            NativeOperation::parse(&edit.name),
            &CancelToken::new(),
            move |path| {
                std::fs::write(path, &other_for_hook).unwrap();
            },
        );
        assert_eq!(outcome.id, "e1");
        assert_eq!(outcome.status, Status::Failed);
        assert!(
            outcome.content.contains("conflict"),
            "unexpected content: {}",
            outcome.content
        );
        assert_eq!(std::fs::read(dir.path().join("README.md")).unwrap(), other);
    }

    /// A receiver that hears each time a call finds the file lock taken.
    fn contention(tools: &NativeTools) -> tokio::sync::mpsc::UnboundedReceiver<()> {
        let (sender, receiver) = tokio::sync::mpsc::unbounded_channel();
        tools.files.contended.set(sender).unwrap();
        receiver
    }

    /// An edit is held before it commits while a second change to the same
    /// file starts. The second has to wait, so that neither is lost.
    #[tokio::test]
    async fn a_change_waits_for_an_edit_of_the_same_file_and_both_land() {
        let edit_beta = |path: &str| {
            let args = json!({"path": path, "old": "beta", "new": "BETA"});
            call("second", "edit", &args)
        };
        let write = call(
            "second",
            "write",
            &json!({"path": "file.txt", "content": "written\n"}),
        );
        let mut cases = vec![
            ("edit", edit_beta("file.txt"), "ALPHA BETA\n"),
            ("write", write, "written\n"),
        ];
        if cfg!(unix) {
            cases.push(("symlink", edit_beta("link.txt"), "ALPHA BETA\n"));
        }
        for (name, second, expected) in cases {
            let dir = tempdir().unwrap();
            let path = dir.path().join("file.txt");
            std::fs::write(&path, "alpha beta\n").unwrap();
            #[cfg(unix)]
            std::os::unix::fs::symlink("file.txt", dir.path().join("link.txt")).unwrap();
            let tools = Arc::new(NativeTools::new(dir.path().to_path_buf()));
            let mut contended = contention(&tools);
            let (reached, held) = tokio::sync::oneshot::channel();
            let (release, released) = std::sync::mpsc::channel();
            let first = tokio::task::spawn_blocking({
                let tools = Arc::clone(&tools);
                move || {
                    let args = json!({"path": "file.txt", "old": "alpha", "new": "ALPHA"});
                    tools.dispatch(
                        &call("first", "edit", &args),
                        Some(NativeOperation::Edit),
                        &CancelToken::new(),
                        |_| {
                            reached.send(()).unwrap();
                            released.recv_timeout(DEADLOCK).unwrap();
                        },
                    )
                }
            });
            held.await.unwrap();
            let mut second = tokio::spawn(async move { tools.run(second).await });
            // Either it waits for the lock, or it has got past the first edit.
            let early = tokio::time::timeout(DEADLOCK, async {
                tokio::select! {
                    _ = contended.recv() => None,
                    outcome = &mut second => Some(outcome.unwrap()),
                }
            })
            .await
            .expect("deadlock: the second change neither waited nor returned");
            release.send(()).unwrap();
            let second = match early {
                Some(outcome) => outcome,
                None => second.await.unwrap(),
            };
            let first = first.await.unwrap();

            assert_eq!(first.status, Status::Succeeded, "{name}: {}", first.content);
            assert_eq!(
                second.status,
                Status::Succeeded,
                "{name}: {}",
                second.content
            );
            assert_eq!(std::fs::read_to_string(&path).unwrap(), expected, "{name}");
        }
    }

    /// The path a model takes: a script's parallel calls, each through a
    /// clone of the tools, wait for the one lock. The test holds it until
    /// both do.
    #[tokio::test]
    async fn parallel_edits_from_a_script_share_one_lock() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("file.txt");
        std::fs::write(&path, "alpha beta\n").unwrap();
        let native = NativeTools::new(dir.path().to_path_buf());
        let mut contended = contention(&native);
        let files = Arc::clone(&native.files);
        let tools = crate::tools::CheckedTools::new(
            Arc::new(native) as Arc<dyn Tools>,
            None,
            vec![],
            vec![],
            vec![],
        );
        let code = "const done = await Promise.all([ \
            tools.edit({path: 'file.txt', old: 'alpha', new: 'ALPHA'}), \
            tools.edit({path: 'file.txt', old: 'beta', new: 'BETA'})]); \
            return done.map((one) => one.status).join(' ');";

        let (release, released) = std::sync::mpsc::channel::<()>();
        let (taken, holding) = tokio::sync::oneshot::channel();
        let holder = std::thread::spawn(move || {
            let _held = files.hold();
            taken.send(()).unwrap();
            let _ = released.recv_timeout(DEADLOCK);
        });
        holding.await.unwrap();
        let script = tools.run(call("c1", "codemode", &json!({"code": code})));
        tokio::pin!(script);
        let waited = tokio::time::timeout(DEADLOCK, async {
            for _ in 0..2 {
                tokio::select! {
                    _ = contended.recv() => {}
                    outcome = &mut script => panic!("an edit did not wait: {}", outcome.content),
                }
            }
        })
        .await;
        release.send(()).unwrap();
        holder.join().unwrap();
        waited.expect("deadlock: the edits did not reach the lock");
        let outcome = script.await;

        assert_eq!(outcome.content, "succeeded succeeded");
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "ALPHA BETA\n");
    }

    #[tokio::test]
    async fn a_change_cancelled_while_it_waits_for_the_lock_changes_nothing() {
        for (name, args) in [
            (
                "edit",
                json!({"path": "file.txt", "old": "alpha", "new": "omega"}),
            ),
            ("write", json!({"path": "file.txt", "content": "omega\n"})),
            (
                "write",
                json!({"path": "new/deep/file.txt", "content": "omega\n"}),
            ),
        ] {
            let dir = tempdir().unwrap();
            let path = dir.path().join("file.txt");
            std::fs::write(&path, "alpha\n").unwrap();
            let tools = NativeTools::new(dir.path().to_path_buf());
            let mut contended = contention(&tools);
            let files = Arc::clone(&tools.files);
            let (release, released) = std::sync::mpsc::channel::<()>();
            let (taken, holding) = tokio::sync::oneshot::channel();
            let holder = std::thread::spawn(move || {
                let _held = files.hold();
                taken.send(()).unwrap();
                let _ = released.recv_timeout(DEADLOCK);
            });
            holding.await.unwrap();

            let cancel = crate::contracts::CancelToken::new();
            let ctx = ToolContext {
                scope: crate::contracts::ToolScope::OutsideCodeMode,
                call_id: "c1".to_string(),
                generation: 0,
                cancel: cancel.clone(),
                parent: None,
                report: None,
            };
            let mut change = tools.run_ctx(call("c1", name, &args), ctx);
            tokio::time::timeout(DEADLOCK, async {
                tokio::select! {
                    _ = contended.recv() => {}
                    outcome = &mut change => panic!("did not wait: {}", outcome.content),
                }
            })
            .await
            .expect("deadlock: the change did not reach the lock");
            cancel.cancel();
            release.send(()).unwrap();
            let outcome = change.await;
            holder.join().unwrap();

            assert_eq!(outcome.status, Status::Cancelled, "{name} {args}");
            assert_eq!(std::fs::read_to_string(&path).unwrap(), "alpha\n", "{args}");
            assert_eq!(entry_names(dir.path()), ["file.txt"], "{args}");
        }
    }

    #[tokio::test]
    async fn a_panic_while_an_edit_holds_the_lock_does_not_block_later_ones() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("file.txt");
        std::fs::write(&path, "alpha\n").unwrap();
        let tools = NativeTools::new(dir.path().to_path_buf());
        let args = json!({"path": "file.txt", "old": "alpha", "new": "omega"});
        let panicked = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            tools.dispatch(
                &call("e1", "edit", &args),
                Some(NativeOperation::Edit),
                &CancelToken::new(),
                |_| panic!("broken edit"),
            )
        }));
        assert!(panicked.is_err());

        let outcome = run(&tools, "e2", "edit", args).await;
        assert_eq!(outcome.status, Status::Succeeded, "{}", outcome.content);
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "omega\n");
    }

    #[tokio::test]
    async fn missing_file_and_unknown_tool_fail_preserving_ids() {
        let dir = tempdir().unwrap();
        let tools = NativeTools::new(dir.path().to_path_buf());

        let read = tools
            .run(call("r1", "read", &json!({"path": "missing.txt"})))
            .await;
        assert_eq!(read.id, "r1");
        assert_eq!(read.status, Status::Failed);

        let edit = tools
            .run(call(
                "e1",
                "edit",
                &json!({"path": "missing.txt", "old": "a", "new": "b"}),
            ))
            .await;
        assert_eq!(edit.id, "e1");
        assert_eq!(edit.status, Status::Failed);

        let unknown = tools
            .run(call("u1", "bogus", &json!({"path": "missing.txt"})))
            .await;
        assert_eq!(unknown.id, "u1");
        assert_eq!(unknown.status, Status::Failed);
    }

    #[tokio::test]
    async fn native_operations_drive_definitions_and_unknown_edit_shaped_calls_do_not_write() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("README.md");
        std::fs::write(&path, "alpha beta\n").unwrap();
        let tools = NativeTools::new(dir.path().to_path_buf());

        let definitions = tools.definitions();
        assert_eq!(
            definitions
                .iter()
                .map(|definition| definition.name.as_str())
                .collect::<Vec<_>>(),
            ["read", "edit", "write", "shell"]
        );
        let expected_schemas = [read_schema(), edit_schema(), write_schema(), shell_schema()];
        for ((operation, definition), expected_schema) in NativeOperation::ALL
            .into_iter()
            .zip(&definitions)
            .zip(expected_schemas)
        {
            assert_eq!(NativeOperation::parse(&definition.name), Some(operation));
            assert_eq!(
                serde_json::from_str::<Value>(&definition.schema).unwrap(),
                expected_schema
            );
            assert!(!definition.description.is_empty());
        }

        let unknown = run(
            &tools,
            "u1",
            "edit_v2",
            json!({"path": "README.md", "old": "alpha", "new": "changed"}),
        )
        .await;
        assert_eq!(unknown.status, Status::Failed);
        assert!(unknown.content.contains("unknown tool `edit_v2`"));
        assert_eq!(std::fs::read_to_string(path).unwrap(), "alpha beta\n");
    }

    const DEADLOCK: Duration = Duration::from_secs(10);

    async fn run(tools: &NativeTools, id: &str, name: &str, args: Value) -> Outcome {
        let call = call(id, name, &args);
        drop(args);
        tokio::time::timeout(DEADLOCK, tools.run(call))
            .await
            .expect("deadlock: the tool did not return")
    }

    fn entry_names(dir: &Path) -> Vec<String> {
        let mut names: Vec<String> = std::fs::read_dir(dir)
            .unwrap()
            .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        names.sort();
        names
    }

    #[cfg(unix)]
    fn mode_of(path: &Path) -> u32 {
        use std::os::unix::fs::PermissionsExt;
        std::fs::metadata(path).unwrap().permissions().mode() & 0o7777
    }

    #[cfg(unix)]
    fn inode_of(path: &Path) -> u64 {
        use std::os::unix::fs::MetadataExt;
        std::fs::metadata(path).unwrap().ino()
    }

    #[cfg(unix)]
    fn set_mode(path: &Path, mode: u32) {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode)).unwrap();
    }

    /// Environment variable that marks a child test process started by
    /// `run_in_fsize_child`; it holds the directory the child works in.
    const CHILD_DIR_ENV: &str = "MOTE_FILES_TEST_CHILD_DIR";

    /// The child's working directory, or None when the test runs normally.
    fn child_dir() -> Option<PathBuf> {
        std::env::var_os(CHILD_DIR_ENV).map(PathBuf::from)
    }

    /// In a child process only: cap this process's file size at 4096 bytes
    /// and ignore SIGXFSZ, so a write past that point fails with EFBIG as
    /// it would on a full disk. Called after the test has set up its files.
    #[cfg(unix)]
    fn limit_child_file_size() {
        // SAFETY: changes only this child process's signal disposition and
        // file-size limit.
        unsafe {
            libc::signal(libc::SIGXFSZ, libc::SIG_IGN);
            let limit = libc::rlimit {
                rlim_cur: 4096,
                rlim_max: 4096,
            };
            libc::setrlimit(libc::RLIMIT_FSIZE, &limit);
        }
    }

    /// Runs `test` in a child test process inside `dir`, and waits for it
    /// with a deadline, killing it if it hangs. Keeps the file-size limit
    /// out of this test process. The child's output goes to pipes: a file
    /// such as the test log would be cut off by the child's limit too.
    #[cfg(unix)]
    fn run_in_fsize_child(test: &str, dir: &Path) {
        let mut child = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", test, "--nocapture", "--test-threads=1"])
            .env(CHILD_DIR_ENV, dir)
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped())
            .spawn()
            .unwrap();
        let deadline = Instant::now() + DEADLOCK;
        loop {
            if let Some(status) = child.try_wait().unwrap() {
                let mut output = String::new();
                if let Some(mut stdout) = child.stdout.take() {
                    let _ = stdout.read_to_string(&mut output);
                }
                if let Some(mut stderr) = child.stderr.take() {
                    let _ = stderr.read_to_string(&mut output);
                }
                assert!(
                    status.success(),
                    "{test} failed in its child process: {status}\n{output}"
                );
                return;
            }
            if Instant::now() >= deadline {
                let _ = child.kill();
                let _ = child.wait();
                panic!("{test} did not finish in its child process");
            }
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    #[cfg(unix)]
    #[test]
    fn failed_write_keeps_the_original_and_removes_its_temporary_file() {
        let dir = tempdir().unwrap();
        run_in_fsize_child("tools::files::tests::child_failed_rename_write", dir.path());
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn child_failed_rename_write() {
        let Some(dir) = child_dir() else { return };
        let original = "A".repeat(10_000);
        std::fs::write(dir.join("keep.txt"), &original).unwrap();
        limit_child_file_size();
        let tools = NativeTools::new(dir.clone());
        let outcome = run(
            &tools,
            "w1",
            "write",
            json!({"path": "keep.txt", "content": "B".repeat(100_000)}),
        )
        .await;
        assert_eq!(outcome.status, Status::Failed, "{}", outcome.content);
        assert_eq!(
            std::fs::read(dir.join("keep.txt")).unwrap(),
            original.as_bytes()
        );
        assert_eq!(entry_names(&dir), ["keep.txt"]);
    }

    #[cfg(unix)]
    #[test]
    fn failed_in_place_write_puts_the_original_bytes_back() {
        let dir = tempdir().unwrap();
        run_in_fsize_child(
            "tools::files::tests::child_failed_in_place_write",
            dir.path(),
        );
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn child_failed_in_place_write() {
        let Some(dir) = child_dir() else { return };
        std::fs::write(dir.join("linked.txt"), "small original\n").unwrap();
        std::fs::hard_link(dir.join("linked.txt"), dir.join("other.txt")).unwrap();
        limit_child_file_size();
        let tools = NativeTools::new(dir.clone());
        let outcome = run(
            &tools,
            "w2",
            "write",
            json!({"path": "linked.txt", "content": "B".repeat(10_000)}),
        )
        .await;
        assert_eq!(outcome.status, Status::Failed, "{}", outcome.content);
        assert!(
            !outcome.content.contains("could not be restored"),
            "{}",
            outcome.content
        );
        assert_eq!(
            std::fs::read_to_string(dir.join("linked.txt")).unwrap(),
            "small original\n"
        );
        assert_eq!(
            std::fs::read_to_string(dir.join("other.txt")).unwrap(),
            "small original\n"
        );
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn overwrite_through_a_symlink_keeps_the_link_and_updates_its_target() {
        let dir = tempdir().unwrap();
        let target = dir.path().join("real.sh");
        std::fs::write(&target, "old\n").unwrap();
        set_mode(&target, 0o750);
        std::os::unix::fs::symlink("real.sh", dir.path().join("link.sh")).unwrap();
        let tools = NativeTools::new(dir.path().to_path_buf());

        let written = run(
            &tools,
            "w",
            "write",
            json!({"path": "link.sh", "content": "new\n"}),
        )
        .await;
        assert_eq!(written.status, Status::Succeeded, "{}", written.content);
        let edited = run(
            &tools,
            "e",
            "edit",
            json!({"path": "link.sh", "old": "new", "new": "newer"}),
        )
        .await;
        assert_eq!(edited.status, Status::Succeeded, "{}", edited.content);

        assert!(
            std::fs::symlink_metadata(dir.path().join("link.sh"))
                .unwrap()
                .file_type()
                .is_symlink()
        );
        assert_eq!(std::fs::read_to_string(&target).unwrap(), "newer\n");
        assert_eq!(mode_of(&target), 0o750);
        assert_eq!(entry_names(dir.path()), ["link.sh", "real.sh"]);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn overwrite_keeps_the_mode_of_a_regular_file() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("script.sh");
        std::fs::write(&path, "old\n").unwrap();
        set_mode(&path, 0o640);
        let tools = NativeTools::new(dir.path().to_path_buf());
        let outcome = run(
            &tools,
            "w",
            "write",
            json!({"path": "script.sh", "content": "new\n"}),
        )
        .await;
        assert_eq!(outcome.status, Status::Succeeded, "{}", outcome.content);
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "new\n");
        assert_eq!(mode_of(&path), 0o640);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn new_file_gets_the_mode_a_plain_write_would_give_it() {
        let dir = tempdir().unwrap();
        std::fs::write(dir.path().join("plain.txt"), "plain\n").unwrap();
        let tools = NativeTools::new(dir.path().to_path_buf());
        let outcome = run(
            &tools,
            "w",
            "write",
            json!({"path": "new.txt", "content": "fresh\n"}),
        )
        .await;
        assert_eq!(outcome.status, Status::Succeeded, "{}", outcome.content);
        assert_eq!(
            mode_of(&dir.path().join("new.txt")),
            mode_of(&dir.path().join("plain.txt"))
        );
        assert_eq!(entry_names(dir.path()), ["new.txt", "plain.txt"]);
    }

    /// Read-only files are still refused. Root may write them (CI runs as
    /// root), so there is nothing to check for a user the mode does not stop.
    #[cfg(unix)]
    #[tokio::test]
    async fn read_only_file_is_not_replaced() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("locked.txt");
        std::fs::write(&path, "locked\n").unwrap();
        set_mode(&path, 0o444);
        if OpenOptions::new().write(true).open(&path).is_ok() {
            eprintln!("skipped: this user can write a read-only file");
            return;
        }
        let tools = NativeTools::new(dir.path().to_path_buf());
        let written = run(
            &tools,
            "w",
            "write",
            json!({"path": "locked.txt", "content": "changed\n"}),
        )
        .await;
        assert_eq!(written.status, Status::Failed, "{}", written.content);
        let edited = run(
            &tools,
            "e",
            "edit",
            json!({"path": "locked.txt", "old": "locked", "new": "changed"}),
        )
        .await;
        assert_eq!(edited.status, Status::Failed, "{}", edited.content);
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "locked\n");
        assert_eq!(entry_names(dir.path()), ["locked.txt"]);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn hard_linked_file_is_written_in_place_so_every_name_sees_the_change() {
        let dir = tempdir().unwrap();
        let first = dir.path().join("a.txt");
        let second = dir.path().join("b.txt");
        std::fs::write(&first, "old\n").unwrap();
        std::fs::hard_link(&first, &second).unwrap();
        let before = inode_of(&first);
        let tools = NativeTools::new(dir.path().to_path_buf());
        let outcome = run(
            &tools,
            "w",
            "write",
            json!({"path": "a.txt", "content": "new\n"}),
        )
        .await;
        assert_eq!(outcome.status, Status::Succeeded, "{}", outcome.content);
        assert_eq!(std::fs::read_to_string(&second).unwrap(), "new\n");
        assert_eq!(inode_of(&first), before);
        assert_eq!(entry_names(dir.path()), ["a.txt", "b.txt"]);
    }

    /// A file owned by another group is written in place, so its group is
    /// kept. Needs a second group this user belongs to; skipped otherwise.
    #[cfg(unix)]
    /// A new file takes its directory's group, so renaming one over a file
    /// in a setgid directory of another group would change the file's
    /// group. The file must keep its group.
    #[tokio::test]
    async fn file_keeps_its_group_when_the_directory_gives_new_files_another() {
        use std::os::unix::fs::{MetadataExt, PermissionsExt};
        let dir = tempdir().unwrap();
        let path = dir.path().join("kept.txt");
        std::fs::write(&path, "old\n").unwrap();
        // SAFETY: plain reads of this process's group list.
        let (egid, groups) = unsafe {
            let mut groups = vec![0 as libc::gid_t; 256];
            let count = libc::getgroups(256, groups.as_mut_ptr());
            groups.truncate(count.max(0) as usize);
            (libc::getegid(), groups)
        };
        let Some(other) = groups.into_iter().find(|group| *group != egid) else {
            eprintln!("skipped: this user belongs to no second group");
            return;
        };
        if std::os::unix::fs::chown(dir.path(), None, Some(other)).is_err() {
            eprintln!("skipped: could not give the directory group {other}");
            return;
        }
        std::fs::set_permissions(dir.path(), std::fs::Permissions::from_mode(0o2775)).unwrap();
        assert_eq!(std::fs::metadata(&path).unwrap().gid(), egid);
        let before = inode_of(&path);
        let tools = NativeTools::new(dir.path().to_path_buf());
        let outcome = run(
            &tools,
            "w",
            "write",
            json!({"path": "kept.txt", "content": "new\n"}),
        )
        .await;
        assert_eq!(outcome.status, Status::Succeeded, "{}", outcome.content);
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "new\n");
        assert_eq!(std::fs::metadata(&path).unwrap().gid(), egid);
        assert_eq!(inode_of(&path), before);
        assert_eq!(entry_names(dir.path()), vec!["kept.txt".to_string()]);
    }

    /// A name near the 255-byte limit leaves no room for a temporary name
    /// that repeats it, so the temporary name must not contain it.
    #[tokio::test]
    async fn new_file_with_a_name_near_the_length_limit_is_created() {
        let dir = tempdir().unwrap();
        let name = format!("{}.txt", "n".repeat(250));
        let tools = NativeTools::new(dir.path().to_path_buf());
        let outcome = run(
            &tools,
            "w",
            "write",
            json!({"path": name, "content": "fresh\n"}),
        )
        .await;
        assert_eq!(outcome.status, Status::Succeeded, "{}", outcome.content);
        assert_eq!(
            std::fs::read_to_string(dir.path().join(&name)).unwrap(),
            "fresh\n"
        );
        assert_eq!(entry_names(dir.path()), vec![name]);
    }

    #[tokio::test]
    async fn file_in_another_group_is_written_in_place() {
        use std::os::unix::fs::MetadataExt;
        let dir = tempdir().unwrap();
        let path = dir.path().join("shared.txt");
        std::fs::write(&path, "old\n").unwrap();
        // SAFETY: plain reads of this process's group list.
        let (egid, groups) = unsafe {
            let mut groups = vec![0 as libc::gid_t; 256];
            let count = libc::getgroups(256, groups.as_mut_ptr());
            groups.truncate(count.max(0) as usize);
            (libc::getegid(), groups)
        };
        let Some(other) = groups.into_iter().find(|group| *group != egid) else {
            eprintln!("skipped: this user belongs to no second group");
            return;
        };
        if std::os::unix::fs::chown(&path, None, Some(other)).is_err() {
            eprintln!("skipped: could not give the file group {other}");
            return;
        }
        let before = inode_of(&path);
        let tools = NativeTools::new(dir.path().to_path_buf());
        let outcome = run(
            &tools,
            "w",
            "write",
            json!({"path": "shared.txt", "content": "new\n"}),
        )
        .await;
        assert_eq!(outcome.status, Status::Succeeded, "{}", outcome.content);
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "new\n");
        assert_eq!(inode_of(&path), before);
        assert_eq!(std::fs::metadata(&path).unwrap().gid(), other);
    }

    /// A directory that takes no new files still allows the write: the
    /// file is written in place.
    #[cfg(unix)]
    #[tokio::test]
    async fn file_in_a_directory_that_takes_no_new_files_is_written_in_place() {
        let dir = tempdir().unwrap();
        let sub = dir.path().join("sealed");
        std::fs::create_dir(&sub).unwrap();
        std::fs::write(sub.join("f.txt"), "old\n").unwrap();
        set_mode(&sub, 0o555);
        let tools = NativeTools::new(dir.path().to_path_buf());
        let outcome = run(
            &tools,
            "w",
            "write",
            json!({"path": "sealed/f.txt", "content": "new\n"}),
        )
        .await;
        set_mode(&sub, 0o755);
        assert_eq!(outcome.status, Status::Succeeded, "{}", outcome.content);
        assert_eq!(std::fs::read_to_string(sub.join("f.txt")).unwrap(), "new\n");
        assert_eq!(entry_names(&sub), ["f.txt"]);
    }

    /// Reads, edits and writes refuse a named pipe by name, without blocking
    /// on it.
    #[cfg(unix)]
    #[tokio::test]
    async fn named_pipe_is_refused_promptly_by_every_tool() {
        use std::os::unix::fs::FileTypeExt;
        let dir = tempdir().unwrap();
        let pipe = dir.path().join("pipe");
        let c_pipe = std::ffi::CString::new(pipe.to_str().unwrap()).unwrap();
        // SAFETY: `c_pipe` is a NUL-terminated string that outlives the call.
        assert_eq!(unsafe { libc::mkfifo(c_pipe.as_ptr(), 0o600) }, 0);
        let tools = NativeTools::new(dir.path().to_path_buf());
        for (id, name, args) in [
            ("r", "read", json!({"path": "pipe"})),
            ("e", "edit", json!({"path": "pipe", "old": "a", "new": "b"})),
            ("w", "write", json!({"path": "pipe", "content": "x"})),
        ] {
            let outcome =
                match tokio::time::timeout(DEADLOCK, tools.run(call(id, name, &args))).await {
                    Ok(outcome) => outcome,
                    Err(_) => {
                        // A blocked read is released by a writer, so the runtime
                        // can shut down before the test fails.
                        let release = pipe.clone();
                        std::thread::spawn(move || {
                            let _ = OpenOptions::new().write(true).open(release);
                        });
                        panic!("{name} blocked on a named pipe");
                    }
                };
            assert_eq!(
                outcome.status,
                Status::Failed,
                "{name}: {}",
                outcome.content
            );
            assert!(
                outcome.content.contains("named pipe"),
                "{name}: {}",
                outcome.content
            );
        }
        assert!(std::fs::metadata(&pipe).unwrap().file_type().is_fifo());
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn socket_device_and_directory_are_refused_by_name() {
        let dir = tempdir().unwrap();
        let _listener = std::os::unix::net::UnixListener::bind(dir.path().join("s.sock")).unwrap();
        let tools = NativeTools::new(dir.path().to_path_buf());
        for (path, reason) in [
            ("s.sock", "socket"),
            ("/dev/null", "device"),
            ("/", "directory"),
        ] {
            for (name, args) in [
                ("read", json!({"path": path})),
                ("write", json!({"path": path, "content": "x"})),
            ] {
                let outcome = run(&tools, path, name, args).await;
                assert_eq!(outcome.status, Status::Failed, "{name} {path}");
                assert!(
                    outcome.content.contains("not a regular file")
                        && outcome.content.contains(reason),
                    "{name} {path}: {}",
                    outcome.content
                );
            }
        }
    }

    #[tokio::test]
    async fn read_and_edit_refuse_files_over_ten_mebibytes_and_suggest_the_shell() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("huge.log");
        let file = std::fs::File::create(&path).unwrap();
        file.set_len(MAX_FILE_BYTES + 1).unwrap();
        drop(file);
        let tools = NativeTools::new(dir.path().to_path_buf());
        let read = run(&tools, "r", "read", json!({"path": "huge.log"})).await;
        assert_eq!(read.status, Status::Failed, "{}", read.content);
        assert!(read.content.contains("10485761 bytes"), "{}", read.content);
        assert!(
            read.content.contains("sed -n") && read.content.contains("huge.log"),
            "{}",
            read.content
        );
        let edit = run(
            &tools,
            "e",
            "edit",
            json!({"path": "huge.log", "old": "a", "new": "b"}),
        )
        .await;
        assert_eq!(edit.status, Status::Failed, "{}", edit.content);
        assert!(edit.content.contains("10 MiB"), "{}", edit.content);
        assert_eq!(std::fs::metadata(&path).unwrap().len(), MAX_FILE_BYTES + 1);
    }

    #[tokio::test]
    async fn file_at_exactly_ten_mebibytes_is_still_read() {
        let dir = tempdir().unwrap();
        let file = std::fs::File::create(dir.path().join("edge.txt")).unwrap();
        file.set_len(MAX_FILE_BYTES).unwrap();
        drop(file);
        let tools = NativeTools::new(dir.path().to_path_buf());
        let outcome = run(&tools, "r", "read", json!({"path": "edge.txt"})).await;
        assert_eq!(outcome.status, Status::Succeeded, "{}", outcome.content);
        assert_eq!(outcome.content.len() as u64, MAX_FILE_BYTES);
    }

    /// Counts the bytes a reader hands out.
    struct Counting<R> {
        inner: R,
        read: u64,
    }

    impl<R: Read> Read for Counting<R> {
        fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
            let n = self.inner.read(buf)?;
            self.read += n as u64;
            Ok(n)
        }
    }

    /// Even from a source that never ends (a file that grows, or one that
    /// reports a size of zero), no more than the limit plus one byte is read.
    #[test]
    fn reading_stops_one_byte_past_the_limit_from_an_endless_source() {
        let mut source = Counting {
            inner: std::io::repeat(b'x'),
            read: 0,
        };
        let result = read_capped(&mut source, "endless.bin");
        assert!(result.is_err(), "an endless source must be refused");
        assert_eq!(source.read, MAX_FILE_BYTES + 1);
    }

    #[test]
    fn a_screenshot_is_found_when_its_unusual_space_was_typed_as_a_plain_one() {
        let root = tempfile::tempdir().unwrap();
        let file = |name: &str| root.path().join(name);
        let shot = file("Screenshot at 3.04.05\u{202f}PM.png");
        std::fs::write(&shot, "x").unwrap();
        let typed = file("Screenshot at 3.04.05 PM.png");
        assert_eq!(existing_spelling(typed.clone()), shot);
        assert_eq!(existing_spelling(shot.clone()), shot);
        // Two candidates: do not guess.
        std::fs::write(file("Screenshot at 3.04.05\u{a0}PM.png"), "y").unwrap();
        assert_eq!(existing_spelling(typed.clone()), typed);
        // The exact name always wins.
        std::fs::write(&typed, "z").unwrap();
        assert_eq!(existing_spelling(typed.clone()), typed);
    }
}
