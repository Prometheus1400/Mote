//! Persistent per-owner settings behind `mote.settings` (decision 0090).
//!
//! One JSON file per owner under `<settings root>/plugin-settings/`. A write
//! holds that file's lock, reads it, changes one key and replaces the file
//! atomically, so two processes never lose each other's keys. A read takes no
//! lock: it sees the file before or after a replacement, never half of one.

use anyhow::Context as _;
use std::fs::{File, OpenOptions};
use std::io::{ErrorKind, Read, Write};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use serde_json::{Map, Value, json};

/// Directory under the settings root.
pub const SETTINGS_DIR: &str = "plugin-settings";
/// Largest settings file of one owner.
pub const MAX_FILE_BYTES: usize = 64 * 1024;
/// Longest setting key.
pub const MAX_KEY_BYTES: usize = 256;

/// How long a write waits for another process to release the lock.
const LOCK_WAIT: Duration = Duration::from_secs(2);
/// Characters of the owner kept in the file name, for people reading it.
const NAME_PREFIX_CHARS: usize = 40;

#[derive(Debug, thiserror::Error)]
pub enum SettingsError {
    /// The file exists but cannot be used. It is left as it is.
    #[error("{0}")]
    Malformed(String),
    #[error("{0}")]
    Failed(String),
}

/// File name stem for any owner string: a readable, lowercase part and a
/// hash of the exact bytes, so path separators, `..`, long names and names
/// differing only in case stay apart and inside the directory.
fn file_stem(owner: &str) -> String {
    let prefix: String = owner
        .chars()
        .map(|c| match c.to_ascii_lowercase() {
            c @ ('a'..='z' | '0'..='9' | '-' | '_') => c,
            _ => '_',
        })
        .take(NAME_PREFIX_CHARS)
        .collect();
    // FNV-1a. The file also records the owner, so a collision is refused
    // rather than shared.
    let hash = owner
        .as_bytes()
        .iter()
        .fold(0xcbf2_9ce4_8422_2325u64, |hash, byte| {
            (hash ^ u64::from(*byte)).wrapping_mul(0x0000_0100_0000_01b3)
        });
    format!("{prefix}-{hash:016x}")
}

fn file_path(root: &Path, owner: &str) -> PathBuf {
    root.join(SETTINGS_DIR)
        .join(format!("{}.json", file_stem(owner)))
}

/// Every setting of `owner`. A missing file is empty.
pub fn read(root: &Path, owner: &str) -> Result<Map<String, Value>, SettingsError> {
    let path = file_path(root, owner);
    let malformed = |why: String| {
        SettingsError::Malformed(format!(
            "settings file '{}' {why}; it is left unchanged",
            path.display()
        ))
    };
    let failed = |error: std::io::Error| {
        SettingsError::Failed(format!("settings file '{}': {error}", path.display()))
    };
    match std::fs::metadata(&path) {
        Ok(metadata) if !metadata.is_file() => return Err(malformed("is not a file".into())),
        Ok(_) => {}
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok(Map::new()),
        Err(error) => return Err(failed(error)),
    }
    let file = match File::open(&path) {
        Ok(file) => file,
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok(Map::new()),
        Err(error) => return Err(failed(error)),
    };
    let mut bytes = Vec::new();
    file.take(MAX_FILE_BYTES as u64 + 1)
        .read_to_end(&mut bytes)
        .map_err(failed)?;
    if bytes.len() > MAX_FILE_BYTES {
        return Err(malformed(format!("is larger than {MAX_FILE_BYTES} bytes")));
    }
    let mut parsed: Value = serde_json::from_slice(&bytes)
        .map_err(|error| malformed(format!("is not valid JSON ({error})")))?;
    if parsed.get("owner").and_then(Value::as_str) != Some(owner) {
        return Err(malformed(format!("does not belong to '{owner}'")));
    }
    match parsed.get_mut("values").map(Value::take) {
        Some(Value::Object(values)) => Ok(values),
        _ => Err(malformed("has no 'values' object".into())),
    }
}

fn private_file() -> OpenOptions {
    let mut options = OpenOptions::new();
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    options
}

/// Lock the file at `path`, creating it if needed, until the result is
/// dropped. `None` means that someone else still held it after `wait`.
pub(crate) fn lock_file(path: &Path, wait: Duration) -> anyhow::Result<Option<File>> {
    let file = private_file()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(path)
        .with_context(|| format!("open '{}'", path.display()))?;
    let deadline = Instant::now() + wait;
    loop {
        match file.try_lock() {
            Ok(()) => return Ok(Some(file)),
            Err(std::fs::TryLockError::WouldBlock) if Instant::now() < deadline => {
                std::thread::sleep(Duration::from_millis(2));
            }
            Err(std::fs::TryLockError::WouldBlock) => return Ok(None),
            Err(std::fs::TryLockError::Error(error)) => {
                return Err(error).with_context(|| format!("lock '{}'", path.display()));
            }
        }
    }
}

/// Set `key` for `owner`, or delete it with `None`.
pub fn update(
    root: &Path,
    owner: &str,
    key: &str,
    value: Option<Value>,
) -> Result<(), SettingsError> {
    let directory = root.join(SETTINGS_DIR);
    let mut builder = std::fs::DirBuilder::new();
    builder.recursive(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        builder.mode(0o700);
    }
    builder.create(&directory).map_err(|error| {
        SettingsError::Failed(format!("create '{}': {error}", directory.display()))
    })?;
    let stem = file_stem(owner);
    // The lock file stays: removing it would let two writers lock two files.
    let lock_path = directory.join(format!("{stem}.lock"));
    let _lock = lock_file(&lock_path, LOCK_WAIT)
        .and_then(|held| {
            held.with_context(|| format!("lock '{}': still held", lock_path.display()))
        })
        .map_err(|error| SettingsError::Failed(format!("{error:#}")))?;
    let mut values = read(root, owner)?;
    match value {
        Some(value) => {
            values.insert(key.to_string(), value);
        }
        None => {
            if values.remove(key).is_none() {
                return Ok(());
            }
        }
    }
    let body = json!({ "owner": owner, "values": values }).to_string() + "\n";
    if body.len() > MAX_FILE_BYTES {
        return Err(SettingsError::Failed(format!(
            "settings of '{owner}' would exceed {MAX_FILE_BYTES} bytes"
        )));
    }
    let path = file_path(root, owner);
    // One writer at a time holds the lock, so one temporary name will do. A
    // leftover from a crash is removed first.
    let temporary = directory.join(format!(".{stem}.tmp"));
    let _ = std::fs::remove_file(&temporary);
    let written = private_file()
        .write(true)
        .create_new(true)
        .open(&temporary)
        .and_then(|mut file| {
            file.write_all(body.as_bytes())?;
            file.sync_all()
        })
        .and_then(|()| std::fs::rename(&temporary, &path));
    written.map_err(|error| {
        let _ = std::fs::remove_file(&temporary);
        SettingsError::Failed(format!("write '{}': {error}", path.display()))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn keys(root: &Path, owner: &str) -> Vec<String> {
        read(root, owner).unwrap().keys().cloned().collect()
    }

    #[test]
    fn values_round_trip_and_none_deletes() {
        let root = tempfile::tempdir().unwrap();
        assert!(read(root.path(), "a").unwrap().is_empty());
        // Deleting from nothing writes no file.
        update(root.path(), "a", "gone", None).unwrap();
        assert!(!file_path(root.path(), "a").exists());
        let value = json!({ "name": "codex", "list": [1, 2.5, null, true], "empty": {} });
        update(root.path(), "a", "look", Some(value.clone())).unwrap();
        update(root.path(), "a", "other", Some(json!(1))).unwrap();
        assert_eq!(read(root.path(), "a").unwrap()["look"], value);
        update(root.path(), "a", "look", None).unwrap();
        assert_eq!(keys(root.path(), "a"), ["other"]);
    }

    #[test]
    fn hostile_owner_names_stay_apart_and_inside_the_directory() {
        let root = tempfile::tempdir().unwrap();
        let long = "x".repeat(4000);
        let owners = [
            "..",
            "../../etc/passwd",
            "/absolute/path/init.lua",
            "a\\b",
            "nul\0byte",
            "Name",
            "name",
            "",
            "émoji \u{1f600}",
            long.as_str(),
        ];
        for (index, owner) in owners.iter().enumerate() {
            update(root.path(), owner, "key", Some(json!(index))).unwrap();
        }
        for (index, owner) in owners.iter().enumerate() {
            assert_eq!(read(root.path(), owner).unwrap()["key"], json!(index));
        }
        let directory = root.path().join(SETTINGS_DIR);
        let names: Vec<String> = std::fs::read_dir(&directory)
            .unwrap()
            .map(|entry| entry.unwrap().file_name().into_string().unwrap())
            .collect();
        // Case-folded names are distinct, short and flat.
        let folded: std::collections::BTreeSet<String> =
            names.iter().map(|name| name.to_lowercase()).collect();
        assert_eq!(folded.len(), names.len());
        assert_eq!(names.len(), owners.len() * 2, "{names:?}");
        assert!(names.iter().all(|name| name.len() < 80), "{names:?}");
        assert_eq!(std::fs::read_dir(root.path()).unwrap().count(), 1);
    }

    #[test]
    fn a_malformed_or_foreign_file_is_reported_and_left_alone() {
        let root = tempfile::tempdir().unwrap();
        update(root.path(), "a", "key", Some(json!(1))).unwrap();
        let path = file_path(root.path(), "a");
        for text in [
            "{ not json",
            "[]",
            r#"{"owner":"a","values":[]}"#,
            r#"{"owner":"b","values":{}}"#,
        ] {
            std::fs::write(&path, text).unwrap();
            assert!(matches!(
                read(root.path(), "a"),
                Err(SettingsError::Malformed(_))
            ));
            assert!(matches!(
                update(root.path(), "a", "key", Some(json!(2))),
                Err(SettingsError::Malformed(_))
            ));
            assert_eq!(std::fs::read_to_string(&path).unwrap(), text);
        }
    }

    #[test]
    fn the_size_limit_refuses_the_write_and_keeps_the_file() {
        let root = tempfile::tempdir().unwrap();
        update(root.path(), "a", "small", Some(json!(1))).unwrap();
        let error = update(
            root.path(),
            "a",
            "big",
            Some(json!("x".repeat(MAX_FILE_BYTES))),
        );
        assert!(matches!(error, Err(SettingsError::Failed(_))), "{error:?}");
        assert_eq!(keys(root.path(), "a"), ["small"]);
    }

    #[cfg(unix)]
    #[test]
    fn files_are_private() {
        use std::os::unix::fs::PermissionsExt;
        let root = tempfile::tempdir().unwrap();
        update(root.path(), "a", "key", Some(json!(1))).unwrap();
        let mode = |path: &Path| std::fs::metadata(path).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode(&file_path(root.path(), "a")), 0o600);
        assert_eq!(mode(&root.path().join(SETTINGS_DIR)), 0o700);
    }

    /// Environment variable naming the root a child writer uses.
    const CHILD_ROOT: &str = "MOTE_SETTINGS_TEST_ROOT";
    const WRITES: usize = 40;

    fn write_many(root: &Path, writer: &str) {
        for index in 0..WRITES {
            let key = format!("{writer}-{index}");
            update(root, "shared", &key, Some(json!(index))).unwrap();
            update(root, "shared", "contended", Some(json!(writer))).unwrap();
            // Longer than the lock's retry interval, so the other writer gets
            // a turn. Without it, one writer can hold the lock back to back
            // and, on a slow disk, the other one times out.
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    /// Does nothing unless started by the test below.
    #[test]
    fn child_writer() {
        if let Some(root) = std::env::var_os(CHILD_ROOT) {
            write_many(Path::new(&root), "child");
        }
    }

    #[test]
    fn two_processes_keep_every_key() {
        let root = tempfile::tempdir().unwrap();
        let child = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "extensions::settings::tests::child_writer"])
            .env(CHILD_ROOT, root.path())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped())
            .spawn()
            .unwrap();
        write_many(root.path(), "parent");
        let child = child.wait_with_output().unwrap();
        assert!(
            child.status.success(),
            "{}{}",
            String::from_utf8_lossy(&child.stdout),
            String::from_utf8_lossy(&child.stderr)
        );
        let values = read(root.path(), "shared").unwrap();
        assert_eq!(values.len(), WRITES * 2 + 1, "{values:?}");
        assert!(["parent", "child"].contains(&values["contended"].as_str().unwrap()));
    }

    #[test]
    fn a_held_lock_is_given_up_on_after_the_wait() {
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("guard");
        let wait = Duration::from_millis(20);
        let held = lock_file(&path, wait).unwrap().expect("nobody holds it");
        assert!(lock_file(&path, wait).unwrap().is_none());
        drop(held);
        assert!(lock_file(&path, wait).unwrap().is_some());
    }
}
