//! The production `ContextAdapter` without a host: fixed guidance and the
//! whole history. Any direct model request or appended entry fails.

use std::sync::Arc;

use mote::{
    agent::prepare::ContextAdapter,
    contracts::{
        Appender, CancelToken, DirectModel, DirectRequest, Entry, Fault, Limits, Pending, Pos,
        Reply, ResultOf,
    },
};

struct Refuse;

impl DirectModel for Refuse {
    fn request(&self, req: DirectRequest, _cancel: CancelToken) -> Pending<'_, ResultOf<Reply>> {
        Box::pin(async move { Err(Fault::Invalid(format!("unexpected model request: {req:?}"))) })
    }
}

impl Appender for Refuse {
    fn append(&self, entry: Entry) -> Pending<'_, ResultOf<Pos>> {
        Box::pin(async move { Err(Fault::Invalid(format!("unexpected append: {entry:?}"))) })
    }
}

pub fn local_prepare(model: &str, limits: Limits) -> Arc<ContextAdapter> {
    Arc::new(ContextAdapter::local(
        model.to_owned(),
        model.to_owned(),
        limits,
        "s1".to_owned(),
        Arc::new(Refuse),
        Arc::new(Refuse),
    ))
}
