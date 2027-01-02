//! Extension reply filters (`mote.agent.register_reply_filter`): text the model
//! streams passes through every registered filter, in load order, before the
//! UI shows it or history keeps it.

use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use serde_json::json;

use super::host::{ReplyFilterRef, ReportFailure, callback_error};
use crate::agent::turn_loop::{ReplyFilter, ReplyStream};
use crate::contracts::{Fault, Pending, ResultOf};
use crate::extensions::runtime::{CallbackKind, HostHandle, InvokeRequest};

pub struct LuaReplyFilter {
    host: HostHandle,
    filters: Arc<Vec<ReplyFilterRef>>,
    report: ReportFailure,
}

/// Turns build their own filter over one VM, so ids are process-wide: a
/// repeated id would resume the text an abandoned reply left behind.
static STREAMS: AtomicU64 = AtomicU64::new(1);

impl LuaReplyFilter {
    /// `None` without filters, so unfiltered replies pay nothing.
    #[expect(
        clippy::new_ret_no_self,
        reason = "it returns the filter behind the trait it is used as"
    )]
    pub fn new(
        host: HostHandle,
        filters: &[ReplyFilterRef],
        report: ReportFailure,
    ) -> Option<Arc<dyn ReplyFilter>> {
        (!filters.is_empty()).then(|| {
            Arc::new(LuaReplyFilter {
                host,
                filters: Arc::new(filters.to_vec()),
                report,
            }) as Arc<dyn ReplyFilter>
        })
    }
}

impl ReplyFilter for LuaReplyFilter {
    fn open(&self) -> Box<dyn ReplyStream> {
        Box::new(LuaReplyStream {
            host: self.host.clone(),
            filters: Arc::clone(&self.filters),
            report: Arc::clone(&self.report),
            id: STREAMS.fetch_add(1, Ordering::Relaxed),
        })
    }
}

struct LuaReplyStream {
    host: HostHandle,
    filters: Arc<Vec<ReplyFilterRef>>,
    report: ReportFailure,
    id: u64,
}

impl LuaReplyStream {
    async fn call(&self, filter: &ReplyFilterRef, op: &str, text: &str) -> ResultOf<String> {
        let (generation, cancel) = self.host.generation_scope();
        let request = InvokeRequest::new(
            generation,
            cancel,
            filter.owner.clone(),
            filter.export.clone(),
            CallbackKind::ReplyFilter,
            vec![json!(op), json!(self.id), json!(text)],
        );
        let result = match self.host.invoke(request).await {
            Ok(value) => value.as_str().map(str::to_string).ok_or_else(|| {
                Fault::extension(filter.owner.clone(), "reply filter must return a string")
            }),
            Err(fault) => Err(fault),
        };
        if let Err(fault) = &result
            && !matches!(fault, Fault::Cancelled)
        {
            (self.report)(
                &filter.owner,
                format!(
                    "reply filter failed; showing the original reply: {}",
                    callback_error(fault)
                ),
            );
        }
        result
    }
}

impl ReplyStream for LuaReplyStream {
    fn push<'a>(&'a mut self, delta: &'a str) -> Pending<'a, ResultOf<String>> {
        Box::pin(async move {
            let mut text = delta.to_string();
            for filter in self.filters.iter() {
                if text.is_empty() {
                    break;
                }
                text = self.call(filter, "push", &text).await?;
            }
            Ok(text)
        })
    }

    fn finish(&mut self) -> Pending<'_, ResultOf<String>> {
        Box::pin(async move {
            // Text one filter releases last still passes through the next.
            let mut text = String::new();
            for filter in self.filters.iter() {
                let mut out = String::new();
                if !text.is_empty() {
                    out = self.call(filter, "push", &text).await?;
                }
                out.push_str(&self.call(filter, "flush", "").await?);
                text = out;
            }
            Ok(text)
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;

    use crate::extensions::host::load;

    async fn filter(
        sources: &[(&str, &str)],
    ) -> (
        crate::extensions::host::Loaded,
        Arc<dyn ReplyFilter>,
        Arc<Mutex<Vec<(String, String)>>>,
    ) {
        let bundled = sources
            .iter()
            .map(|(owner, source)| (owner.to_string(), source.to_string()))
            .collect();
        let loaded = load(None, bundled).await.unwrap();
        let failures = Arc::new(Mutex::new(Vec::new()));
        let filter = LuaReplyFilter::new(loaded.host.clone(), loaded.reply_filters(), {
            let failures = Arc::clone(&failures);
            Arc::new(move |owner, message| {
                failures.lock().unwrap().push((owner.to_string(), message));
            })
        })
        .expect("filters are registered");
        (loaded, filter, failures)
    }

    #[tokio::test]
    async fn filters_chain_in_load_order_and_start_fresh_for_each_reply() {
        // The first holds back the last character; the second doubles "b".
        let hold = r#"return { setup = function()
            mote.agent.register_reply_filter(function()
                local held = ""
                return {
                    push = function(delta)
                        held = held .. delta
                        local out = held:sub(1, -2)
                        held = held:sub(-1)
                        return out
                    end,
                    flush = function() return held end,
                }
            end)
        end }"#;
        let double = r#"return { setup = function()
            mote.agent.register_reply_filter(function()
                return {
                    push = function(delta) return (delta:gsub("b", "bb")) end,
                    flush = function() return "." end,
                }
            end)
        end }"#;
        let (_loaded, filter, failures) = filter(&[("hold", hold), ("double", double)]).await;

        let mut abandoned = filter.open();
        assert_eq!(abandoned.push("xb").await.unwrap(), "x");
        drop(abandoned);

        let mut stream = filter.open();
        assert_eq!(stream.push("ab").await.unwrap(), "a");
        assert_eq!(stream.finish().await.unwrap(), "bb.");
        assert!(failures.lock().unwrap().is_empty());
    }

    #[tokio::test]
    async fn filter_errors_are_attributed_to_their_owner() {
        for factory in [
            "function() return { push = function() error('broke') end, flush = function() end } end",
            "function() return { push = function() return 7 end, flush = function() end } end",
            "function() return {} end",
        ] {
            let source = format!(
                "return {{ setup = function() mote.agent.register_reply_filter({factory}) end }}"
            );
            let (_loaded, filter, failures) = filter(&[("faulty", &source)]).await;
            assert!(filter.open().push("text").await.is_err());
            let failures = failures.lock().unwrap();
            assert_eq!(failures.len(), 1);
            assert_eq!(failures[0].0, "faulty");
        }
    }
}
