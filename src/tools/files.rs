use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use serde_json::{Map, Value, json};

use super::shell::{StreamSink, shell_schema};
use crate::contracts::{
    Call, CallReport, Definition, Outcome, Pending, Status, ToolContext, Tools,
};

type ReportSink = Arc<dyn Fn(CallReport) + Send + Sync>;

pub struct NativeTools {
    root: PathBuf,
    report_sink: Arc<Mutex<Option<ReportSink>>>,
}

impl NativeTools {
    pub fn new(root: PathBuf) -> NativeTools {
        NativeTools {
            root,
            report_sink: Arc::new(Mutex::new(None)),
        }
    }

    fn cancelled(id: &str) -> Outcome {
        Outcome {
            children: Vec::new(),
            id: id.to_string(),
            status: Status::Cancelled,
            content: "cancelled".to_string(),
        }
    }

    fn dispatch(&self, call: &Call, before_commit: impl FnOnce(&Path)) -> Outcome {
        let schema = match call.name.as_str() {
            "read" => read_schema(),
            "edit" => edit_schema(),
            "write" => write_schema(),
            "shell" => shell_schema(),
            other => {
                return failed(&call.id, format!("unknown tool `{other}`"));
            }
        };
        let args = match validate_args(&schema, &call.args) {
            Ok(args) => args,
            Err(message) => return failed(&call.id, message),
        };
        if call.name == "shell" {
            // Shell runs as a process; `run_ctx` dispatches it async.
            return failed(&call.id, "shell tool must run via run_ctx".to_string());
        }
        let result = match call.name.as_str() {
            "read" => self.read(&args),
            "write" => self.write(&args),
            _ => self.edit(&args, before_commit),
        };
        match result {
            Ok(content) => Outcome {
                children: Vec::new(),
                id: call.id.clone(),
                status: Status::Succeeded,
                content,
            },
            Err(content) => failed(&call.id, content),
        }
    }

    fn resolve(&self, path: &str) -> Result<PathBuf, String> {
        if path.is_empty() {
            return Err("invalid arguments: `path` must not be empty".to_string());
        }
        Ok(self.root.join(path))
    }

    fn read(&self, args: &Map<String, Value>) -> Result<String, String> {
        let path = string_arg(args, "path")?;
        let full = self.resolve(path)?;
        let bytes = std::fs::read(&full).map_err(|err| format!("failed to read {path}: {err}"))?;
        String::from_utf8(bytes).map_err(|_| format!("{path} is not valid UTF-8"))
    }

    fn edit(
        &self,
        args: &Map<String, Value>,
        before_commit: impl FnOnce(&Path),
    ) -> Result<String, String> {
        let path = string_arg(args, "path")?;
        let old = string_arg(args, "old")?;
        let new = string_arg(args, "new")?;
        if old.is_empty() {
            return Err("invalid arguments: `old` must not be empty".to_string());
        }
        let full = self.resolve(path)?;
        let snapshot =
            std::fs::read(&full).map_err(|err| format!("failed to read {path}: {err}"))?;
        let old_bytes = old.as_bytes();
        let (first, ambiguous) = locate(&snapshot, old_bytes);
        if ambiguous {
            return Err(format!(
                "ambiguous match: `old` matches more than once in {path}"
            ));
        }
        let Some(index) = first else {
            return Err(format!("missing match: `old` was not found in {path}"));
        };

        let mut replacement = Vec::with_capacity(snapshot.len() - old_bytes.len() + new.len());
        replacement.extend_from_slice(&snapshot[..index]);
        replacement.extend_from_slice(new.as_bytes());
        replacement.extend_from_slice(&snapshot[index + old_bytes.len()..]);

        self.commit_checked(path, &full, &snapshot, &replacement, before_commit)?;
        Ok(format!("Replaced 1 occurrence in {path}."))
    }

    /// Checked commit shared by checked editors: invoke `before_commit`,
    /// then write only if the file still matches the snapshot it was
    /// read as. A competing write in between is a conflict.
    fn commit_checked(
        &self,
        path: &str,
        full: &Path,
        snapshot: &[u8],
        replacement: &[u8],
        before_commit: impl FnOnce(&Path),
    ) -> Result<(), String> {
        before_commit(full);
        let current =
            std::fs::read(full).map_err(|err| format!("failed to re-read {path}: {err}"))?;
        if current != snapshot {
            return Err(format!("conflict: {path} changed since it was read"));
        }
        std::fs::write(full, replacement)
            .map_err(|err| format!("failed to write {path}: {err}"))?;
        Ok(())
    }

    fn write(&self, args: &Map<String, Value>) -> Result<String, String> {
        let path = string_arg(args, "path")?;
        let content = string_arg(args, "content")?;
        let full = self.resolve(path)?;
        if let Some(parent) = full.parent() {
            if !parent.as_os_str().is_empty() {
                std::fs::create_dir_all(parent).map_err(|err| {
                    format!("failed to create parent directory for {path}: {err}")
                })?;
            }
        }
        std::fs::write(&full, content).map_err(|err| format!("failed to write {path}: {err}"))?;
        Ok(format!("Wrote {path}."))
    }
}

impl Tools for NativeTools {
    fn definitions(&self) -> Vec<Definition> {
        vec![
            Definition {
                availability: crate::contracts::Availability::Everywhere,
                name: "read".to_string(),
                schema: read_schema().to_string(),
            },
            Definition {
                availability: crate::contracts::Availability::Everywhere,
                name: "edit".to_string(),
                schema: edit_schema().to_string(),
            },
            Definition {
                availability: crate::contracts::Availability::Everywhere,
                name: "write".to_string(),
                schema: write_schema().to_string(),
            },
            Definition {
                availability: crate::contracts::Availability::Everywhere,
                name: "shell".to_string(),
                schema: shell_schema().to_string(),
            },
        ]
    }

    fn run(&self, call: Call) -> Pending<'_, Outcome> {
        let ctx = ToolContext {
            scope: crate::contracts::ToolScope::OutsideCodeMode,
            call_id: call.id.clone(),
            generation: 0,
            cancel: crate::contracts::CancelToken::new(),
            parent: None,
        };
        self.run_ctx(call, ctx)
    }

    fn run_ctx(&self, call: Call, ctx: ToolContext) -> Pending<'_, Outcome> {
        let report_sink = self.report_sink.lock().unwrap().clone();
        let tools = NativeTools {
            root: self.root.clone(),
            report_sink: Arc::clone(&self.report_sink),
        };
        Box::pin(async move {
            if ctx.cancel.is_cancelled() {
                return NativeTools::cancelled(&call.id);
            }
            if call.name == "shell" {
                // Attribute streamed chunks to this call at dispatch
                // time: the per-call sink captures the call's
                // id/name/parent, so reports stay correctly labelled
                // even when dispatches overlap or this future is
                // dropped (no shared "current call" state).
                let sink: Option<StreamSink> = report_sink.map(|report| {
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
            match tokio::task::spawn_blocking(move || tools.dispatch(&call, |_| {})).await {
                Ok(outcome) => outcome,
                Err(err) => failed(&id, format!("tool task failed: {err}")),
            }
        })
    }

    fn set_report_sink(&self, sink: Option<ReportSink>) {
        *self.report_sink.lock().unwrap() = sink;
    }
}

fn read_schema() -> Value {
    json!({
        "type": "object",
        "properties": {
            "path": {
                "type": "string",
                "description": "Path to read. Relative paths resolve from the workspace root; absolute paths are used as given."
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

pub(crate) fn validate_args(schema: &Value, raw: &str) -> Result<Map<String, Value>, String> {
    let value: Value =
        serde_json::from_str(raw).map_err(|err| format!("invalid arguments: {err}"))?;
    let Value::Object(object) = value else {
        return Err("invalid arguments: expected an object".to_string());
    };
    if let Some(required) = schema.get("required").and_then(Value::as_array) {
        for name in required {
            let name = name.as_str().unwrap_or_default();
            if !object.contains_key(name) {
                return Err(format!("invalid arguments: missing `{name}`"));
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
                return Err(format!("invalid arguments: `{name}` must be a string"));
            }
        } else if !allow_additional {
            return Err(format!("invalid arguments: unexpected `{name}`"));
        }
    }
    Ok(object)
}

pub(crate) fn string_arg<'a>(args: &'a Map<String, Value>, name: &str) -> Result<&'a str, String> {
    args.get(name)
        .and_then(Value::as_str)
        .ok_or_else(|| format!("invalid arguments: `{name}` must be a string"))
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
        id: id.to_string(),
        status: Status::Failed,
        content,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    fn call(id: &str, name: &str, args: Value) -> Call {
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
                json!({"path": "notes/new.txt", "content": "first\n"}),
            ))
            .await;
        assert_eq!(
            created,
            Outcome {
                children: Vec::new(),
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
                json!({"path": "notes/new.txt", "content": ""}),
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
            call("missing-content", "write", json!({"path": "x.txt"})),
            call(
                "non-string-content",
                "write",
                json!({"path": "x.txt", "content": 7}),
            ),
            call(
                "extra-field",
                "write",
                json!({"path": "x.txt", "content": "y", "extra": true}),
            ),
            call("empty-path", "write", json!({"path": "", "content": "y"})),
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
            let outcome = tools.run_ctx(call(id, name, args), ctx(id)).await;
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
            .run(call("r1", "read", json!({"path": "README.md"})))
            .await;
        assert_eq!(
            outcome,
            Outcome {
                children: Vec::new(),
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
                json!({"path": "README.md", "old": "recieve", "new": "receive"}),
            ))
            .await;
        assert_eq!(
            outcome,
            Outcome {
                children: Vec::new(),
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
            call("missing-path", "read", json!({})),
            call("non-string-path", "read", json!({"path": 7})),
            call(
                "extra-field",
                "read",
                json!({"path": "README.md", "extra": true}),
            ),
            call(
                "missing-old",
                "edit",
                json!({"path": "README.md", "new": "receive"}),
            ),
            call(
                "missing-new",
                "edit",
                json!({"path": "README.md", "old": "recieve"}),
            ),
            call(
                "non-string-old",
                "edit",
                json!({"path": "README.md", "old": 1, "new": "receive"}),
            ),
            call(
                "empty-old",
                "edit",
                json!({"path": "README.md", "old": "", "new": "receive"}),
            ),
            call("empty-path", "read", json!({"path": ""})),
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
                    json!({"path": name, "old": old, "new": "changed"}),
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
                    json!({"path": name, "old": old, "new": new}),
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
            ("folder", "failed to read"),
        ] {
            let outcome = tools.run(call(path, "read", json!({"path": path}))).await;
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
            .run(call("r", "read", json!({"path": "../outside.txt"})))
            .await;
        assert_eq!(read.status, Status::Succeeded);
        assert_eq!(read.content, "recieve\n");

        let edit = tools
            .run(call(
                "e",
                "edit",
                json!({"path": outside.to_str().unwrap(), "old": "recieve", "new": "receive"}),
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
            json!({"path": "README.md", "old": "recieve", "new": "receive"}),
        );
        let other = b"Another writer changed this.\n".to_vec();
        let other_for_hook = other.clone();

        let outcome = tools.dispatch(&edit, move |path| {
            std::fs::write(path, &other_for_hook).unwrap();
        });
        assert_eq!(outcome.id, "e1");
        assert_eq!(outcome.status, Status::Failed);
        assert!(
            outcome.content.contains("conflict"),
            "unexpected content: {}",
            outcome.content
        );
        assert_eq!(std::fs::read(dir.path().join("README.md")).unwrap(), other);
    }

    #[tokio::test]
    async fn missing_file_and_unknown_tool_fail_preserving_ids() {
        let dir = tempdir().unwrap();
        let tools = NativeTools::new(dir.path().to_path_buf());

        let read = tools
            .run(call("r1", "read", json!({"path": "missing.txt"})))
            .await;
        assert_eq!(read.id, "r1");
        assert_eq!(read.status, Status::Failed);

        let edit = tools
            .run(call(
                "e1",
                "edit",
                json!({"path": "missing.txt", "old": "a", "new": "b"}),
            ))
            .await;
        assert_eq!(edit.id, "e1");
        assert_eq!(edit.status, Status::Failed);

        let unknown = tools
            .run(call("u1", "bogus", json!({"path": "missing.txt"})))
            .await;
        assert_eq!(unknown.id, "u1");
        assert_eq!(unknown.status, Status::Failed);
    }
}
