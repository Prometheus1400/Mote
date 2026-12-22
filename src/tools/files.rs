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
    #[test]
    fn definitions_are_ordered_read_edit_write_shell() {
        let dir = tempdir().unwrap();
        let tools = NativeTools::new(dir.path().to_path_buf());
        let definitions = tools.definitions();
        let names: Vec<&str> = definitions.iter().map(|d| d.name.as_str()).collect();
        assert_eq!(names, ["read", "edit", "write", "shell"]);

        let read: Value = serde_json::from_str(&definitions[0].schema).unwrap();
        assert_eq!(read["required"], json!(["path"]));
        assert_eq!(read["properties"]["path"]["type"], "string");
        assert_eq!(read["additionalProperties"], false);

        let edit: Value = serde_json::from_str(&definitions[1].schema).unwrap();
        assert_eq!(edit["required"], json!(["path", "old", "new"]));
        assert_eq!(edit["properties"]["old"]["type"], "string");
        assert_eq!(edit["properties"]["new"]["type"], "string");
        assert_eq!(edit["additionalProperties"], false);

        let write: Value = serde_json::from_str(&definitions[2].schema).unwrap();
        assert_eq!(write["required"], json!(["path", "content"]));
        assert_eq!(write["properties"]["path"]["type"], "string");
        assert_eq!(write["properties"]["content"]["type"], "string");
        assert_eq!(write["additionalProperties"], false);

        let shell: Value = serde_json::from_str(&definitions[3].schema).unwrap();
        assert_eq!(shell["required"], json!(["command"]));
        assert_eq!(shell["properties"]["command"]["type"], "string");
        assert_eq!(shell["additionalProperties"], false);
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
        ] {
            let outcome = tools.run_ctx(call(id, name, args), ctx(id)).await;
            assert_eq!(outcome.status, Status::Cancelled, "{name}");
        }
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
    async fn relative_paths_resolve_from_the_supplied_root() {
        let dir = tempdir().unwrap();
        std::fs::create_dir(dir.path().join("notes")).unwrap();
        std::fs::write(dir.path().join("notes/todo.txt"), "recieve\n").unwrap();
        let tools = NativeTools::new(dir.path().to_path_buf());

        let outcome = tools
            .run(call(
                "e9",
                "edit",
                json!({"path": "notes/todo.txt", "old": "recieve", "new": "receive"}),
            ))
            .await;
        assert_eq!(outcome.id, "e9");
        assert_eq!(outcome.status, Status::Succeeded);
        assert_eq!(outcome.content, "Replaced 1 occurrence in notes/todo.txt.");
        assert_eq!(
            std::fs::read_to_string(dir.path().join("notes/todo.txt")).unwrap(),
            "receive\n"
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
    async fn absolute_and_parent_paths_stay_inside_tempdir() {
        let dir = tempdir().unwrap();
        std::fs::create_dir(dir.path().join("notes")).unwrap();
        std::fs::write(dir.path().join("notes/todo.txt"), "recieve\n").unwrap();
        let tools = NativeTools::new(dir.path().to_path_buf());

        let absolute = dir.path().join("notes/todo.txt");
        let outcome = tools
            .run(call(
                "abs",
                "read",
                json!({"path": absolute.to_str().unwrap()}),
            ))
            .await;
        assert_eq!(outcome.id, "abs");
        assert_eq!(outcome.status, Status::Succeeded);
        assert_eq!(outcome.content, "recieve\n");

        let outcome = tools
            .run(call(
                "parent",
                "read",
                json!({"path": "notes/../notes/todo.txt"}),
            ))
            .await;
        assert_eq!(outcome.id, "parent");
        assert_eq!(outcome.status, Status::Succeeded);
        assert_eq!(outcome.content, "recieve\n");
    }

    #[tokio::test]
    async fn missing_match_fails_without_writing() {
        let dir = tempdir().unwrap();
        let original = b"I recieve updates.\n";
        std::fs::write(dir.path().join("README.md"), original).unwrap();
        let tools = NativeTools::new(dir.path().to_path_buf());

        let outcome = tools
            .run(call(
                "e1",
                "edit",
                json!({"path": "README.md", "old": "receive", "new": "recieve"}),
            ))
            .await;
        assert_eq!(outcome.id, "e1");
        assert_eq!(outcome.status, Status::Failed);
        assert_eq!(
            std::fs::read(dir.path().join("README.md")).unwrap(),
            original
        );
    }

    #[tokio::test]
    async fn ambiguous_and_overlapping_matches_fail_without_writing() {
        let dir = tempdir().unwrap();
        let tools = NativeTools::new(dir.path().to_path_buf());

        let duplicate = b"recieve recieve\n";
        std::fs::write(dir.path().join("dup.txt"), duplicate).unwrap();
        let outcome = tools
            .run(call(
                "dup",
                "edit",
                json!({"path": "dup.txt", "old": "recieve", "new": "receive"}),
            ))
            .await;
        assert_eq!(outcome.id, "dup");
        assert_eq!(outcome.status, Status::Failed);
        assert_eq!(
            std::fs::read(dir.path().join("dup.txt")).unwrap(),
            duplicate
        );

        let overlapping = b"aaa\n";
        std::fs::write(dir.path().join("overlap.txt"), overlapping).unwrap();
        let outcome = tools
            .run(call(
                "overlap",
                "edit",
                json!({"path": "overlap.txt", "old": "aa", "new": "b"}),
            ))
            .await;
        assert_eq!(outcome.id, "overlap");
        assert_eq!(outcome.status, Status::Failed);
        assert_eq!(
            std::fs::read(dir.path().join("overlap.txt")).unwrap(),
            overlapping
        );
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
