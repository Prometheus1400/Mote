//! Persisted provider preferences, account-scoped model catalogs and
//! private API-key credentials (Phase 7B).
//!
//! Settings and theme preferences live under the XDG config root;
//! cached catalog metadata lives under the XDG cache root. API keys
//! and ChatGPT account state live under the XDG data root: API keys in
//! a dedicated `credentials/` directory, and accounts in
//! `SiwcBackend::private_files("mote", data_root)`. Credentials never
//! enter settings, cache, diagnostics or project-local files.
//!
//! Model catalogs are keyed by connection, optional account and model,
//! so two accounts offering the same provider model id stay distinct.
//! Cached availability is display metadata only; credential lookup and
//! model authorization still run through the auth seam per attempt.
//! Refreshes coalesce onto one in-flight task, and logout/account
//! invalidation discards any stale result from an older generation.

use std::collections::HashMap;
use std::fmt;
use std::fs::{self, OpenOptions};
use std::io::{self, Write};
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};

use serde::{Deserialize, Serialize};
use tokio::sync::watch;
use tokio::task::JoinHandle;

use crate::contracts::CancelToken;
use crate::effort::EffortChoice;
use crate::providers::ANTHROPIC_CONNECTION_ID;
use crate::providers::auth::{
    AccountRecord, AccountSignOut, AccountSource, AccountState, AuthFailure, FailureClass,
    ModelDiscovery, PrivateApiKeyStore, SiwcBackend, classify_siwc,
};
use crate::providers::endpoints::Endpoints;

use super::{
    API_KEY_CONNECTION_ID, CHATGPT_CONNECTION_ID, OPENAI_PROVIDER, OPENCODE_GO_CONNECTION_ID,
};

/// Non-secret provider preference file name under the config root.
pub const SETTINGS_FILE: &str = "settings.json";
/// Non-secret cached model catalog file name under the cache root.
pub const CATALOG_CACHE_FILE: &str = "models-cache.json";
/// Dedicated private API-key credential directory under the data root.
pub const CREDENTIAL_DIR: &str = "credentials";

const CHATGPT_APP_NAME: &str = "mote";
const OPENAI_API_KEY_ENV: &str = "OPENAI_API_KEY";
const ANTHROPIC_API_KEY_ENV: &str = "ANTHROPIC_API_KEY";
const OPENCODE_GO_API_KEY_ENV: &str = "OPENCODE_GO_API_KEY";

/// Identifies one model on one connection and optional account. For
/// ChatGPT subscription models the account distinguishes two accounts
/// that offer the same provider model id.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct ModelKey {
    pub connection: String,
    pub account: Option<String>,
    pub model: String,
}

impl ModelKey {
    pub fn new(
        connection: impl Into<String>,
        account: Option<String>,
        model: impl Into<String>,
    ) -> ModelKey {
        ModelKey {
            connection: connection.into(),
            account,
            model: model.into(),
        }
    }
}

/// One locally known catalog entry. `available` is cached display
/// metadata, not authorization to use the credential.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ModelEntry {
    pub key: ModelKey,
    pub provider: String,
    pub account_label: Option<String>,
    pub available: bool,
}

/// Result of removing one connection/account's stored access.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LogoutOutcome {
    pub connection: String,
    pub account: Option<String>,
    pub environment_key_present: bool,
}

/// Settings/key failure without credential material or provider text.
#[derive(Clone, Debug, PartialEq)]
pub enum SettingsError {
    Io(String),
    InvalidInput(String),
    Store(String),
    Auth(AuthFailure),
}

impl fmt::Display for SettingsError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            SettingsError::Io(message)
            | SettingsError::InvalidInput(message)
            | SettingsError::Store(message) => f.write_str(message),
            SettingsError::Auth(failure) => write!(f, "{} ({})", failure.message, failure.code),
        }
    }
}

impl std::error::Error for SettingsError {}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
struct PersistedSettings {
    default_model: Option<ModelKey>,
    preferred: Vec<ModelKey>,
    sessions: Vec<SessionPreference>,
    /// Global saved effort default; absent means the application default.
    #[serde(skip_serializing_if = "Option::is_none")]
    effort_default: Option<EffortChoice>,
    /// Saved effort defaults per exact model key.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    effort_models: Vec<ModelEffort>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
struct ModelEffort {
    model: ModelKey,
    effort: EffortChoice,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
struct SessionPreference {
    store_root: String,
    session_id: String,
    model: ModelKey,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
struct ModelCache {
    catalogs: Vec<CachedCatalog>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
struct CachedCatalog {
    #[serde(default)]
    connection: String,
    account: Option<String>,
    #[serde(default)]
    provider: String,
    account_label: Option<String>,
    #[serde(default = "default_available")]
    available: bool,
    #[serde(default)]
    models: Vec<String>,
}

fn default_available() -> bool {
    true
}

impl ModelCache {
    fn entries(&self) -> Vec<ModelEntry> {
        let mut entries = Vec::new();
        for catalog in &self.catalogs {
            for model in &catalog.models {
                entries.push(ModelEntry {
                    key: ModelKey {
                        connection: catalog.connection.clone(),
                        account: catalog.account.clone(),
                        model: model.clone(),
                    },
                    provider: catalog.provider.clone(),
                    account_label: catalog.account_label.clone(),
                    available: catalog.available,
                });
            }
        }
        entries
    }
}

struct SettingsState {
    settings: PersistedSettings,
    cache: ModelCache,
    refresh: RefreshState,
}

struct RefreshState {
    generation: u64,
    next_task: u64,
    in_flight: Option<InFlight>,
}

struct InFlight {
    id: u64,
    rx: watch::Receiver<Option<Result<(), SettingsError>>>,
}

type EnvLookup = Arc<dyn Fn(&str) -> Option<String> + Send + Sync>;

struct Inner {
    config_root: PathBuf,
    cache_root: PathBuf,
    state: Mutex<SettingsState>,
    credentials: PrivateApiKeyStore,
    accounts: Arc<dyn AccountSource>,
    discovery: Arc<dyn ModelDiscovery>,
    sign_out: Arc<dyn AccountSignOut>,
    endpoints: Arc<Endpoints>,
    env: EnvLookup,
}

/// Persisted provider defaults, session preferences, account catalogs
/// and private credential access. Clones share the same store.
#[derive(Clone)]
pub struct ProviderSettings {
    inner: Arc<Inner>,
}

impl ProviderSettings {
    /// Open production roots: settings from `config_root`, private
    /// credentials and accounts from `data_root`, and catalog cache
    /// from `cache_root`.
    pub fn open(
        config_root: PathBuf,
        data_root: PathBuf,
        cache_root: PathBuf,
    ) -> Result<ProviderSettings, SettingsError> {
        let backend = Arc::new(
            SiwcBackend::private_files(CHATGPT_APP_NAME, &data_root)
                .map_err(SettingsError::Auth)?,
        );
        let accounts: Arc<dyn AccountSource> = backend.clone();
        let discovery: Arc<dyn ModelDiscovery> = backend.clone();
        let sign_out: Arc<dyn AccountSignOut> = backend;
        let endpoints = Endpoints::load(&config_root).map_err(SettingsError::InvalidInput)?;
        let env: EnvLookup = Arc::new(|name: &str| std::env::var(name).ok());
        Self::open_inner(
            config_root,
            data_root,
            cache_root,
            accounts,
            discovery,
            sign_out,
            Arc::new(endpoints),
            env,
        )
    }

    /// Open production roots with injected account, discovery, sign-out,
    /// endpoint and environment seams.
    #[allow(clippy::too_many_arguments)]
    pub fn open_with_roots(
        config_root: PathBuf,
        data_root: PathBuf,
        cache_root: PathBuf,
        accounts: Arc<dyn AccountSource>,
        discovery: Arc<dyn ModelDiscovery>,
        sign_out: Arc<dyn AccountSignOut>,
        endpoints: Arc<Endpoints>,
        env: Arc<dyn Fn(&str) -> Option<String> + Send + Sync>,
    ) -> Result<ProviderSettings, SettingsError> {
        Self::open_inner(
            config_root,
            data_root,
            cache_root,
            accounts,
            discovery,
            sign_out,
            endpoints,
            env,
        )
    }

    /// Open one explicit fixture root for settings, cache, credentials
    /// and accounts, created/validated as an owner-only directory.
    /// Production uses [`ProviderSettings::open_with_roots`].
    pub fn open_with(
        root: PathBuf,
        accounts: Arc<dyn AccountSource>,
        discovery: Arc<dyn ModelDiscovery>,
        sign_out: Arc<dyn AccountSignOut>,
        env: Arc<dyn Fn(&str) -> Option<String> + Send + Sync>,
    ) -> Result<ProviderSettings, SettingsError> {
        Self::open_inner(
            root.clone(),
            root.clone(),
            root,
            accounts,
            discovery,
            sign_out,
            Arc::default(),
            env,
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn open_inner(
        config_root: PathBuf,
        data_root: PathBuf,
        cache_root: PathBuf,
        accounts: Arc<dyn AccountSource>,
        discovery: Arc<dyn ModelDiscovery>,
        sign_out: Arc<dyn AccountSignOut>,
        endpoints: Arc<Endpoints>,
        env: EnvLookup,
    ) -> Result<ProviderSettings, SettingsError> {
        siwc::store::PrivateFiles::open(&data_root).map_err(|error| {
            store_failure(
                "data root is not a private directory",
                classify_siwc(&error),
            )
        })?;
        let credentials = PrivateApiKeyStore::open(&data_root.join(CREDENTIAL_DIR))
            .map_err(|failure| store_failure("credential store could not be opened", failure))?;
        let settings = load_settings(&config_root.join(SETTINGS_FILE))?;
        let cache = load_cache(&cache_root.join(CATALOG_CACHE_FILE))?;
        Ok(ProviderSettings {
            inner: Arc::new(Inner {
                config_root,
                cache_root,
                state: Mutex::new(SettingsState {
                    settings,
                    cache,
                    refresh: RefreshState {
                        generation: 0,
                        next_task: 0,
                        in_flight: None,
                    },
                }),
                credentials,
                accounts,
                discovery,
                sign_out,
                endpoints,
                env,
            }),
        })
    }

    pub fn default_model(&self) -> Option<ModelKey> {
        let state = lock_state(&self.inner);
        state.settings.default_model.clone()
    }

    pub fn save_default(&self, model: Option<&ModelKey>) -> Result<(), SettingsError> {
        let mut state = lock_state(&self.inner);
        let mut candidate = state.settings.clone();
        candidate.default_model = model.cloned();
        persist_settings(&self.inner.config_root, &candidate)?;
        state.settings = candidate;
        Ok(())
    }

    /// Saved global effort default, if one was explicitly saved.
    pub fn effort_default(&self) -> Option<EffortChoice> {
        lock_state(&self.inner).settings.effort_default
    }

    /// Persist (or clear) the global effort default. The in-memory value
    /// changes only after the write succeeds.
    pub fn save_effort_default(&self, choice: Option<EffortChoice>) -> Result<(), SettingsError> {
        let mut state = lock_state(&self.inner);
        let mut candidate = state.settings.clone();
        candidate.effort_default = choice;
        persist_settings(&self.inner.config_root, &candidate)?;
        state.settings = candidate;
        Ok(())
    }

    /// Saved effort default for one exact model key.
    pub fn model_effort(&self, key: &ModelKey) -> Option<EffortChoice> {
        lock_state(&self.inner)
            .settings
            .effort_models
            .iter()
            .find(|entry| &entry.model == key)
            .map(|entry| entry.effort)
    }

    /// Persist (or clear, with `None`) the effort default for one model key.
    pub fn save_model_effort(
        &self,
        key: &ModelKey,
        choice: Option<EffortChoice>,
    ) -> Result<(), SettingsError> {
        let mut state = lock_state(&self.inner);
        let mut candidate = state.settings.clone();
        candidate.effort_models.retain(|entry| &entry.model != key);
        if let Some(effort) = choice {
            candidate.effort_models.push(ModelEffort {
                model: key.clone(),
                effort,
            });
        }
        persist_settings(&self.inner.config_root, &candidate)?;
        state.settings = candidate;
        Ok(())
    }

    pub fn models(&self) -> Vec<ModelEntry> {
        let state = lock_state(&self.inner);
        state.cache.entries()
    }

    /// Saved preferred order when present; otherwise available models
    /// with the saved default first.
    pub fn preferred(&self) -> Vec<ModelKey> {
        let state = lock_state(&self.inner);
        if !state.settings.preferred.is_empty() {
            return state.settings.preferred.clone();
        }
        let mut preferred = Vec::new();
        if let Some(default) = &state.settings.default_model {
            preferred.push(default.clone());
        }
        for entry in state.cache.entries() {
            if entry.available && !preferred.contains(&entry.key) {
                preferred.push(entry.key);
            }
        }
        preferred
    }

    pub fn save_preferred(&self, models: &[ModelKey]) -> Result<(), SettingsError> {
        let mut preferred = Vec::new();
        for model in models {
            if !preferred.contains(model) {
                preferred.push(model.clone());
            }
        }
        let mut state = lock_state(&self.inner);
        let mut candidate = state.settings.clone();
        candidate.preferred = preferred;
        persist_settings(&self.inner.config_root, &candidate)?;
        state.settings = candidate;
        Ok(())
    }

    /// Session preference scoped by the store root and opaque session
    /// id; the id is never interpreted as a path component.
    pub fn session_model(&self, store_root: &Path, session_id: &str) -> Option<ModelKey> {
        let scope = root_scope(store_root);
        let state = lock_state(&self.inner);
        state
            .settings
            .sessions
            .iter()
            .find(|entry| entry.store_root == scope && entry.session_id == session_id)
            .map(|entry| entry.model.clone())
    }

    pub fn clear_legacy_session_model(
        &self,
        store_root: &Path,
        session_id: &str,
    ) -> Result<(), SettingsError> {
        if store_root.as_os_str().is_empty() {
            return Err(SettingsError::InvalidInput(
                "store root must not be empty".to_string(),
            ));
        }
        if session_id.is_empty() {
            return Err(SettingsError::InvalidInput(
                "session id must not be empty".to_string(),
            ));
        }
        let scope = root_scope(store_root);
        let mut state = lock_state(&self.inner);
        let mut candidate = state.settings.clone();
        candidate
            .sessions
            .retain(|entry| !(entry.store_root == scope && entry.session_id == session_id));
        persist_settings(&self.inner.config_root, &candidate)?;
        state.settings = candidate;
        Ok(())
    }

    /// Environment variable that can supply this connection's key.
    pub fn key_env_var(&self, connection_id: &str) -> Option<&str> {
        match connection_id {
            API_KEY_CONNECTION_ID => Some(OPENAI_API_KEY_ENV),
            ANTHROPIC_CONNECTION_ID => Some(ANTHROPIC_API_KEY_ENV),
            OPENCODE_GO_CONNECTION_ID => Some(OPENCODE_GO_API_KEY_ENV),
            _ => self.inner.endpoints.get(connection_id)?.key_env(),
        }
    }

    /// Whether this connection signs in with an API key. A configured
    /// endpoint can take a key without naming an environment variable.
    fn takes_key(&self, connection_id: &str) -> bool {
        self.key_env_var(connection_id).is_some()
            || self
                .inner
                .endpoints
                .get(connection_id)
                .is_some_and(|endpoint| endpoint.needs_key())
    }

    /// True when the connection's API-key environment variable is set
    /// to a non-blank value. The value itself is never returned here.
    pub fn has_env_key(&self, connection_id: &str) -> bool {
        self.key_env_var(connection_id)
            .and_then(|name| (self.inner.env)(name))
            .is_some_and(|value| !value.trim().is_empty())
    }

    /// Resolve the connection's API key: environment first, then the
    /// private credential store. No project-local lookup ever occurs.
    pub fn key(&self, connection_id: &str) -> Result<Option<String>, SettingsError> {
        if !self.takes_key(connection_id) {
            return Err(SettingsError::InvalidInput(
                "unsupported credential connection".to_string(),
            ));
        }
        let from_env = self
            .key_env_var(connection_id)
            .and_then(|name| (self.inner.env)(name));
        if let Some(value) = from_env {
            if !value.trim().is_empty() {
                return Ok(Some(value));
            }
        }
        self.inner
            .credentials
            .get(connection_id)
            .map_err(|failure| store_failure("credential could not be read", failure))
    }

    pub fn save_key(&self, connection_id: &str, key: &str) -> Result<(), SettingsError> {
        if !self.takes_key(connection_id) {
            return Err(SettingsError::InvalidInput(
                "unsupported credential connection".to_string(),
            ));
        }
        let key = key.trim();
        if key.is_empty() {
            return Err(SettingsError::InvalidInput(
                "API key must not be empty".to_string(),
            ));
        }
        self.inner
            .credentials
            .save(connection_id, key)
            .map_err(|failure| store_failure("credential could not be saved", failure))
    }

    pub fn clear_key(&self, connection_id: &str) -> Result<(), SettingsError> {
        if !self.takes_key(connection_id) {
            return Err(SettingsError::InvalidInput(
                "unsupported credential connection".to_string(),
            ));
        }
        self.inner
            .credentials
            .remove(connection_id)
            .map_err(|failure| store_failure("credential could not be removed", failure))
    }

    /// Remove stored access for one connection. For a key connection
    /// this deletes the private stored key; for ChatGPT it signs out the
    /// explicit account, or the single signed-in account when `account`
    /// is omitted, and invalidates that account's catalog/default.
    /// Environment-provided keys are untouched and reported.
    pub async fn logout(
        &self,
        connection_id: &str,
        account: Option<&str>,
    ) -> Result<LogoutOutcome, SettingsError> {
        if self.takes_key(connection_id) {
            if account.is_some() {
                return Err(SettingsError::InvalidInput(
                    "API-key connections have no account".to_string(),
                ));
            }
            self.inner
                .credentials
                .remove(connection_id)
                .map_err(|failure| store_failure("credential could not be removed", failure))?;
            let mut state = lock_state(&self.inner);
            invalidate_logout_scope(
                &self.inner.config_root,
                &self.inner.cache_root,
                &mut state,
                connection_id,
                None,
            )?;
            return Ok(LogoutOutcome {
                connection: connection_id.to_string(),
                account: None,
                environment_key_present: self.has_env_key(connection_id),
            });
        }

        if connection_id != CHATGPT_CONNECTION_ID {
            return Err(SettingsError::InvalidInput(
                "unknown connection for logout".to_string(),
            ));
        }

        let target = match account {
            Some(id) if !id.trim().is_empty() => id.to_string(),
            Some(_) => {
                return Err(SettingsError::InvalidInput(
                    "account id must not be empty".to_string(),
                ));
            }
            None => {
                let records = self
                    .inner
                    .accounts
                    .accounts(CancelToken::new())
                    .await
                    .map_err(SettingsError::Auth)?;
                let signed_in: Vec<AccountRecord> = records
                    .into_iter()
                    .filter(|record| record.state == AccountState::SignedIn)
                    .collect();
                match signed_in.len() {
                    1 => signed_in.into_iter().next().unwrap().account_id,
                    0 => {
                        return Err(SettingsError::Auth(AuthFailure::unavailable(
                            "no_signed_in_account",
                            "no ChatGPT account is signed in",
                        )));
                    }
                    _ => {
                        return Err(SettingsError::Auth(AuthFailure::denied(
                            "account_selection_required",
                            "several ChatGPT accounts are signed in; select one explicitly",
                        )));
                    }
                }
            }
        };

        // Invalidate before the network sign-out so an in-flight refresh
        // from the old session cannot install that account's catalog.
        // Invalidate again after sign-out because a refresh started while
        // sign-out was pending may have observed the account as signed in
        // and installed its catalog before completing the sign-out.
        let invalidation = {
            let mut state = lock_state(&self.inner);
            invalidate_logout_scope(
                &self.inner.config_root,
                &self.inner.cache_root,
                &mut state,
                CHATGPT_CONNECTION_ID,
                Some(&target),
            )
        };
        let sign_out = self
            .inner
            .sign_out
            .sign_out(&target, CancelToken::new())
            .await;
        let post_invalidation = {
            let mut state = lock_state(&self.inner);
            invalidate_logout_scope(
                &self.inner.config_root,
                &self.inner.cache_root,
                &mut state,
                CHATGPT_CONNECTION_ID,
                Some(&target),
            )
        };
        invalidation?;
        post_invalidation?;
        sign_out.map_err(SettingsError::Auth)?;
        Ok(LogoutOutcome {
            connection: CHATGPT_CONNECTION_ID.to_string(),
            account: Some(target),
            environment_key_present: false,
        })
    }

    /// Discard cached ChatGPT catalogs and mark any in-flight refresh
    /// stale; call after a sign-in or external account change before
    /// refreshing again.
    pub fn invalidate(&self) -> Result<(), SettingsError> {
        let mut state = lock_state(&self.inner);
        bump_generation(&mut state);
        state
            .cache
            .catalogs
            .retain(|catalog| catalog.connection != CHATGPT_CONNECTION_ID);
        persist_cache(&self.inner.cache_root, &state.cache)
    }

    /// Reload settings and cached catalogs from disk, discarding any
    /// in-flight refresh result from before the reload.
    pub fn reload(&self) -> Result<(), SettingsError> {
        let settings = load_settings(&self.inner.config_root.join(SETTINGS_FILE))?;
        let cache = load_cache(&self.inner.cache_root.join(CATALOG_CACHE_FILE))?;
        let mut state = lock_state(&self.inner);
        bump_generation(&mut state);
        state.settings = settings;
        state.cache = cache;
        Ok(())
    }

    /// Start one coalesced refresh and wait for its result.
    pub async fn refresh(&self) -> Result<(), SettingsError> {
        let mut rx = self.inner.start_refresh();
        wait_for_refresh(&mut rx).await
    }

    /// Start (or join) one coalesced background refresh.
    pub fn refresh_in_background(self: &Arc<Self>) -> JoinHandle<Result<(), SettingsError>> {
        let mut rx = self.inner.start_refresh();
        tokio::spawn(async move { wait_for_refresh(&mut rx).await })
    }
}

enum RefreshOutcome {
    Unchanged,
    Replace(Vec<CachedCatalog>),
}

impl Inner {
    fn start_refresh(self: &Arc<Self>) -> watch::Receiver<Option<Result<(), SettingsError>>> {
        let mut state = lock_state(self);
        if let Some(in_flight) = &state.refresh.in_flight {
            return in_flight.rx.clone();
        }
        let id = state.refresh.next_task.wrapping_add(1);
        state.refresh.next_task = id;
        let start_generation = state.refresh.generation;
        let (tx, rx) = watch::channel(None);
        state.refresh.in_flight = Some(InFlight { id, rx: rx.clone() });
        drop(state);

        let inner = Arc::clone(self);
        tokio::spawn(async move {
            let outcome = inner.run_refresh().await;
            let result = inner.finish_refresh(id, start_generation, outcome);
            let _ = tx.send_replace(Some(result));
        });
        rx
    }

    async fn run_refresh(&self) -> Result<RefreshOutcome, SettingsError> {
        let existing: Vec<CachedCatalog> = {
            let state = lock_state(self);
            state
                .cache
                .catalogs
                .iter()
                .filter(|catalog| catalog.connection == CHATGPT_CONNECTION_ID)
                .cloned()
                .collect()
        };

        let records = match self.accounts.accounts(CancelToken::new()).await {
            Ok(records) => records,
            Err(failure) => match failure.class {
                FailureClass::Cancelled | FailureClass::Denied => {
                    return Err(SettingsError::Auth(failure));
                }
                FailureClass::Transient | FailureClass::Unavailable => {
                    return Ok(RefreshOutcome::Unchanged);
                }
            },
        };

        let existing_by_account: HashMap<String, CachedCatalog> = existing
            .into_iter()
            .filter_map(|catalog| catalog.account.clone().map(|account| (account, catalog)))
            .collect();

        let active: Vec<AccountRecord> = records
            .into_iter()
            .filter(|record| record.state == AccountState::SignedIn && record.plan_use)
            .collect();

        let mut built = Vec::new();
        for account in active {
            match self
                .discovery
                .models(&account.account_id, CancelToken::new())
                .await
            {
                Ok(models) => {
                    let mut unique = Vec::new();
                    for model in models {
                        if !model.is_empty() && !unique.contains(&model) {
                            unique.push(model);
                        }
                    }
                    if !unique.is_empty() {
                        built.push(CachedCatalog {
                            connection: CHATGPT_CONNECTION_ID.to_string(),
                            account: Some(account.account_id),
                            provider: OPENAI_PROVIDER.to_string(),
                            account_label: account.label,
                            available: true,
                            models: unique,
                        });
                    }
                }
                Err(failure) => match failure.class {
                    FailureClass::Cancelled => return Err(SettingsError::Auth(failure)),
                    FailureClass::Denied => {
                        // Expired/rejected credentials: drop this account's cache.
                    }
                    FailureClass::Transient | FailureClass::Unavailable => {
                        if let Some(previous) = existing_by_account.get(&account.account_id) {
                            built.push(previous.clone());
                        }
                    }
                },
            }
        }
        Ok(RefreshOutcome::Replace(built))
    }

    fn finish_refresh(
        &self,
        id: u64,
        start_generation: u64,
        outcome: Result<RefreshOutcome, SettingsError>,
    ) -> Result<(), SettingsError> {
        let mut state = lock_state(self);
        let ours = state
            .refresh
            .in_flight
            .as_ref()
            .is_some_and(|in_flight| in_flight.id == id);
        let current = state.refresh.generation == start_generation;
        let result = if !ours || !current {
            // A logout/account change invalidated this run; discard it.
            Ok(())
        } else {
            match outcome {
                Ok(RefreshOutcome::Unchanged) => Ok(()),
                Ok(RefreshOutcome::Replace(built)) => {
                    apply_chatgpt_catalogs(&self.cache_root, &mut state, built)
                }
                Err(error) => Err(error),
            }
        };
        if ours {
            state.refresh.in_flight = None;
        }
        result
    }
}

fn apply_chatgpt_catalogs(
    root: &Path,
    state: &mut SettingsState,
    built: Vec<CachedCatalog>,
) -> Result<(), SettingsError> {
    let old_cache = state.cache.clone();

    let mut catalogs: Vec<CachedCatalog> = state
        .cache
        .catalogs
        .iter()
        .filter(|catalog| catalog.connection != CHATGPT_CONNECTION_ID)
        .cloned()
        .collect();
    catalogs.extend(built.iter().cloned());
    state.cache.catalogs = catalogs;

    let result = persist_cache(root, &state.cache);
    if result.is_err() {
        state.cache = old_cache;
    }
    result
}

async fn wait_for_refresh(
    rx: &mut watch::Receiver<Option<Result<(), SettingsError>>>,
) -> Result<(), SettingsError> {
    loop {
        if let Some(result) = rx.borrow_and_update().clone() {
            return result;
        }
        if rx.changed().await.is_err() {
            return Err(SettingsError::Store(
                "background refresh ended unexpectedly".to_string(),
            ));
        }
    }
}

fn lock_state(inner: &Inner) -> MutexGuard<'_, SettingsState> {
    inner
        .state
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

fn bump_generation(state: &mut SettingsState) {
    state.refresh.generation = state.refresh.generation.wrapping_add(1);
    state.refresh.in_flight = None;
}

fn root_scope(store_root: &Path) -> String {
    let resolved = store_root
        .canonicalize()
        .unwrap_or_else(|_| absolute_fallback(store_root));
    resolved.to_string_lossy().into_owned()
}

fn absolute_fallback(path: &Path) -> PathBuf {
    let joined = if path.is_absolute() {
        path.to_path_buf()
    } else {
        std::env::current_dir()
            .map(|cwd| cwd.join(path))
            .unwrap_or_else(|_| path.to_path_buf())
    };
    normalize_lexically(&joined)
}

fn normalize_lexically(path: &Path) -> PathBuf {
    let mut normalized = PathBuf::new();
    for component in path.components() {
        match component {
            Component::CurDir => {}
            Component::ParentDir => {
                if normalized.file_name().is_some() {
                    normalized.pop();
                } else if !normalized.has_root() {
                    normalized.push(component.as_os_str());
                }
            }
            _ => normalized.push(component.as_os_str()),
        }
    }
    normalized
}

fn store_failure(message: &str, failure: AuthFailure) -> SettingsError {
    SettingsError::Store(format!("{message} ({})", failure.code))
}

fn load_settings(path: &Path) -> Result<PersistedSettings, SettingsError> {
    match fs::read(path) {
        Ok(bytes) => serde_json::from_slice(&bytes)
            .map_err(|_| SettingsError::Store("settings file is corrupt".to_string())),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(PersistedSettings::default()),
        Err(_) => Err(SettingsError::Io(
            "settings file could not be read".to_string(),
        )),
    }
}

fn load_cache(path: &Path) -> Result<ModelCache, SettingsError> {
    match fs::read(path) {
        Ok(bytes) => Ok(serde_json::from_slice(&bytes).unwrap_or_default()),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(ModelCache::default()),
        Err(_) => Err(SettingsError::Io(
            "model catalog cache could not be read".to_string(),
        )),
    }
}

fn invalidate_logout_scope(
    config_root: &Path,
    cache_root: &Path,
    state: &mut SettingsState,
    connection_id: &str,
    account: Option<&str>,
) -> Result<(), SettingsError> {
    bump_generation(state);
    state.cache.catalogs.retain(|catalog| {
        !(catalog.connection == connection_id && catalog.account.as_deref() == account)
    });
    if state
        .settings
        .default_model
        .as_ref()
        .is_some_and(|default| {
            default.connection == connection_id && default.account.as_deref() == account
        })
    {
        state.settings.default_model = None;
    }
    persist_state_after_invalidation(config_root, cache_root, state)
}

fn persist_state_after_invalidation(
    config_root: &Path,
    cache_root: &Path,
    state: &SettingsState,
) -> Result<(), SettingsError> {
    persist_cache(cache_root, &state.cache)?;
    persist_settings(config_root, &state.settings)
}

fn persist_settings(config_root: &Path, settings: &PersistedSettings) -> Result<(), SettingsError> {
    let bytes = serde_json::to_vec_pretty(settings)
        .map_err(|_| SettingsError::Store("settings could not be encoded".to_string()))?;
    create_root(config_root, "settings directory")?;
    write_private_atomic(&config_root.join(SETTINGS_FILE), &bytes)
        .map_err(|_| SettingsError::Io("settings file could not be written".to_string()))
}

fn persist_cache(cache_root: &Path, cache: &ModelCache) -> Result<(), SettingsError> {
    let bytes = serde_json::to_vec_pretty(cache).map_err(|_| {
        SettingsError::Store("model catalog cache could not be encoded".to_string())
    })?;
    create_root(cache_root, "cache directory")?;
    write_private_atomic(&cache_root.join(CATALOG_CACHE_FILE), &bytes)
        .map_err(|_| SettingsError::Io("model catalog cache could not be written".to_string()))
}

fn create_root(root: &Path, label: &str) -> Result<(), SettingsError> {
    fs::create_dir_all(root).map_err(|_| SettingsError::Io(format!("{label} could not be created")))
}

static TEMP_COUNTER: AtomicU64 = AtomicU64::new(0);

fn write_private_atomic(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let parent = path
        .parent()
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "path has no parent"))?;
    let file_name = path
        .file_name()
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "path has no file name"))?;
    let sequence = TEMP_COUNTER.fetch_add(1, Ordering::Relaxed);
    let temp = parent.join(format!(
        ".{}.{}.{}.tmp",
        file_name.to_string_lossy(),
        std::process::id(),
        sequence
    ));

    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut file = options.open(&temp)?;
    let write_result = (|| {
        file.write_all(bytes)?;
        file.sync_all()
    })();
    drop(file);
    if let Err(error) = write_result {
        let _ = fs::remove_file(&temp);
        return Err(error);
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&temp, fs::Permissions::from_mode(0o600))?;
    }
    if let Err(error) = fs::rename(&temp, path) {
        let _ = fs::remove_file(&temp);
        return Err(error);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::providers::auth::{FailureClass, FakeAccountSource, FakeModelDiscovery};
    use std::os::unix::fs::PermissionsExt;

    struct FakeSignOut {
        accounts: Mutex<Vec<String>>,
        failure: Option<AuthFailure>,
    }

    impl FakeSignOut {
        fn new() -> Arc<FakeSignOut> {
            Arc::new(FakeSignOut {
                accounts: Mutex::new(Vec::new()),
                failure: None,
            })
        }

        fn accounts(&self) -> Vec<String> {
            self.accounts.lock().unwrap().clone()
        }
    }

    impl AccountSignOut for FakeSignOut {
        fn sign_out<'a>(
            &'a self,
            account_id: &'a str,
            _cancel: CancelToken,
        ) -> crate::contracts::Pending<'a, Result<(), AuthFailure>> {
            Box::pin(async move {
                if let Some(failure) = &self.failure {
                    return Err(failure.clone());
                }
                self.accounts.lock().unwrap().push(account_id.to_string());
                Ok(())
            })
        }
    }

    struct HeldSignOut {
        accounts: Mutex<Vec<String>>,
        entered_tx: watch::Sender<bool>,
        entered_rx: watch::Receiver<bool>,
        release_tx: watch::Sender<bool>,
        release_rx: watch::Receiver<bool>,
    }

    impl HeldSignOut {
        fn new() -> Arc<HeldSignOut> {
            let (entered_tx, entered_rx) = watch::channel(false);
            let (release_tx, release_rx) = watch::channel(false);
            Arc::new(HeldSignOut {
                accounts: Mutex::new(Vec::new()),
                entered_tx,
                entered_rx,
                release_tx,
                release_rx,
            })
        }

        fn entered(&self) -> watch::Receiver<bool> {
            self.entered_rx.clone()
        }

        fn release(&self) {
            let _ = self.release_tx.send_replace(true);
        }
    }

    impl AccountSignOut for HeldSignOut {
        fn sign_out<'a>(
            &'a self,
            account_id: &'a str,
            _cancel: CancelToken,
        ) -> crate::contracts::Pending<'a, Result<(), AuthFailure>> {
            let entered_tx = self.entered_tx.clone();
            let mut release = self.release_rx.clone();
            Box::pin(async move {
                let _ = entered_tx.send_replace(true);
                loop {
                    if *release.borrow() {
                        break;
                    }
                    if release.changed().await.is_err() {
                        break;
                    }
                }
                self.accounts.lock().unwrap().push(account_id.to_string());
                Ok(())
            })
        }
    }

    struct GatedDiscovery {
        models: Vec<String>,
        calls: Arc<std::sync::atomic::AtomicUsize>,
        entered_tx: watch::Sender<bool>,
        entered_rx: watch::Receiver<bool>,
        release_tx: watch::Sender<bool>,
        release_rx: watch::Receiver<bool>,
    }

    impl GatedDiscovery {
        fn new(models: Vec<String>) -> GatedDiscovery {
            let (entered_tx, entered_rx) = watch::channel(false);
            let (release_tx, release_rx) = watch::channel(false);
            GatedDiscovery {
                models,
                calls: Arc::new(std::sync::atomic::AtomicUsize::new(0)),
                entered_tx,
                entered_rx,
                release_tx,
                release_rx,
            }
        }

        fn calls(&self) -> usize {
            self.calls.load(std::sync::atomic::Ordering::SeqCst)
        }

        fn entered(&self) -> watch::Receiver<bool> {
            self.entered_rx.clone()
        }

        fn release(&self) {
            let _ = self.release_tx.send_replace(true);
        }
    }

    impl ModelDiscovery for GatedDiscovery {
        fn models<'a>(
            &'a self,
            _account_id: &'a str,
            _cancel: CancelToken,
        ) -> crate::contracts::Pending<'a, Result<Vec<String>, AuthFailure>> {
            self.calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            let _ = self.entered_tx.send_replace(true);
            let mut release = self.release_rx.clone();
            let models = self.models.clone();
            Box::pin(async move {
                loop {
                    if *release.borrow() {
                        return Ok(models);
                    }
                    if release.changed().await.is_err() {
                        return Ok(models);
                    }
                }
            })
        }
    }

    fn env_map(entries: &[(&str, &str)]) -> EnvLookup {
        let entries: HashMap<String, String> = entries
            .iter()
            .map(|(name, value)| ((*name).to_string(), (*value).to_string()))
            .collect();
        Arc::new(move |name| entries.get(name).cloned())
    }

    fn account(id: &str, label: &str, state: AccountState, plan_use: bool) -> AccountRecord {
        let mut record = AccountRecord::new(id, state, plan_use);
        record.label = Some(label.to_string());
        record
    }

    fn open_for_test(
        root: &Path,
        accounts: Arc<FakeAccountSource>,
        discovery: Arc<dyn ModelDiscovery>,
        sign_out: Arc<dyn AccountSignOut>,
        env: EnvLookup,
    ) -> ProviderSettings {
        ProviderSettings::open_with(root.to_path_buf(), accounts, discovery, sign_out, env).unwrap()
    }

    fn open_for_test_roots(
        config_root: &Path,
        data_root: &Path,
        cache_root: &Path,
        accounts: Arc<FakeAccountSource>,
        discovery: Arc<dyn ModelDiscovery>,
        sign_out: Arc<dyn AccountSignOut>,
        env: EnvLookup,
    ) -> ProviderSettings {
        ProviderSettings::open_with_roots(
            config_root.to_path_buf(),
            data_root.to_path_buf(),
            cache_root.to_path_buf(),
            accounts,
            discovery,
            sign_out,
            Arc::default(),
            env,
        )
        .unwrap()
    }

    #[tokio::test]
    async fn split_roots_isolate_settings_cache_and_private_credentials() {
        let temp = tempfile::tempdir().unwrap();
        let config = temp.path().join("config/mote");
        let data = temp.path().join("data/mote");
        let cache = temp.path().join("cache/mote");
        fs::create_dir_all(&config).unwrap();
        fs::create_dir_all(data.parent().unwrap()).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&config, fs::Permissions::from_mode(0o755)).unwrap();
        }
        let accounts = || {
            Arc::new(FakeAccountSource::new(vec![account(
                "acct-a",
                "Work",
                AccountState::SignedIn,
                true,
            )]))
        };
        let discovery = || {
            Arc::new(FakeModelDiscovery::new().with_models("acct-a", vec!["gpt-split".to_string()]))
        };
        let settings = open_for_test_roots(
            &config,
            &data,
            &cache,
            accounts(),
            discovery(),
            FakeSignOut::new(),
            env_map(&[]),
        );
        assert!(!cache.exists(), "cache is created only when written");
        assert!(data.is_dir());
        assert!(data.join(CREDENTIAL_DIR).is_dir());
        assert!(!config.join(SETTINGS_FILE).exists());

        let model = ModelKey::new(
            CHATGPT_CONNECTION_ID,
            Some("acct-a".to_string()),
            "gpt-split",
        );
        settings.save_default(Some(&model)).unwrap();
        assert!(config.join(SETTINGS_FILE).is_file());
        assert!(!data.join(SETTINGS_FILE).exists());
        assert!(!cache.join(SETTINGS_FILE).exists());

        settings
            .save_key(OPENCODE_GO_CONNECTION_ID, "sk-split-private")
            .unwrap();
        let key_file = data.join(CREDENTIAL_DIR).join(OPENCODE_GO_CONNECTION_ID);
        assert!(key_file.is_file());
        assert!(!config.join(CREDENTIAL_DIR).exists());
        assert!(!cache.join(CREDENTIAL_DIR).exists());

        settings.refresh().await.unwrap();
        assert!(cache.join(CATALOG_CACHE_FILE).is_file());
        assert!(!config.join(CATALOG_CACHE_FILE).exists());
        assert!(!data.join(CATALOG_CACHE_FILE).exists());

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = |path: &Path| fs::metadata(path).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode(&config.join(SETTINGS_FILE)), 0o600);
            assert_eq!(mode(&cache.join(CATALOG_CACHE_FILE)), 0o600);
            assert_eq!(mode(&data.join(CREDENTIAL_DIR)), 0o700);
            assert_eq!(mode(&key_file), 0o600);
        }

        let mut persisted = Vec::new();
        read_all_files(&config, &mut persisted);
        read_all_files(&cache, &mut persisted);
        assert!(
            persisted
                .iter()
                .all(|(_, bytes)| !String::from_utf8_lossy(bytes).contains("sk-split-private"))
        );

        let reopened = open_for_test_roots(
            &config,
            &data,
            &cache,
            accounts(),
            discovery(),
            FakeSignOut::new(),
            env_map(&[]),
        );
        assert_eq!(reopened.default_model(), Some(model));
        assert_eq!(reopened.models().len(), 1);
        assert_eq!(
            reopened.key(OPENCODE_GO_CONNECTION_ID).unwrap().as_deref(),
            Some("sk-split-private")
        );
    }

    fn read_all_files(path: &Path, out: &mut Vec<(PathBuf, Vec<u8>)>) {
        if path.is_dir() {
            for entry in fs::read_dir(path).unwrap() {
                read_all_files(&entry.unwrap().path(), out);
            }
        } else {
            out.push((path.to_path_buf(), fs::read(path).unwrap()));
        }
    }

    #[test]
    fn restart_restores_preferences_sessions_catalog_and_keys_without_secrets_in_settings() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("store");
        let accounts = Arc::new(FakeAccountSource::new(vec![account(
            "acct-a",
            "Work",
            AccountState::SignedIn,
            true,
        )]));
        let discovery = Arc::new(FakeModelDiscovery::new().with_models(
            "acct-a",
            vec!["gpt-shared".to_string(), "gpt-a".to_string()],
        ));
        let sign_out = FakeSignOut::new();
        let settings = open_for_test(&root, accounts, discovery, sign_out, env_map(&[]));

        tokio::runtime::Runtime::new().unwrap().block_on(async {
            settings.refresh().await.unwrap();
        });
        let entries = settings.models();
        assert_eq!(entries.len(), 2);
        assert!(entries.iter().all(|entry| entry.provider == OPENAI_PROVIDER
            && entry.available
            && entry.account_label.as_deref() == Some("Work")));

        let key = ModelKey::new(
            CHATGPT_CONNECTION_ID,
            Some("acct-a".to_string()),
            "gpt-shared",
        );
        let other = ModelKey::new(CHATGPT_CONNECTION_ID, Some("acct-a".to_string()), "gpt-a");
        settings.save_default(Some(&key)).unwrap();
        settings
            .save_preferred(&[other.clone(), key.clone()])
            .unwrap();
        settings
            .save_key(OPENCODE_GO_CONNECTION_ID, "sk-secret-restart")
            .unwrap();

        // Reopen without refreshing: local preferences/cache/key are available.
        let reopened = open_for_test(
            &root,
            Arc::new(FakeAccountSource::new(vec![account(
                "acct-a",
                "Work",
                AccountState::SignedIn,
                true,
            )])),
            Arc::new(FakeModelDiscovery::new()),
            FakeSignOut::new(),
            env_map(&[]),
        );
        assert_eq!(reopened.default_model(), Some(key.clone()));
        assert_eq!(reopened.models(), settings.models());
        assert_eq!(reopened.preferred(), vec![other.clone(), key.clone()]);
        assert_eq!(
            reopened.key(OPENCODE_GO_CONNECTION_ID).unwrap().as_deref(),
            Some("sk-secret-restart")
        );

        let settings_bytes = fs::read(root.join(SETTINGS_FILE)).unwrap();
        let cache_bytes = fs::read(root.join(CATALOG_CACHE_FILE)).unwrap();
        for bytes in [settings_bytes, cache_bytes] {
            assert!(!String::from_utf8_lossy(&bytes).contains("sk-secret-restart"));
        }
        let credential_file = root.join(CREDENTIAL_DIR).join(OPENCODE_GO_CONNECTION_ID);
        assert_eq!(
            fs::metadata(&credential_file).unwrap().permissions().mode() & 0o777,
            0o600
        );
        assert_eq!(
            fs::metadata(root.join(CREDENTIAL_DIR))
                .unwrap()
                .permissions()
                .mode()
                & 0o777,
            0o700
        );
        let mut files = Vec::new();
        read_all_files(&root, &mut files);
        assert!(
            files
                .iter()
                .any(|(path, _)| path == &root.join(SETTINGS_FILE))
        );
        assert!(
            files
                .iter()
                .any(|(path, _)| path == &root.join(CATALOG_CACHE_FILE))
        );
        assert!(files.iter().any(|(path, _)| path == &credential_file));
        for (path, bytes) in &files {
            if path != &credential_file {
                assert!(!String::from_utf8_lossy(bytes).contains("sk-secret-restart"));
            }
        }
    }

    #[test]
    fn legacy_session_preferences_are_scoped_and_cleanup_only_removes_confirmed_match() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("store");
        let root_a = temp.path().join("workspace-a");
        let root_b = temp.path().join("workspace-b");
        fs::create_dir_all(&root_a).unwrap();
        fs::create_dir_all(&root_b).unwrap();
        let key_a = ModelKey::new(CHATGPT_CONNECTION_ID, None, "model-a");
        let key_b = ModelKey::new(CHATGPT_CONNECTION_ID, None, "model-b");
        let settings_path = root.join(SETTINGS_FILE);
        let legacy = serde_json::json!({"sessions": [
            {"store_root": root_scope(&root_a), "session_id": "same-id", "model": key_a},
            {"store_root": root_scope(&root_b), "session_id": "same-id", "model": key_b},
            {"store_root": root_scope(&root_a), "session_id": "../opaque/not-a-path", "model": key_b}
        ]});
        let _initial = open_for_test(
            &root,
            Arc::new(FakeAccountSource::new(vec![])),
            Arc::new(FakeModelDiscovery::new()),
            FakeSignOut::new(),
            env_map(&[]),
        );
        fs::write(&settings_path, serde_json::to_vec(&legacy).unwrap()).unwrap();
        let settings = open_for_test(
            &root,
            Arc::new(FakeAccountSource::new(vec![])),
            Arc::new(FakeModelDiscovery::new()),
            FakeSignOut::new(),
            env_map(&[]),
        );

        assert_eq!(settings.session_model(&root_a, "same-id"), Some(key_a));
        assert_eq!(
            settings.session_model(&root_b, "same-id"),
            Some(key_b.clone())
        );
        assert_eq!(
            settings.session_model(&root_a, "../opaque/not-a-path"),
            Some(key_b)
        );
        settings
            .clear_legacy_session_model(&root_a, "same-id")
            .unwrap();
        let reopened = open_for_test(
            &root,
            Arc::new(FakeAccountSource::new(vec![])),
            Arc::new(FakeModelDiscovery::new()),
            FakeSignOut::new(),
            env_map(&[]),
        );
        assert_eq!(reopened.session_model(&root_a, "same-id"), None);
        assert_eq!(
            reopened.session_model(&root_b, "same-id"),
            Some(ModelKey::new(CHATGPT_CONNECTION_ID, None, "model-b"))
        );
        assert_eq!(
            reopened.session_model(&root_a, "../opaque/not-a-path"),
            Some(ModelKey::new(CHATGPT_CONNECTION_ID, None, "model-b"))
        );
        assert!(!root.join("../opaque").exists());
    }

    #[test]
    fn environment_keys_win_logout_preserves_them_and_private_keys_are_removed() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("store");
        let settings = open_for_test(
            &root,
            Arc::new(FakeAccountSource::new(vec![])),
            Arc::new(FakeModelDiscovery::new()),
            FakeSignOut::new(),
            env_map(&[
                (OPENAI_API_KEY_ENV, "env-openai"),
                (ANTHROPIC_API_KEY_ENV, "   "),
                (OPENCODE_GO_API_KEY_ENV, "env-opencode"),
            ]),
        );
        assert!(settings.has_env_key(API_KEY_CONNECTION_ID));
        assert!(!settings.has_env_key(ANTHROPIC_CONNECTION_ID));
        assert!(settings.has_env_key(OPENCODE_GO_CONNECTION_ID));

        settings
            .save_key(API_KEY_CONNECTION_ID, "stored-openai")
            .unwrap();
        assert_eq!(
            settings.key(API_KEY_CONNECTION_ID).unwrap().as_deref(),
            Some("env-openai")
        );
        settings
            .save_key(ANTHROPIC_CONNECTION_ID, "sk-ant-private")
            .unwrap();
        assert_eq!(
            settings.key(ANTHROPIC_CONNECTION_ID).unwrap().as_deref(),
            Some("sk-ant-private")
        );

        let api_key = ModelKey::new(API_KEY_CONNECTION_ID, None, "gpt-4o");
        settings.save_default(Some(&api_key)).unwrap();
        let runtime = tokio::runtime::Runtime::new().unwrap();
        let outcome = runtime
            .block_on(settings.logout(OPENCODE_GO_CONNECTION_ID, None))
            .unwrap();
        assert!(outcome.environment_key_present);
        assert_eq!(
            settings.key(OPENCODE_GO_CONNECTION_ID).unwrap().as_deref(),
            Some("env-opencode")
        );

        let outcome = runtime
            .block_on(settings.logout(API_KEY_CONNECTION_ID, None))
            .unwrap();
        assert!(outcome.environment_key_present);
        assert_eq!(settings.default_model(), None);
        assert_eq!(
            settings.key(API_KEY_CONNECTION_ID).unwrap().as_deref(),
            Some("env-openai")
        );

        let outcome = runtime
            .block_on(settings.logout(ANTHROPIC_CONNECTION_ID, None))
            .unwrap();
        assert!(!outcome.environment_key_present);
        assert_eq!(settings.key(ANTHROPIC_CONNECTION_ID).unwrap(), None);

        // A new environment without the variables sees the stored keys gone.
        let reopened = open_for_test(
            &root,
            Arc::new(FakeAccountSource::new(vec![])),
            Arc::new(FakeModelDiscovery::new()),
            FakeSignOut::new(),
            env_map(&[]),
        );
        assert_eq!(reopened.key(OPENCODE_GO_CONNECTION_ID).unwrap(), None);
        assert_eq!(reopened.key(API_KEY_CONNECTION_ID).unwrap(), None);
        assert_eq!(reopened.key(ANTHROPIC_CONNECTION_ID).unwrap(), None);
        for file in [SETTINGS_FILE, CATALOG_CACHE_FILE] {
            let bytes = fs::read(root.join(file)).unwrap();
            let text = String::from_utf8_lossy(&bytes);
            assert!(!text.contains("env-openai"));
            assert!(!text.contains("env-opencode"));
            assert!(!text.contains("sk-ant-private"));
        }
    }

    #[test]
    fn expired_credentials_drop_catalog_while_default_survives_restart() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("store");
        let key = ModelKey::new(CHATGPT_CONNECTION_ID, Some("acct-a".to_string()), "gpt-a");
        let settings = open_for_test(
            &root,
            Arc::new(FakeAccountSource::new(vec![account(
                "acct-a",
                "Work",
                AccountState::SignedIn,
                true,
            )])),
            Arc::new(FakeModelDiscovery::new().with_models("acct-a", vec!["gpt-a".to_string()])),
            FakeSignOut::new(),
            env_map(&[]),
        );
        let runtime = tokio::runtime::Runtime::new().unwrap();
        runtime.block_on(settings.refresh()).unwrap();
        settings.save_default(Some(&key)).unwrap();
        assert_eq!(settings.models().len(), 1);

        // Offline refresh: transient discovery failure preserves cached metadata.
        let offline = open_for_test(
            &root,
            Arc::new(FakeAccountSource::new(vec![account(
                "acct-a",
                "Work",
                AccountState::SignedIn,
                true,
            )])),
            Arc::new(FakeModelDiscovery::new().failing(AuthFailure::transient(
                "offline",
                "authentication service is temporarily unavailable",
            ))),
            FakeSignOut::new(),
            env_map(&[]),
        );
        runtime.block_on(offline.refresh()).unwrap();
        assert_eq!(offline.models().len(), 1);
        assert_eq!(offline.default_model(), Some(key.clone()));

        // Expired access: discovery denial removes the account's catalog,
        // but only explicit logout clears the chosen default.
        let denied = open_for_test(
            &root,
            Arc::new(FakeAccountSource::new(vec![account(
                "acct-a",
                "Work",
                AccountState::SignedIn,
                true,
            )])),
            Arc::new(FakeModelDiscovery::new().failing(AuthFailure::denied(
                "sign_in_required",
                "ChatGPT sign-in is required again",
            ))),
            FakeSignOut::new(),
            env_map(&[]),
        );
        runtime.block_on(denied.refresh()).unwrap();
        assert!(denied.models().is_empty());
        assert_eq!(denied.default_model(), Some(key.clone()));

        // An account already marked sign-in-required is not discovered at all.
        let signed_out = open_for_test(
            &root,
            Arc::new(FakeAccountSource::new(vec![account(
                "acct-a",
                "Work",
                AccountState::SignInRequired,
                true,
            )])),
            Arc::new(
                FakeModelDiscovery::new().with_models("acct-a", vec!["stale-model".to_string()]),
            ),
            FakeSignOut::new(),
            env_map(&[]),
        );
        runtime.block_on(signed_out.refresh()).unwrap();
        assert!(signed_out.models().is_empty());
        assert_eq!(signed_out.default_model(), Some(key.clone()));

        let restarted = open_for_test(
            &root,
            Arc::new(FakeAccountSource::new(vec![])),
            Arc::new(FakeModelDiscovery::new()),
            FakeSignOut::new(),
            env_map(&[]),
        );
        assert!(restarted.models().is_empty());
        assert_eq!(restarted.default_model(), Some(key));
    }

    #[test]
    fn corrupt_cache_recovers_empty_and_refresh_rewrites_it() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("store");
        let key = ModelKey::new(CHATGPT_CONNECTION_ID, Some("acct-a".to_string()), "gpt-a");
        let first = open_for_test(
            &root,
            Arc::new(FakeAccountSource::new(vec![account(
                "acct-a",
                "Work",
                AccountState::SignedIn,
                true,
            )])),
            Arc::new(FakeModelDiscovery::new().with_models("acct-a", vec!["gpt-a".to_string()])),
            FakeSignOut::new(),
            env_map(&[]),
        );
        let runtime = tokio::runtime::Runtime::new().unwrap();
        runtime.block_on(first.refresh()).unwrap();
        first.save_default(Some(&key)).unwrap();

        fs::write(root.join(CATALOG_CACHE_FILE), b"{not-json").unwrap();
        let recovered = open_for_test(
            &root,
            Arc::new(FakeAccountSource::new(vec![account(
                "acct-a",
                "Work",
                AccountState::SignedIn,
                true,
            )])),
            Arc::new(FakeModelDiscovery::new().with_models("acct-a", vec!["gpt-new".to_string()])),
            FakeSignOut::new(),
            env_map(&[]),
        );
        assert!(recovered.models().is_empty());
        assert_eq!(recovered.default_model(), Some(key.clone()));
        runtime.block_on(recovered.refresh()).unwrap();
        assert_eq!(recovered.models().len(), 1);
        assert_eq!(recovered.models()[0].key.model, "gpt-new");
        assert_eq!(recovered.default_model(), Some(key.clone()));

        let restarted = open_for_test(
            &root,
            Arc::new(FakeAccountSource::new(vec![])),
            Arc::new(FakeModelDiscovery::new()),
            FakeSignOut::new(),
            env_map(&[]),
        );
        assert_eq!(restarted.models()[0].key.model, "gpt-new");
        assert_eq!(restarted.default_model(), Some(key));

        let rewritten: ModelCache =
            serde_json::from_slice(&fs::read(root.join(CATALOG_CACHE_FILE)).unwrap()).unwrap();
        assert_eq!(rewritten.catalogs[0].models, vec!["gpt-new".to_string()]);
    }

    #[tokio::test]
    async fn two_accounts_offering_same_model_stay_distinct_and_logout_removes_only_one() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("store");
        let accounts = Arc::new(FakeAccountSource::new(vec![
            account("acct-a", "Personal", AccountState::SignedIn, true),
            account("acct-b", "Work", AccountState::SignedIn, true),
        ]));
        let discovery = Arc::new(
            FakeModelDiscovery::new()
                .with_models("acct-a", vec!["gpt-shared".to_string()])
                .with_models("acct-b", vec!["gpt-shared".to_string()]),
        );
        let sign_out = FakeSignOut::new();
        let settings = open_for_test(&root, accounts, discovery, sign_out.clone(), env_map(&[]));
        settings.refresh().await.unwrap();
        let models = settings.models();
        assert_eq!(models.len(), 2);
        let key_a = ModelKey::new(
            CHATGPT_CONNECTION_ID,
            Some("acct-a".to_string()),
            "gpt-shared",
        );
        let key_b = ModelKey::new(
            CHATGPT_CONNECTION_ID,
            Some("acct-b".to_string()),
            "gpt-shared",
        );
        assert!(
            models
                .iter()
                .any(|entry| entry.key == key_a
                    && entry.account_label.as_deref() == Some("Personal"))
        );
        assert!(
            models
                .iter()
                .any(|entry| entry.key == key_b && entry.account_label.as_deref() == Some("Work"))
        );
        settings.save_default(Some(&key_a)).unwrap();

        // Ambiguous account-less logout is rejected without signing out anything.
        let error = settings
            .logout(CHATGPT_CONNECTION_ID, None)
            .await
            .unwrap_err();
        assert!(matches!(
            error,
            SettingsError::Auth(AuthFailure {
                class: FailureClass::Denied,
                ref code,
                ..
            }) if code == "account_selection_required"
        ));
        assert!(sign_out.accounts().is_empty());

        let outcome = settings
            .logout(CHATGPT_CONNECTION_ID, Some("acct-a"))
            .await
            .unwrap();
        assert_eq!(outcome.connection, CHATGPT_CONNECTION_ID);
        assert_eq!(outcome.account.as_deref(), Some("acct-a"));
        assert_eq!(sign_out.accounts(), vec!["acct-a".to_string()]);
        assert_eq!(settings.default_model(), None);
        let remaining = settings.models();
        assert_eq!(remaining.len(), 1);
        assert_eq!(remaining[0].key, key_b);
        let cache_bytes = fs::read_to_string(root.join(CATALOG_CACHE_FILE)).unwrap();
        assert!(!cache_bytes.contains("acct-a"));

        // A new process still sees only acct-b's cached catalog.
        let reopened = open_for_test(
            &root,
            Arc::new(FakeAccountSource::new(vec![account(
                "acct-b",
                "Work",
                AccountState::SignedIn,
                true,
            )])),
            Arc::new(FakeModelDiscovery::new()),
            FakeSignOut::new(),
            env_map(&[]),
        );
        assert_eq!(reopened.models().len(), 1);
        assert_eq!(reopened.models()[0].key, key_b);
    }

    #[tokio::test]
    async fn logout_without_account_uses_the_single_signed_in_account() {
        let temp = tempfile::tempdir().unwrap();
        let settings = open_for_test(
            &temp.path().join("store"),
            Arc::new(FakeAccountSource::new(vec![
                account("acct-a", "A", AccountState::SignedIn, true),
                account("acct-b", "B", AccountState::SignedOut, false),
            ])),
            Arc::new(FakeModelDiscovery::new()),
            FakeSignOut::new(),
            env_map(&[]),
        );
        let outcome = settings.logout(CHATGPT_CONNECTION_ID, None).await.unwrap();
        assert_eq!(outcome.account.as_deref(), Some("acct-a"));

        let signed_out = open_for_test(
            &temp.path().join("signed-out-store"),
            Arc::new(FakeAccountSource::new(vec![account(
                "acct-a",
                "A",
                AccountState::SignedOut,
                false,
            )])),
            Arc::new(FakeModelDiscovery::new()),
            FakeSignOut::new(),
            env_map(&[]),
        );
        let error = signed_out
            .logout(CHATGPT_CONNECTION_ID, None)
            .await
            .unwrap_err();
        assert!(matches!(
            error,
            SettingsError::Auth(AuthFailure {
                class: FailureClass::Unavailable,
                ..
            })
        ));
    }

    #[tokio::test]
    async fn concurrent_refreshes_coalesce_onto_one_discovery_call() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("store");
        let discovery = Arc::new(GatedDiscovery::new(vec!["gpt-a".to_string()]));
        let settings = Arc::new(open_for_test(
            &root,
            Arc::new(FakeAccountSource::new(vec![account(
                "acct-a",
                "Work",
                AccountState::SignedIn,
                true,
            )])),
            discovery.clone(),
            FakeSignOut::new(),
            env_map(&[]),
        ));

        let first = settings.refresh_in_background();
        let mut entered = discovery.entered();
        let mut spins = 0;
        while !*entered.borrow_and_update() {
            entered.changed().await.unwrap();
            spins += 1;
            assert!(spins < 10_000, "refresh never entered discovery");
        }
        let second = settings.refresh_in_background();
        tokio::task::yield_now().await;
        assert_eq!(discovery.calls(), 1);
        discovery.release();
        first.await.unwrap().unwrap();
        second.await.unwrap().unwrap();
        assert_eq!(discovery.calls(), 1);
        assert_eq!(settings.models().len(), 1);
    }

    #[tokio::test]
    async fn logout_during_refresh_discards_stale_catalog_result() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("store");
        let discovery = Arc::new(GatedDiscovery::new(vec!["gpt-stale".to_string()]));
        let sign_out = FakeSignOut::new();
        let settings = Arc::new(open_for_test(
            &root,
            Arc::new(FakeAccountSource::new(vec![account(
                "acct-a",
                "Work",
                AccountState::SignedIn,
                true,
            )])),
            discovery.clone(),
            sign_out,
            env_map(&[]),
        ));

        let refreshing = settings.refresh_in_background();
        let mut entered = discovery.entered();
        let mut spins = 0;
        while !*entered.borrow_and_update() {
            entered.changed().await.unwrap();
            spins += 1;
            assert!(spins < 10_000, "refresh never entered discovery");
        }

        let outcome = settings
            .logout(CHATGPT_CONNECTION_ID, Some("acct-a"))
            .await
            .unwrap();
        assert_eq!(outcome.account.as_deref(), Some("acct-a"));
        assert!(settings.models().is_empty());

        discovery.release();
        refreshing.await.unwrap().unwrap();
        assert!(settings.models().is_empty());
        let cache_bytes = fs::read_to_string(root.join(CATALOG_CACHE_FILE)).unwrap();
        assert!(!cache_bytes.contains("gpt-stale"));
        assert!(!cache_bytes.contains("acct-a"));

        let reopened = open_for_test(
            &root,
            Arc::new(FakeAccountSource::new(vec![])),
            Arc::new(FakeModelDiscovery::new()),
            FakeSignOut::new(),
            env_map(&[]),
        );
        assert!(reopened.models().is_empty());
    }

    #[tokio::test]
    async fn refresh_completing_before_held_signout_is_discarded_by_logout() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("store");
        let sign_out = HeldSignOut::new();
        let settings = Arc::new(open_for_test(
            &root,
            Arc::new(FakeAccountSource::new(vec![account(
                "acct-a",
                "Work",
                AccountState::SignedIn,
                true,
            )])),
            Arc::new(FakeModelDiscovery::new().with_models("acct-a", vec!["gpt-race".to_string()])),
            sign_out.clone(),
            env_map(&[]),
        ));

        let logging_out = {
            let settings = settings.clone();
            tokio::spawn(
                async move { settings.logout(CHATGPT_CONNECTION_ID, Some("acct-a")).await },
            )
        };
        let mut entered = sign_out.entered();
        let mut spins = 0;
        while !*entered.borrow_and_update() {
            entered.changed().await.unwrap();
            spins += 1;
            assert!(spins < 10_000, "sign-out never started");
        }

        // The refresh starts while sign-out is held and finishes before it.
        let refreshing = settings.refresh_in_background();
        refreshing.await.unwrap().unwrap();
        assert_eq!(settings.models().len(), 1);
        assert_eq!(settings.models()[0].key.model, "gpt-race");

        sign_out.release();
        let outcome = logging_out.await.unwrap().unwrap();
        assert_eq!(outcome.account.as_deref(), Some("acct-a"));
        assert!(settings.models().is_empty());
        let cache_bytes = fs::read_to_string(root.join(CATALOG_CACHE_FILE)).unwrap();
        assert!(!cache_bytes.contains("gpt-race"));
        assert!(!cache_bytes.contains("acct-a"));
    }

    #[tokio::test]
    async fn refresh_started_during_held_signout_is_discarded_after_logout() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("store");
        let discovery = Arc::new(GatedDiscovery::new(vec!["gpt-race".to_string()]));
        let sign_out = HeldSignOut::new();
        let settings = Arc::new(open_for_test(
            &root,
            Arc::new(FakeAccountSource::new(vec![account(
                "acct-a",
                "Work",
                AccountState::SignedIn,
                true,
            )])),
            discovery.clone(),
            sign_out.clone(),
            env_map(&[]),
        ));

        let logging_out = {
            let settings = settings.clone();
            tokio::spawn(
                async move { settings.logout(CHATGPT_CONNECTION_ID, Some("acct-a")).await },
            )
        };
        let mut entered = sign_out.entered();
        let mut spins = 0;
        while !*entered.borrow_and_update() {
            entered.changed().await.unwrap();
            spins += 1;
            assert!(spins < 10_000, "sign-out never started");
        }

        // This refresh starts during the held sign-out and is still running
        // when sign-out completes.
        let refreshing = settings.refresh_in_background();
        let mut discovered = discovery.entered();
        spins = 0;
        while !*discovered.borrow_and_update() {
            discovered.changed().await.unwrap();
            spins += 1;
            assert!(spins < 10_000, "refresh never entered discovery");
        }
        assert_eq!(discovery.calls(), 1);

        sign_out.release();
        let outcome = logging_out.await.unwrap().unwrap();
        assert_eq!(outcome.account.as_deref(), Some("acct-a"));
        assert!(settings.models().is_empty());

        discovery.release();
        refreshing.await.unwrap().unwrap();
        assert!(settings.models().is_empty());
        let cache_bytes = fs::read_to_string(root.join(CATALOG_CACHE_FILE)).unwrap();
        assert!(!cache_bytes.contains("gpt-race"));
        assert!(!cache_bytes.contains("acct-a"));
    }

    #[test]
    fn failed_preference_writes_leave_in_memory_state_unchanged() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("store");
        let settings = open_for_test(
            &root,
            Arc::new(FakeAccountSource::new(vec![])),
            Arc::new(FakeModelDiscovery::new()),
            FakeSignOut::new(),
            env_map(&[]),
        );
        let key_a = ModelKey::new(CHATGPT_CONNECTION_ID, None, "model-a");
        let key_b = ModelKey::new(CHATGPT_CONNECTION_ID, None, "model-b");
        settings.save_default(Some(&key_a)).unwrap();
        settings.save_preferred(&[key_a.clone()]).unwrap();
        // Make the settings target unusable so each persistence fails.
        fs::remove_file(root.join(SETTINGS_FILE)).unwrap();
        fs::create_dir(root.join(SETTINGS_FILE)).unwrap();

        assert!(matches!(
            settings.save_default(Some(&key_b)),
            Err(SettingsError::Io(_))
        ));
        assert_eq!(settings.default_model(), Some(key_a.clone()));
        assert!(matches!(
            settings.save_default(None),
            Err(SettingsError::Io(_))
        ));
        assert_eq!(settings.default_model(), Some(key_a.clone()));

        assert!(matches!(
            settings.save_preferred(&[key_b.clone()]),
            Err(SettingsError::Io(_))
        ));
        assert_eq!(settings.preferred(), vec![key_a.clone()]);
    }
}
