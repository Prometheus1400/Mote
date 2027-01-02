//! Install the globals available to one Code Mode script.

use std::rc::Rc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use rquickjs::function::Opt;
use rquickjs::{Ctx, Function, Object, Promise, Value as JsValue};
use tokio::task::JoinSet;
use tracing::Instrument;

use crate::contracts::{CancelToken, ToolContext, Tools};

use super::{
    Catalog, Completion, Output, Reply, Resolvers, describe_call, record_output_value, search_call,
    stringify_value,
};

/// State captured by the functions installed in one JS context.
/// The resolver map stays owned by the script driver, which settles
/// and clears it while holding the context's runtime lock.
pub(super) struct Setup<'a, 'js> {
    pub(super) catalog: Catalog,
    pub(super) resolvers: &'a Resolvers<'js>,
    pub(super) next_seq: &'a Arc<AtomicU64>,
    pub(super) closed: &'a Arc<AtomicBool>,
    pub(super) joinset: &'a Arc<Mutex<JoinSet<()>>>,
    pub(super) completion_tx: &'a tokio::sync::mpsc::UnboundedSender<Completion>,
    pub(super) tools: &'a Arc<dyn Tools>,
    pub(super) inside: &'a ToolContext,
    pub(super) admission_token: &'a CancelToken,
    pub(super) stop_token: &'a CancelToken,
    pub(super) outputs: &'a Arc<Mutex<Output>>,
}

impl<'a, 'js> Setup<'a, 'js> {
    pub(super) fn install(self, ctx: Ctx<'js>) -> anyhow::Result<()> {
        let tools_obj = Object::new(ctx.clone())
            .map_err(|err| anyhow::anyhow!("tools object unavailable: {err}"))?;
        let catalog = Rc::new(self.catalog);
        for def in &catalog.tools {
            let name = def.name.clone();
            let binding_name = name.clone();
            // The context is injected per call, never captured, so a
            // retained tool function cannot keep the runtime alive.
            let binding = ToolBinding {
                resolvers: Arc::clone(self.resolvers),
                next_seq: Arc::clone(self.next_seq),
                closed: Arc::clone(self.closed),
                joinset: Arc::clone(self.joinset),
                completion_tx: self.completion_tx.clone(),
                tools: Arc::clone(self.tools),
                inside: self.inside.clone(),
                admission_token: self.admission_token.clone(),
                stop_token: self.stop_token.clone(),
                name,
            };
            let make_tool =
                move |ctx: Ctx<'js>, args: Opt<JsValue<'js>>| binding.admit(&ctx, args.0.as_ref());
            tools_obj
                .set(binding_name.as_str(), Function::new(ctx.clone(), make_tool))
                .map_err(|err| anyhow::anyhow!("tools binding unavailable: {err}"))?;
        }

        let globals = ctx.globals();
        globals
            .set("tools", tools_obj)
            .map_err(|err| anyhow::anyhow!("tools global unavailable: {err}"))?;
        let described = Rc::clone(&catalog);
        let describe = move |ctx, name: String| describe_call(&described, ctx, &name);
        Function::new(ctx.clone(), describe)
            .and_then(|describe| globals.set("describe", describe))
            .map_err(|err| anyhow::anyhow!("describe global unavailable: {err}"))?;
        let searched = Rc::clone(&catalog);
        let search = move |ctx: Ctx<'js>, query: String, options: Opt<JsValue<'js>>| {
            search_call(&searched, &ctx, &query, options.0.as_ref())
        };
        Function::new(ctx.clone(), search)
            .and_then(|search| globals.set("search", search))
            .map_err(|err| anyhow::anyhow!("search global unavailable: {err}"))?;
        let outputs = Arc::clone(self.outputs);
        let record_output = move |ctx: Ctx<'js>, args: Opt<JsValue<'js>>| {
            record_output_value(&outputs, &ctx, args.0.as_ref());
        };
        let output = Function::new(ctx, record_output)
            .map_err(|err| anyhow::anyhow!("output helper unavailable: {err}"))?;
        globals
            .set("output", output)
            .map_err(|err| anyhow::anyhow!("output global unavailable: {err}"))
    }
}

/// Admission state behind one `tools.<name>` binding. Holds no JS
/// context: `admit` borrows the context injected into each callback.
struct ToolBinding<'js> {
    resolvers: Resolvers<'js>,
    next_seq: Arc<AtomicU64>,
    closed: Arc<AtomicBool>,
    joinset: Arc<Mutex<JoinSet<()>>>,
    completion_tx: tokio::sync::mpsc::UnboundedSender<Completion>,
    tools: Arc<dyn Tools>,
    inside: ToolContext,
    admission_token: CancelToken,
    stop_token: CancelToken,
    name: String,
}

impl<'js> ToolBinding<'js> {
    fn admit(
        &self,
        ctx: &Ctx<'js>,
        args: Option<&JsValue<'js>>,
    ) -> Result<Promise<'js>, rquickjs::Error> {
        let (promise, resolve, reject) = Promise::new(ctx)?;
        let seq = self.next_seq.fetch_add(1, Ordering::SeqCst);
        let refusal = if self.closed.load(Ordering::SeqCst) {
            Some("code mode child admission is closed")
        } else if self.admission_token.is_cancelled() || self.stop_token.is_cancelled() {
            Some("code mode cancelled")
        } else if tokio::runtime::Handle::try_current().is_err() {
            Some("code mode requires a tokio runtime")
        } else {
            None
        };
        if let Some(reason) = refusal {
            let _ = reject.call::<_, ()>((reason.to_string(),));
            return Ok(promise);
        }
        let args_string = match args {
            Some(value) => match stringify_value(ctx, value) {
                Ok(text) => text,
                Err(reason) => {
                    let _ = reject.call::<_, ()>((format!("{reason:#}"),));
                    return Ok(promise);
                }
            },
            None => "null".to_string(),
        };
        self.resolvers
            .lock()
            .unwrap()
            .insert(seq, (resolve, reject));
        // The child task returns only plain owned data. It never owns
        // JS values or resolver handles from the context.
        let inside = self.inside.clone();
        let name = self.name.clone();
        let reply = Reply {
            seq,
            data: None,
            completion_tx: self.completion_tx.clone(),
        };
        let tools = Arc::clone(&self.tools);
        self.joinset.lock().unwrap().spawn(
            async move {
                let outcome = tools.invoke_child(inside, name, args_string).await;
                reply.send(&outcome);
            }
            .in_current_span(),
        );
        Ok(promise)
    }
}
