use crate::contracts::{Fault, ResultOf};
use crate::providers::catalog::management::{ModelEntry, ModelKey};

/// Snapshot of provider choices shown by `/models` and `/model`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProviderOverview {
    pub entries: Vec<ModelEntry>,
    pub default_model: Option<ModelKey>,
    pub preferred: Vec<ModelKey>,
    pub current_model: Option<ModelKey>,
    /// Connected connections that also take a typed `connection:model-id`.
    pub typed: Vec<String>,
}

/// One row of the `/login` list.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LoginChoice {
    /// The argument `/login` takes for it.
    pub connection: String,
    pub title: String,
    /// How it signs in and bills.
    pub detail: String,
    /// How it is connected already. Names a variable, never a value.
    pub connected: Option<String>,
}

/// Reply from a Rust-owned provider action (`/login`, secret entry).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ProviderActionReply {
    Message(String),
    Secret {
        prompt: String,
    },
    /// `/login` without a provider: what there is to connect.
    Choose(Vec<LoginChoice>),
    /// A sign-in succeeded.
    Connected {
        connection: String,
        message: String,
        /// The model in use afterwards, when there is one.
        model: Option<String>,
    },
}

pub fn provider_unavailable<T>() -> ResultOf<T> {
    Err(Fault::Invalid(
        "provider management is not available in this session".to_string(),
    ))
}
