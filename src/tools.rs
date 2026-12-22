use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use serde_json::{Map, Value, json};

use crate::contracts::{
    Appender, Call, CallReport, CancelToken, Definition, DirectModel, Fault, Generation,
    HistoryView, JsonValue, Outcome, OutcomeData, Pending, Status, TokenEstimator, ToolContext,
    Tools,
};
use crate::extensions::host::{ToolCheckRef, ToolDef};
use crate::runtime::{CallbackKind, HostHandle, HostServices, InvokeRequest};

pub struct NativeTools {
    root: PathBuf,
}

impl NativeTools {
    pub fn new(root: PathBuf) -> NativeTools {
        NativeTools { root }
    }

    fn dispatch(&self, call: &Call, before_commit: impl FnOnce(&Path)) -> Outcome {
        let schema = match call.name.as_str() {
            "read" => read_schema(),
            "edit" => edit_schema(),
            other => {
                return failed(&call.id, format!("unknown tool `{other}`"));
            }
        };
        let args = match validate_args(&schema, &call.args) {
            Ok(args) => args,
            Err(message) => return failed(&call.id, message),
        };
        let result = if call.name == "read" {
            self.read(&args)
        } else {
            self.edit(&args, before_commit)
        };
        match result {
            Ok(content) => Outcome {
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

        before_commit(&full);

        let current =
            std::fs::read(&full).map_err(|err| format!("failed to re-read {path}: {err}"))?;
        if current != snapshot {
            return Err(format!("conflict: {path} changed since it was read"));
        }
        std::fs::write(&full, replacement)
            .map_err(|err| format!("failed to write {path}: {err}"))?;
        Ok(format!("Replaced 1 occurrence in {path}."))
    }
}

impl Tools for NativeTools {
    fn definitions(&self) -> Vec<Definition> {
        vec![
            Definition {
                name: "read".to_string(),
                schema: read_schema().to_string(),
            },
            Definition {
                name: "edit".to_string(),
                schema: edit_schema().to_string(),
            },
        ]
    }

    fn run(&self, call: Call) -> Pending<'_, Outcome> {
        let tools = NativeTools {
            root: self.root.clone(),
        };
        Box::pin(async move {
            let id = call.id.clone();
            match tokio::task::spawn_blocking(move || tools.dispatch(&call, |_| {})).await {
                Ok(outcome) => outcome,
                Err(err) => failed(&id, format!("tool task failed: {err}")),
            }
        })
    }
}

/// Tool routing with independent pre-dispatch checks and plugin
/// tools. Every dispatch — top-level from the agent loop and nested
/// from a Luau callback through `mote.tools.call` — runs the exact
/// and wildcard checks for the tool name first; a rejected or failed
/// check becomes a recorded outcome and the tool never runs. Names
/// registered by plugins (`tool_defs`, export `tool.<name>`) route to
/// Luau; everything else goes to the inner (native) tools. Check and
/// plugin callbacks receive the live history view and this router as
/// their nested-call service, so nested calls are checked too and
/// carry the parent call id in their [`ToolContext`].
#[derive(Clone)]
pub struct CheckedTools {
    shared: Arc<CheckedShared>,
}

struct CheckedShared {
    inner: Arc<dyn Tools>,
    host: Option<HostHandle>,
    /// Generation and cancellation token captured when this router
    /// was built. A handle still resolves the host's *current*
    /// generation after a bump, so a router captured for a retired
    /// generation must be recognised from these captured values and
    /// refuse every dispatch — native tools included.
    generation: Option<Generation>,
    cancel: Option<CancelToken>,
    checks: Vec<ToolCheckRef>,
    plugin_tools: Vec<ToolDef>,
    /// `(tool name, owner)` pairs the host actually selected for
    /// `tool.<name>` roles. Only a definition whose owner matches the
    /// selection for its name is exposed or dispatched; an
    /// unselected candidate never shadows the native tool.
    selected_plugin_tools: Vec<(String, String)>,
    history: Mutex<Option<Arc<dyn HistoryView>>>,
    appender: Mutex<Option<Arc<dyn Appender>>>,
    direct_model: Option<Arc<dyn DirectModel>>,
    estimator: Arc<dyn TokenEstimator>,
    report_sink: Mutex<Option<Arc<dyn Fn(CallReport) + Send + Sync>>>,
}

impl CheckedTools {
    pub fn new(
        inner: Arc<dyn Tools>,
        host: Option<HostHandle>,
        checks: Vec<ToolCheckRef>,
        plugin_tools: Vec<ToolDef>,
        selected_plugin_tools: Vec<(String, String)>,
    ) -> CheckedTools {
        let generation = host.as_ref().map(|host| host.generation());
        let cancel = host.as_ref().map(|host| host.cancel_token());
        CheckedTools {
            shared: Arc::new(CheckedShared {
                inner,
                host,
                generation,
                cancel,
                checks,
                plugin_tools,
                selected_plugin_tools,
                history: Mutex::new(None),
                appender: Mutex::new(None),
                direct_model: None,
                estimator: Arc::new(crate::contracts::CharEstimator),
                report_sink: Mutex::new(None),
            }),
        }
    }

    /// True when the router's VM generation has been retired: the
    /// context belongs to another generation, its token was
    /// cancelled by a retirement bump, or the router itself was
    /// captured for a generation the host has moved past.
    fn retired(&self, generation: Generation, cancel: &CancelToken) -> bool {
        let Some(host) = &self.shared.host else {
            return false;
        };
        cancel.is_cancelled()
            || host.generation() != generation
            || self.shared.generation != Some(generation)
            || self
                .shared
                .cancel
                .as_ref()
                .is_some_and(|token| token.is_cancelled())
    }

    pub fn with_direct_model(mut self, direct_model: Arc<dyn DirectModel>) -> CheckedTools {
        Arc::get_mut(&mut self.shared)
            .expect("direct model must be set before CheckedTools is shared")
            .direct_model = Some(direct_model);
        self
    }

    /// Set (or clear, with `None`) the history view exposed to check
    /// and plugin-tool callbacks. The headless host sets the live
    /// session view for the duration of a turn.
    pub fn set_history(&self, view: Option<Arc<dyn HistoryView>>) {
        *self.shared.history.lock().unwrap() = view;
    }

    /// Set (or clear, with `None`) the appender exposed to check and
    /// plugin-tool callbacks for the current turn.
    pub fn set_appender(&self, appender: Option<Arc<dyn Appender>>) {
        *self.shared.appender.lock().unwrap() = appender;
    }

    fn services_for(&self, ctx: &ToolContext) -> HostServices {
        let mut services = HostServices::new(
            ctx.generation,
            ctx.cancel.clone(),
            Arc::clone(&self.shared.estimator),
        );
        services.history = self.shared.history.lock().unwrap().clone();
        services.appender = self.shared.appender.lock().unwrap().clone();
        services.tools = Some(Arc::new(CheckedTools {
            shared: Arc::clone(&self.shared),
        }) as Arc<dyn Tools>);
        services.direct_model = self.shared.direct_model.clone();
        services.tool_context = Some(ctx.clone());
        services
    }

    async fn invoke_check(
        &self,
        check: &ToolCheckRef,
        call: &Call,
        ctx: &ToolContext,
    ) -> Result<bool, Outcome> {
        let Some(host) = &self.shared.host else {
            return Ok(true);
        };
        let args = parse_args(&call.args);
        let req = InvokeRequest::new(
            ctx.generation,
            ctx.cancel.clone(),
            check.owner.clone(),
            check.export.clone(),
            CallbackKind::Export,
            vec![json!({
                "tool": { "id": call.id, "name": call.name, "args": args },
                "context": {
                    "call_id": ctx.call_id,
                    "generation": ctx.generation,
                    "parent": ctx.parent,
                },
            })],
        )
        .with_services(self.services_for(ctx));
        match host.invoke(req).await {
            Ok(value) => match &value {
                JsonValue::Bool(true) | JsonValue::Null => Ok(true),
                JsonValue::Bool(false) => Ok(false),
                JsonValue::String(reason) => Err(Outcome {
                    id: call.id.clone(),
                    status: Status::Rejected,
                    content: reason.clone(),
                }),
                // An object verdict may carry the rejection reason in
                // a content/message/reason/error field; preserve it
                // verbatim as the outcome content.
                JsonValue::Object(object)
                    if object.get("rejected").and_then(Value::as_bool) == Some(true)
                        || object.get("allowed").and_then(Value::as_bool) == Some(false)
                        || object.get("ok").and_then(Value::as_bool) == Some(false)
                        || object.get("status").and_then(Value::as_str) == Some("rejected") =>
                {
                    let reason = ["content", "message", "reason", "error"]
                        .iter()
                        .find_map(|field| object.get(*field).and_then(Value::as_str))
                        .map(str::to_string)
                        .unwrap_or_else(|| {
                            format!("rejected by tool check {}.{}", check.owner, check.export)
                        });
                    Err(Outcome {
                        id: call.id.clone(),
                        status: Status::Rejected,
                        content: reason,
                    })
                }
                JsonValue::Object(object)
                    if object.get("allowed").and_then(Value::as_bool) == Some(true)
                        || object.get("ok").and_then(Value::as_bool) == Some(true)
                        || object.get("status").and_then(Value::as_str) == Some("succeeded") =>
                {
                    Ok(true)
                }
                _ => Err(Outcome {
                    id: call.id.clone(),
                    status: Status::Failed,
                    content: format!(
                        "tool check {}.{} returned an invalid verdict: {value}",
                        check.owner, check.export
                    ),
                }),
            },
            Err(Fault::Cancelled) => Err(Outcome {
                id: call.id.clone(),
                status: Status::Cancelled,
                content: "cancelled".to_string(),
            }),
            Err(fault) => Err(Outcome {
                id: call.id.clone(),
                status: Status::Failed,
                content: format!(
                    "tool check {}.{} failed: {fault:?}",
                    check.owner, check.export
                ),
            }),
        }
    }
}

fn parse_args(args: &str) -> JsonValue {
    serde_json::from_str(args).unwrap_or_else(|_| JsonValue::String(args.to_string()))
}

impl Tools for CheckedTools {
    fn definitions(&self) -> Vec<Definition> {
        let mut definitions = self.shared.inner.definitions();
        for def in self.shared.plugin_tools.iter().filter(|def| {
            self.plugin_def(&def.name)
                .is_some_and(|d| d.owner == def.owner)
        }) {
            let definition = Definition {
                name: def.name.clone(),
                schema: def.schema.clone(),
            };
            match definitions.iter_mut().find(|d| d.name == def.name) {
                Some(existing) => *existing = definition,
                None => definitions.push(definition),
            }
        }
        definitions
    }

    fn run(&self, call: Call) -> Pending<'_, Outcome> {
        // Dispatch under the generation captured at construction,
        // never the host's current one: after a retirement bump a
        // stale handle resolves the *new* generation and would
        // otherwise look fresh. `run_ctx` refuses retired contexts
        // before any check or tool runs.
        let generation = self.shared.generation.unwrap_or(0);
        let cancel = self.shared.cancel.clone().unwrap_or_else(CancelToken::new);
        let ctx = ToolContext {
            call_id: call.id.clone(),
            generation,
            cancel,
            parent: None,
        };
        self.run_ctx(call, ctx)
    }

    fn run_ctx(&self, call: Call, ctx: ToolContext) -> Pending<'_, Outcome> {
        let this = CheckedTools {
            shared: Arc::clone(&self.shared),
        };
        Box::pin(async move {
            // Nested calls report provisional then settled activity
            // to the active turn; top-level calls are already named
            // by the accepted assistant entry, so only their settled
            // outcome is reported.
            let parent = ctx.parent.clone();
            if parent.is_some() {
                this.report(CallReport::Provisional {
                    id: call.id.clone(),
                    name: call.name.clone(),
                    parent: parent.clone(),
                    preview: String::new(),
                });
            }
            let outcome = this.dispatch_checked(call, ctx).await;
            this.report(CallReport::Settled {
                outcome: outcome.clone(),
                parent,
            });
            outcome
        })
    }

    fn context_for(&self, call_id: &str, cancel: CancelToken) -> ToolContext {
        // Link the turn token with the host retirement token so one
        // cancellation signal reaches this dispatch and every nested
        // callback below it, while retirement is still honoured.
        let linked = match &self.shared.cancel {
            Some(host_token) => CancelToken::linked([host_token.clone(), cancel]),
            None => cancel,
        };
        ToolContext {
            call_id: call_id.to_string(),
            generation: self.shared.generation.unwrap_or(0),
            cancel: linked,
            parent: None,
        }
    }

    fn set_report_sink(&self, sink: Option<Arc<dyn Fn(CallReport) + Send + Sync>>) {
        *self.shared.report_sink.lock().unwrap() = sink;
    }
}

impl CheckedTools {
    fn report(&self, report: CallReport) {
        if let Some(sink) = self.shared.report_sink.lock().unwrap().clone() {
            sink(report);
        }
    }

    async fn dispatch_checked(&self, call: Call, ctx: ToolContext) -> Outcome {
        // A retired generation (top-level stale handle or a nested
        // call from a stale callback) refuses before any check runs
        // and before native or plugin dispatch.
        if self.retired(ctx.generation, &ctx.cancel) {
            return Outcome {
                id: call.id.clone(),
                status: Status::Cancelled,
                content: "cancelled".to_string(),
            };
        }
        // Independent checks first: exact-name checks in registration
        // order, then wildcard checks.
        let mut refs: Vec<&ToolCheckRef> = self
            .shared
            .checks
            .iter()
            .filter(|check| check.tool == call.name)
            .collect();
        refs.extend(self.shared.checks.iter().filter(|check| check.tool == "*"));
        for check in refs {
            match self.invoke_check(check, &call, &ctx).await {
                Ok(true) => {}
                Ok(false) => {
                    return Outcome {
                        id: call.id.clone(),
                        status: Status::Rejected,
                        content: format!("rejected by tool check {}.{}", check.owner, check.export),
                    };
                }
                Err(outcome) => return outcome,
            }
        }

        // Re-check after the checks: retirement may have landed while
        // a check callback was running.
        if self.retired(ctx.generation, &ctx.cancel) {
            return Outcome {
                id: call.id.clone(),
                status: Status::Cancelled,
                content: "cancelled".to_string(),
            };
        }
        if let Some(def) = self.plugin_def(&call.name).cloned() {
            return self.run_plugin_tool(&def, &call, &ctx).await;
        }
        self.shared.inner.run_ctx(call, ctx).await
    }

    fn plugin_def(&self, name: &str) -> Option<&ToolDef> {
        let selected_owner = self
            .shared
            .selected_plugin_tools
            .iter()
            .find(|(tool, _)| tool == name)
            .map(|(_, owner)| owner);
        self.shared
            .plugin_tools
            .iter()
            .find(|def| def.name == name && Some(&def.owner) == selected_owner)
    }

    /// True when the VM generation a context belongs to has been
    /// retired (host moved past it, or its retirement token fired),
    /// regardless of any turn-level cancellation linked into `ctx`.
    fn vm_retired(&self, generation: Generation) -> bool {
        let Some(host) = &self.shared.host else {
            return false;
        };
        host.generation() != generation
            || self.shared.generation != Some(generation)
            || self
                .shared
                .cancel
                .as_ref()
                .is_some_and(|token| token.is_cancelled())
    }

    async fn run_plugin_tool(&self, def: &ToolDef, call: &Call, ctx: &ToolContext) -> Outcome {
        let Some(host) = &self.shared.host else {
            return Outcome {
                id: call.id.clone(),
                status: Status::Failed,
                content: format!("plugin tool {} has no host", call.name),
            };
        };
        let req = InvokeRequest::new(
            ctx.generation,
            ctx.cancel.clone(),
            def.owner.clone(),
            format!("tool.{}", def.name),
            CallbackKind::Tool,
            vec![json!({
                "id": call.id,
                "name": call.name,
                "args": parse_args(&call.args),
                "context": {
                    "call_id": ctx.call_id,
                    "generation": ctx.generation,
                    "parent": ctx.parent,
                },
            })],
        )
        .with_services(self.services_for(ctx));
        match host.invoke(req).await {
            Ok(JsonValue::String(text)) => Outcome {
                id: call.id.clone(),
                status: Status::Succeeded,
                content: text,
            },
            Ok(value) => match serde_json::from_value::<OutcomeData>(value.clone()) {
                Ok(data) => Outcome {
                    id: call.id.clone(),
                    status: data.status,
                    content: data.content,
                },
                Err(_) => Outcome {
                    id: call.id.clone(),
                    status: Status::Succeeded,
                    content: value.to_string(),
                },
            },
            Err(Fault::Cancelled) if self.vm_retired(ctx.generation) => Outcome {
                // Stale VM generation: the callback belonged to a
                // retired generation, so its cancellation is a plain
                // cancellation, as for any refused stale dispatch.
                id: call.id.clone(),
                status: Status::Cancelled,
                content: "cancelled".to_string(),
            },
            Err(Fault::Cancelled) => Outcome {
                // The callback was in flight when cancellation landed
                // (the turn token). It may already have taken effect;
                // never report it as simply cancelled or rolled back.
                id: call.id.clone(),
                status: Status::Unresolved,
                content: "outcome unknown: plugin tool cancelled in flight; the operation may have taken effect".to_string(),
            },
            Err(fault) => Outcome {
                id: call.id.clone(),
                status: Status::Failed,
                content: format!("plugin tool {} failed: {fault:?}", call.name),
            },
        }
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

fn validate_args(schema: &Value, raw: &str) -> Result<Map<String, Value>, String> {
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

fn string_arg<'a>(args: &'a Map<String, Value>, name: &str) -> Result<&'a str, String> {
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
    fn definitions_are_ordered_read_then_edit() {
        let dir = tempdir().unwrap();
        let tools = NativeTools::new(dir.path().to_path_buf());
        let definitions = tools.definitions();
        let names: Vec<&str> = definitions.iter().map(|d| d.name.as_str()).collect();
        assert_eq!(names, ["read", "edit"]);

        let read: Value = serde_json::from_str(&definitions[0].schema).unwrap();
        assert_eq!(read["required"], json!(["path"]));
        assert_eq!(read["properties"]["path"]["type"], "string");
        assert_eq!(read["additionalProperties"], false);

        let edit: Value = serde_json::from_str(&definitions[1].schema).unwrap();
        assert_eq!(edit["required"], json!(["path", "old", "new"]));
        assert_eq!(edit["properties"]["old"]["type"], "string");
        assert_eq!(edit["properties"]["new"]["type"], "string");
        assert_eq!(edit["additionalProperties"], false);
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
            .run(call("u1", "write", json!({"path": "missing.txt"})))
            .await;
        assert_eq!(unknown.id, "u1");
        assert_eq!(unknown.status, Status::Failed);
    }

    /// Owner that answers every invoke with one preset verdict.
    struct VerdictOwner(JsonValue);

    impl crate::runtime::VmOwner for VerdictOwner {
        fn invoke(
            &mut self,
            _req: InvokeRequest,
        ) -> Pending<'static, crate::contracts::ResultOf<JsonValue>> {
            let verdict = self.0.clone();
            Box::pin(async move { Ok(verdict) })
        }
    }

    fn checked_native(
        dir: &tempfile::TempDir,
        host: Option<HostHandle>,
        checks: Vec<ToolCheckRef>,
    ) -> CheckedTools {
        CheckedTools::new(
            Arc::new(NativeTools::new(dir.path().to_path_buf())) as Arc<dyn Tools>,
            host,
            checks,
            vec![],
            vec![],
        )
    }

    #[tokio::test]
    async fn retired_router_refuses_top_level_and_nested_dispatch() {
        let dir = tempdir().unwrap();
        std::fs::write(dir.path().join("README.md"), "alpha\n").unwrap();
        let host = crate::runtime::spawn_owner(VerdictOwner(JsonValue::Null));
        let tools = checked_native(&dir, Some(host.clone()), vec![]);

        let read = tools
            .run(call("r1", "read", json!({"path": "README.md"})))
            .await;
        assert_eq!(read.status, Status::Succeeded);
        assert_eq!(read.content, "alpha\n");

        let stale_generation = host.generation();
        let stale_cancel = host.cancel_token();
        host.bump_generation();

        // A stale top-level handle resolves the host's new
        // generation, but the router captured the retired one: the
        // native edit must not run.
        let edit = tools
            .run(call(
                "e1",
                "edit",
                json!({"path": "README.md", "old": "alpha", "new": "omega"}),
            ))
            .await;
        assert_eq!(edit.status, Status::Cancelled);
        assert_eq!(
            std::fs::read_to_string(dir.path().join("README.md")).unwrap(),
            "alpha\n"
        );

        // A nested call from a stale callback (old generation and
        // token) is refused the same way, before any dispatch.
        let ctx = ToolContext {
            call_id: "nested".to_string(),
            generation: stale_generation,
            cancel: stale_cancel,
            parent: None,
        };
        let nested = tools
            .run_ctx(
                call(
                    "e2",
                    "edit",
                    json!({"path": "README.md", "old": "alpha", "new": "omega"}),
                ),
                ctx,
            )
            .await;
        assert_eq!(nested.status, Status::Cancelled);
        assert_eq!(
            std::fs::read_to_string(dir.path().join("README.md")).unwrap(),
            "alpha\n"
        );
    }

    #[tokio::test]
    async fn tool_check_rejection_message_is_preserved() {
        let dir = tempdir().unwrap();
        std::fs::write(dir.path().join("secret.txt"), "shh\n").unwrap();
        for verdict in [
            json!("blocked: secret.txt"),
            json!({"rejected": true, "content": "blocked: secret.txt"}),
        ] {
            let host = crate::runtime::spawn_owner(VerdictOwner(verdict));
            let tools = checked_native(
                &dir,
                Some(host),
                vec![ToolCheckRef {
                    owner: "./guard.luau".to_string(),
                    tool: "read".to_string(),
                    export: "check_tool".to_string(),
                }],
            );
            let outcome = tools
                .run(call("c3", "read", json!({"path": "secret.txt"})))
                .await;
            assert_eq!(outcome.status, Status::Rejected);
            assert_eq!(outcome.content, "blocked: secret.txt");
        }
        assert_eq!(
            std::fs::read_to_string(dir.path().join("secret.txt")).unwrap(),
            "shh\n"
        );
    }

    /// Owner whose plugin callback always reports cancellation, as a
    /// callback interrupted mid-flight by the turn token does.
    struct CancelledOwner;

    impl crate::runtime::VmOwner for CancelledOwner {
        fn invoke(
            &mut self,
            _req: InvokeRequest,
        ) -> Pending<'static, crate::contracts::ResultOf<JsonValue>> {
            Box::pin(async move { Err(Fault::Cancelled) })
        }
    }

    #[tokio::test]
    async fn plugin_cancelled_in_flight_is_unresolved_not_cancelled() {
        let dir = tempdir().unwrap();
        let host = crate::runtime::spawn_owner(CancelledOwner);
        let tools = CheckedTools::new(
            Arc::new(NativeTools::new(dir.path().to_path_buf())) as Arc<dyn Tools>,
            Some(host.clone()),
            vec![],
            vec![ToolDef {
                owner: "plug".to_string(),
                name: "write".to_string(),
                schema: "{}".to_string(),
            }],
            vec![("write".to_string(), "plug".to_string())],
        );

        // In-flight cancellation in the current generation: the
        // callback may have taken effect, so the outcome is
        // unresolved rather than cancelled.
        let outcome = tools
            .run(call("w1", "write", json!({"path": "x.txt"})))
            .await;
        assert_eq!(
            outcome.status,
            Status::Unresolved,
            "content: {} (host generation {})",
            outcome.content,
            host.generation()
        );
        assert!(
            outcome.content.contains("may have taken effect"),
            "{}",
            outcome.content
        );

        // A retired generation is refused before dispatch as a plain
        // cancellation, exactly as stale native dispatches are.
        host.bump_generation();
        let stale = tools
            .run(call("w2", "write", json!({"path": "x.txt"})))
            .await;
        assert_eq!(stale.status, Status::Cancelled);
    }

    #[tokio::test]
    async fn nested_call_reports_provisional_and_settled_to_sink() {
        let dir = tempdir().unwrap();
        std::fs::write(dir.path().join("README.md"), "alpha\n").unwrap();
        let tools = checked_native(&dir, None, vec![]);
        let reports = Arc::new(Mutex::new(Vec::new()));
        tools.set_report_sink(Some({
            let reports = Arc::clone(&reports);
            Arc::new(move |report| reports.lock().unwrap().push(report))
        }));

        // Nested calls (parent set, as `mote.tools.call` builds them
        // through the shared services tools) report provisional then
        // settled activity to the turn's sink.
        let ctx = ToolContext {
            call_id: "n1".to_string(),
            generation: 0,
            cancel: CancelToken::new(),
            parent: Some("parent-1".to_string()),
        };
        let outcome = tools
            .run_ctx(call("n1", "read", json!({"path": "README.md"})), ctx)
            .await;
        assert_eq!(outcome.status, Status::Succeeded);
        assert_eq!(
            *reports.lock().unwrap(),
            vec![
                CallReport::Provisional {
                    id: "n1".to_string(),
                    name: "read".to_string(),
                    parent: Some("parent-1".to_string()),
                    preview: String::new(),
                },
                CallReport::Settled {
                    outcome: outcome.clone(),
                    parent: Some("parent-1".to_string()),
                },
            ]
        );

        // Top-level calls report only their settled outcome.
        reports.lock().unwrap().clear();
        let top = tools
            .run(call("t1", "read", json!({"path": "README.md"})))
            .await;
        assert_eq!(top.status, Status::Succeeded);
        assert_eq!(
            *reports.lock().unwrap(),
            vec![CallReport::Settled {
                outcome: top,
                parent: None,
            }]
        );
    }
}
