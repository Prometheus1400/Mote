use std::sync::{Arc, Mutex};

use serde_json::{Value, json};

use crate::contracts::{
    Appender, Call, CallReport, CancelToken, Definition, DirectModel, Fault, Generation,
    HistoryView, JsonValue, Outcome, OutcomeData, Pending, Status, TokenEstimator, ToolContext,
    Tools,
};
use crate::extensions::host::{ToolCheckRef, ToolDef};
use crate::runtime::{CallbackKind, HostHandle, HostServices, InvokeRequest};

pub mod files;
pub mod shell;

pub use files::NativeTools;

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

    /// Forward the report sink to the inner tool so native streamed
    /// progress reaches this router as already-attributed provisional
    /// reports: the inner `run_ctx` captures the call's id/name/parent
    /// when it builds its per-call sink, so no shared "current call"
    /// tracking is needed here (which misattributed overlapping
    /// dispatches and went stale when a dispatch future was dropped).
    fn forward_report_sink(&self) {
        if self.shared.report_sink.lock().unwrap().is_some() {
            // The closure is stored *inside* the inner tool, and the
            // router holds the inner tool: capturing a strong `Arc`
            // back to the router would cycle (router -> inner ->
            // closure -> router) and leak both. Hold only a `Weak`;
            // once the router is dropped the sink simply goes quiet.
            let weak = Arc::downgrade(&self.shared);
            self.shared
                .inner
                .set_report_sink(Some(Arc::new(move |report| {
                    if let Some(shared) = weak.upgrade() {
                        CheckedTools { shared }.report(report);
                    }
                })));
        } else {
            self.shared.inner.set_report_sink(None);
        }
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
        self.forward_report_sink();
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

    /// Inner native tool double that emits streamed progress as
    /// provisional reports through the report sink installed by the
    /// checked router, capturing id/name/parent from its `run_ctx`
    /// context exactly like `NativeTools` does.
    struct StreamingInner {
        report_sink: Mutex<Option<Arc<dyn Fn(CallReport) + Send + Sync>>>,
    }

    impl Tools for StreamingInner {
        fn definitions(&self) -> Vec<Definition> {
            vec![Definition {
                name: "shell".to_string(),
                schema: "{}".to_string(),
            }]
        }

        fn run(&self, call: Call) -> Pending<'_, Outcome> {
            let ctx = ToolContext {
                call_id: call.id.clone(),
                generation: 0,
                cancel: CancelToken::new(),
                parent: None,
            };
            self.run_ctx(call, ctx)
        }

        fn run_ctx(&self, call: Call, ctx: ToolContext) -> Pending<'_, Outcome> {
            let report = self.report_sink.lock().unwrap().clone();
            Box::pin(async move {
                if let Some(report) = report {
                    for chunk in ["chunk-1", "chunk-2"] {
                        report(CallReport::Provisional {
                            id: ctx.call_id.clone(),
                            name: call.name.clone(),
                            parent: ctx.parent.clone(),
                            preview: chunk.to_string(),
                        });
                    }
                }
                Outcome {
                    id: call.id,
                    status: Status::Succeeded,
                    content: "done".to_string(),
                }
            })
        }

        fn set_report_sink(&self, sink: Option<Arc<dyn Fn(CallReport) + Send + Sync>>) {
            *self.report_sink.lock().unwrap() = sink;
        }
    }

    #[tokio::test]
    async fn dropping_router_releases_inner_despite_installed_report_sink() {
        // The sink closure lives inside the inner tool; if it captured
        // a strong reference back to the router, router and inner
        // would cycle and neither would ever drop.
        let inner: Arc<dyn Tools> = Arc::new(StreamingInner {
            report_sink: Mutex::new(None),
        });
        let weak_inner = Arc::downgrade(&inner);
        let tools = CheckedTools::new(inner, None, vec![], vec![], vec![]);
        tools.set_report_sink(Some(Arc::new(|_| {})));
        let outcome = tools.run(call("s1", "shell", json!({}))).await;
        assert_eq!(outcome.status, Status::Succeeded);
        drop(tools);
        assert!(
            weak_inner.upgrade().is_none(),
            "inner must drop with the router: no Arc cycle through the report sink"
        );
    }

    #[tokio::test]
    async fn streamed_native_progress_reaches_active_turn_as_provisional_reports() {
        let inner = Arc::new(StreamingInner {
            report_sink: Mutex::new(None),
        });
        let tools = CheckedTools::new(inner, None, vec![], vec![], vec![]);
        let reports = Arc::new(Mutex::new(Vec::new()));
        tools.set_report_sink(Some({
            let reports = Arc::clone(&reports);
            Arc::new(move |report| reports.lock().unwrap().push(report))
        }));

        let outcome = tools.run(call("s1", "shell", json!({}))).await;
        assert_eq!(outcome.status, Status::Succeeded);
        assert_eq!(
            *reports.lock().unwrap(),
            vec![
                CallReport::Provisional {
                    id: "s1".to_string(),
                    name: "shell".to_string(),
                    parent: None,
                    preview: "chunk-1".to_string(),
                },
                CallReport::Provisional {
                    id: "s1".to_string(),
                    name: "shell".to_string(),
                    parent: None,
                    preview: "chunk-2".to_string(),
                },
                CallReport::Settled {
                    outcome: outcome.clone(),
                    parent: None,
                },
            ]
        );

        // Clearing the report sink clears the inner report sink too.
        tools.set_report_sink(None);
        reports.lock().unwrap().clear();
        let again = tools.run(call("s2", "shell", json!({}))).await;
        assert_eq!(again.status, Status::Succeeded);
        assert!(reports.lock().unwrap().is_empty());
    }

    /// Load a real Luau extension (through the host loader) whose
    /// `mote.check_tool` rejects one tool by name, and build the
    /// checked router over the native tools with its live checks.
    async fn checked_with_luau_check(
        dir: &tempfile::TempDir,
        tool: &str,
        reason: &str,
    ) -> (CheckedTools, crate::extensions::host::Loaded) {
        let source = format!(
            "return {{ setup = function() mote.check_tool(\"{tool}\", function(_call) return \"{reason}\" end) end }}"
        );
        let loaded = crate::extensions::host::load(None, vec![("guard".to_string(), source)])
            .await
            .unwrap();
        let tools = CheckedTools::new(
            Arc::new(NativeTools::new(dir.path().to_path_buf())) as Arc<dyn Tools>,
            Some(loaded.host.clone()),
            loaded.tool_checks().to_vec(),
            vec![],
            vec![],
        );
        (tools, loaded)
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn real_luau_check_rejects_shell_before_side_effect() {
        let dir = tempdir().unwrap();
        let (tools, _loaded) =
            checked_with_luau_check(&dir, "shell", "blocked: shell is disabled").await;
        let outcome = tools
            .run(call("s1", "shell", json!({"command": "touch ran.txt"})))
            .await;
        assert_eq!(outcome.status, Status::Rejected);
        assert_eq!(outcome.content, "blocked: shell is disabled");
        assert!(
            !dir.path().join("ran.txt").exists(),
            "a rejected shell call must never spawn the command"
        );
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn real_luau_write_rejection_leaves_native_shell_working() {
        let dir = tempdir().unwrap();
        let (tools, _loaded) =
            checked_with_luau_check(&dir, "write", "blocked: write is disabled").await;
        let rejected = tools
            .run(call(
                "w1",
                "write",
                json!({"path": "x.txt", "content": "data"}),
            ))
            .await;
        assert_eq!(rejected.status, Status::Rejected);
        assert_eq!(rejected.content, "blocked: write is disabled");
        assert!(!dir.path().join("x.txt").exists());

        // The check names only `write`: the native `shell` default
        // is unaffected and still runs.
        let shell = tools
            .run(call("s1", "shell", json!({"command": "printf ok"})))
            .await;
        assert_eq!(shell.status, Status::Succeeded);
        assert_eq!(shell.content, "ok\nexit status: 0");
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn overlapping_shell_progress_stays_attributed_per_call() {
        // Two gated shell calls overlap through one router. The
        // second is released first; its streamed chunk must carry
        // its own id/name/parent. Dropping the first (still gated)
        // must not misattribute anything or leak a stale chunk.
        let dir = tempdir().unwrap();
        let tools = Arc::new(checked_native(&dir, None, vec![]));
        let reports = Arc::new(Mutex::new(Vec::<CallReport>::new()));
        let signalled = Arc::new(tokio::sync::Notify::new());
        tools.set_report_sink(Some({
            let reports = Arc::clone(&reports);
            let signalled = Arc::clone(&signalled);
            Arc::new(move |report| {
                reports.lock().unwrap().push(report);
                signalled.notify_one();
            })
        }));
        let spawn_gated = |id: &'static str,
                           parent: &'static str,
                           gate: &'static str,
                           text: &'static str| {
            let tools = Arc::clone(&tools);
            tokio::spawn(async move {
                let ctx = ToolContext {
                    call_id: id.to_string(),
                    generation: 0,
                    cancel: CancelToken::new(),
                    parent: Some(parent.to_string()),
                };
                tools
                    .run_ctx(
                        call(
                            id,
                            "shell",
                            json!({"command": format!("until [ -f {gate} ]; do sleep 0.02; done; printf {text}")}),
                        ),
                        ctx,
                    )
                    .await
            })
        };
        let a = spawn_gated("a1", "pa", "gate-a", "A");
        let b = spawn_gated("b1", "pb", "gate-b", "B");
        std::fs::write(dir.path().join("gate-b"), "").unwrap();

        // Wait until B's streamed chunk arrives (synchronized on the
        // report sink, never on time).
        let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(10);
        loop {
            let seen = reports.lock().unwrap().iter().any(|report| {
                matches!(report, CallReport::Provisional { preview, .. } if preview == "B")
            });
            if seen {
                break;
            }
            assert!(
                tokio::time::Instant::now() < deadline,
                "B chunk never arrived: {:?}",
                reports.lock().unwrap()
            );
            signalled.notified().await;
        }
        {
            let reports = reports.lock().unwrap();
            let streamed: Vec<_> = reports
                .iter()
                .filter_map(|report| match report {
                    CallReport::Provisional {
                        id,
                        name,
                        parent,
                        preview,
                    } if !preview.is_empty() => Some((id, name, parent, preview)),
                    _ => None,
                })
                .collect();
            assert_eq!(streamed.len(), 1, "{reports:?}");
            let (id, name, parent, preview) = streamed[0];
            assert_eq!(
                (
                    id.as_str(),
                    name.as_str(),
                    parent.as_deref(),
                    preview.as_str()
                ),
                ("b1", "shell", Some("pb"), "B")
            );
        }

        // Drop A mid-flight, then open its gate: nothing from A may
        // ever be reported, and B settles normally.
        a.abort();
        assert!(a.await.is_err());
        std::fs::write(dir.path().join("gate-a"), "").unwrap();
        let b_outcome = b.await.unwrap();
        assert_eq!(b_outcome.status, Status::Succeeded);
        let previews: Vec<String> = reports
            .lock()
            .unwrap()
            .iter()
            .filter_map(|report| match report {
                CallReport::Provisional { preview, .. } if !preview.is_empty() => {
                    Some(preview.clone())
                }
                _ => None,
            })
            .collect();
        assert_eq!(
            previews,
            vec!["B".to_string()],
            "{:?}",
            reports.lock().unwrap()
        );
    }
}
