//! Authentication and credential sources (Phase 4C).
//!
//! Two credential routes, never interchangeable:
//!
//! - **API key** ([`ApiKeyCredentialSource`]): a lookup the host
//!   supplies explicitly. The lookup runs only when the requested
//!   connection is exactly this source's connection; there is no
//!   ambient environment fallback.
//! - **ChatGPT subscription** ([`ChatGptCredentialSource`]): account
//!   selection over injected account/refresh/discovery seams. The
//!   production implementation ([`SiwcCredentialSource`] over
//!   [`SiwcBackend`]) drives `siwc` 0.1.0 (`PrivateFiles` store, `Https`
//!   transport): browser registration for new accounts, the persisted
//!   returning account for later sign-ins, plan-permission checks
//!   separate from identity, serialized refresh (siwc serializes per
//!   account across processes; the source adds an in-process lock),
//!   and per-account model discovery. All blocking work runs off the
//!   async runtime (siwc async wrappers / background threads).
//!
//! Failures are typed: access denial (provider rejected the credential,
//! the user declined, plan use was not granted, the account is
//! ambiguous) is [`FailureClass::Denied`]; a later attempt may succeed
//! is [`FailureClass::Transient`]; nothing stored is
//! [`FailureClass::Unavailable`]. Provider text is never copied into a
//! failure message — only the sanitized provider code and a static
//! message — so secrets cannot reach diagnostics, history, or Luau.

use std::collections::HashMap;
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use crate::contracts::{CancelToken, Pending};

use siwc::store::{EntryName, Store as _};

use super::{AuthError, ConnectionKind, Credential, CredentialSource};

// ---------------------------------------------------------------------------
// Typed failures.
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FailureClass {
    /// The provider/user rejected this credential. Retrying unchanged
    /// will not help; the user must act (sign in, grant plan use,
    /// pick an account).
    Denied,
    /// Registry/network/store temporarily unavailable. A later attempt
    /// on the same connection may succeed.
    Transient,
    /// No credential/account is stored for this route.
    Unavailable,
    Cancelled,
}

/// A classified auth failure without a connection id attached yet
/// (internal seams); [`AuthFailure::into_auth_error`] stamps it.
#[derive(Clone, Debug, PartialEq)]
pub struct AuthFailure {
    pub class: FailureClass,
    pub code: String,
    pub message: String,
}

impl AuthFailure {
    pub fn denied(code: impl Into<String>, message: impl Into<String>) -> AuthFailure {
        AuthFailure {
            class: FailureClass::Denied,
            code: code.into(),
            message: message.into(),
        }
    }

    pub fn transient(code: impl Into<String>, message: impl Into<String>) -> AuthFailure {
        AuthFailure {
            class: FailureClass::Transient,
            code: code.into(),
            message: message.into(),
        }
    }

    pub fn unavailable(code: impl Into<String>, message: impl Into<String>) -> AuthFailure {
        AuthFailure {
            class: FailureClass::Unavailable,
            code: code.into(),
            message: message.into(),
        }
    }

    pub fn cancelled() -> AuthFailure {
        AuthFailure {
            class: FailureClass::Cancelled,
            code: "cancelled".to_string(),
            message: "authentication was cancelled".to_string(),
        }
    }

    pub fn into_auth_error(self, connection_id: &str) -> AuthError {
        match self.class {
            FailureClass::Denied => AuthError::Denied {
                connection_id: connection_id.to_string(),
                code: self.code,
                message: self.message,
            },
            FailureClass::Transient => AuthError::Transient {
                connection_id: connection_id.to_string(),
                code: self.code,
                message: self.message,
            },
            FailureClass::Unavailable => AuthError::Unavailable {
                connection_id: connection_id.to_string(),
            },
            FailureClass::Cancelled => AuthError::Cancelled,
        }
    }
}

fn siwc_kind_name(kind: siwc::ErrorKind) -> &'static str {
    use siwc::ErrorKind::*;
    // Exhaustive over the 0.1.0 kinds, with a wildcard for future
    // non-exhaustive additions.
    match kind {
        InvalidInput => "invalid_input",
        Randomness => "randomness",
        AccessDenied => "access_denied",
        AuthorizationFailed => "authorization_failed",
        CallbackRejected => "callback_rejected",
        InvalidResponse => "invalid_response",
        IdentityRejected => "identity_rejected",
        AccountMismatch => "account_mismatch",
        SignInRequired => "sign_in_required",
        ClientRejected => "client_rejected",
        Rejected => "rejected",
        Temporary => "temporary",
        Loopback => "loopback",
        TimedOut => "timed_out",
        Cancelled => "cancelled",
        BrowserUnavailable => "browser_unavailable",
        UsageLimit => "usage_limit",
        NotPermitted => "not_permitted",
        PlanUseNotGranted => "plan_use_not_granted",
        TokenRejected => "token_rejected",
        Store => "store",
        StoreBusy => "store_busy",
        StoreNotPrivate => "store_not_private",
        UnknownAccount => "unknown_account",
        AccountLimit => "account_limit",
        SignInInProgress => "sign_in_in_progress",
        StoreCorrupt => "store_corrupt",
        StoreUnsupported => "store_unsupported",
        SealingKeyMissing => "sealing_key_missing",
        BundleRejected => "bundle_rejected",
        Incomplete => "incomplete",
        _ => "auth_failed",
    }
}

fn safe_code(error: &siwc::Error) -> String {
    // siwc already reduces provider codes to letters/digits/`_`/`-`/`.`
    // and drops codes echoing secrets; re-validate defensively and
    // fall back to the kind name.
    if let Some(code) = error.provider_code()
        && !code.is_empty()
        && code.len() <= 64
        && code
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b'.'))
    {
        return code.to_string();
    }
    siwc_kind_name(error.kind()).to_string()
}

/// Classify a `siwc` error for our contracts. The message is always a
/// static string chosen here — provider/store text (which can echo
/// tokens) is never copied.
pub fn classify_siwc(error: &siwc::Error) -> AuthFailure {
    use siwc::ErrorKind::*;
    let code = safe_code(error);
    match error.kind() {
        Cancelled => AuthFailure::cancelled(),
        Temporary | TimedOut | StoreBusy | Loopback => {
            AuthFailure::transient(code, "authentication service is temporarily unavailable")
        }
        UnknownAccount => AuthFailure::unavailable(code, "no such ChatGPT account is stored"),
        SignInRequired => AuthFailure::denied(code, "ChatGPT sign-in is required again"),
        PlanUseNotGranted => {
            AuthFailure::denied(code, "the sign-in does not grant ChatGPT plan use")
        }
        AccessDenied => AuthFailure::denied(code, "the user declined ChatGPT sign-in"),
        ClientRejected => {
            AuthFailure::denied(code, "the provider no longer accepts this app registration")
        }
        UsageLimit => AuthFailure::denied(code, "the ChatGPT plan usage limit was reached"),
        NotPermitted | TokenRejected | Rejected | InvalidResponse | AuthorizationFailed
        | CallbackRejected | IdentityRejected | AccountMismatch | AccountLimit
        | SignInInProgress | InvalidInput => {
            AuthFailure::denied(code, "ChatGPT authentication was rejected")
        }
        _ => AuthFailure::transient(code, "ChatGPT authentication failed"),
    }
}

impl From<siwc::Error> for AuthFailure {
    fn from(error: siwc::Error) -> AuthFailure {
        classify_siwc(&error)
    }
}

// ---------------------------------------------------------------------------
// Accounts and the injected seams.
// ---------------------------------------------------------------------------

/// Snapshot of one persisted ChatGPT account: local id, UI label,
/// session state and plan permission. Deliberately excludes identity
/// details (subject/e-mail) beyond the local id, which is safe to show.
#[derive(Clone, Debug, PartialEq)]
pub struct AccountRecord {
    pub account_id: String,
    pub label: Option<String>,
    pub state: AccountState,
    pub plan_use: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AccountState {
    SignedIn,
    SignedOut,
    SignInRequired,
    RegistrationRejected,
}

impl AccountRecord {
    pub fn new(
        account_id: impl Into<String>,
        state: AccountState,
        plan_use: bool,
    ) -> AccountRecord {
        AccountRecord {
            account_id: account_id.into(),
            label: None,
            state,
            plan_use,
        }
    }

    /// A signed-in account that may use the plan (test fixtures).
    pub fn signed_in(account_id: impl Into<String>) -> AccountRecord {
        AccountRecord::new(account_id, AccountState::SignedIn, true)
    }
}

/// Listing persisted accounts (production: the siwc store).
pub trait AccountSource: Send + Sync {
    fn accounts<'a>(
        &'a self,
        cancel: CancelToken,
    ) -> Pending<'a, Result<Vec<AccountRecord>, AuthFailure>>;
}

/// Refreshing/retrieving the access token for exactly one account
/// (production: siwc, serialized per account).
pub trait TokenRefresher: Send + Sync {
    fn access_token<'a>(
        &'a self,
        account_id: &'a str,
        cancel: CancelToken,
    ) -> Pending<'a, Result<String, AuthFailure>>;
}

/// Discovering the models one account may use (production: siwc plan
/// model list).
pub trait ModelDiscovery: Send + Sync {
    fn models<'a>(
        &'a self,
        account_id: &'a str,
        cancel: CancelToken,
    ) -> Pending<'a, Result<Vec<String>, AuthFailure>>;
}

/// Revoking one ChatGPT account's stored sign-in (production: siwc
/// `sign_out`). The account registration remains for a later sign-in.
pub trait AccountSignOut: Send + Sync {
    fn sign_out<'a>(
        &'a self,
        account_id: &'a str,
        cancel: CancelToken,
    ) -> Pending<'a, Result<(), AuthFailure>>;
}

async fn race_cancel<T>(
    cancel: &CancelToken,
    work: impl std::future::Future<Output = T>,
) -> Result<T, AuthFailure> {
    if cancel.is_cancelled() {
        return Err(AuthFailure::cancelled());
    }
    tokio::select! {
        biased;
        _ = cancel.cancelled() => Err(AuthFailure::cancelled()),
        result = work => Ok(result),
    }
}

// ---------------------------------------------------------------------------
// API-key route.
// ---------------------------------------------------------------------------

/// API-key credentials for exactly one connection. The lookup is the
/// host's explicit route (e.g. an env var named by the CLI, or a key
/// file's contents read by the host): it runs only when the requested
/// connection matches, and a missing/empty key is `Unavailable` —
/// never a lookup on another route.
type KeyLookup = Arc<dyn Fn(&str) -> Option<String> + Send + Sync>;

pub struct ApiKeyCredentialSource {
    connection_id: String,
    lookup: KeyLookup,
    calls: Arc<AtomicUsize>,
}

impl ApiKeyCredentialSource {
    pub fn new(
        connection_id: impl Into<String>,
        lookup: impl Fn(&str) -> Option<String> + Send + Sync + 'static,
    ) -> ApiKeyCredentialSource {
        ApiKeyCredentialSource {
            connection_id: connection_id.into(),
            lookup: Arc::new(lookup),
            calls: Arc::new(AtomicUsize::new(0)),
        }
    }

    /// A fixed key supplied explicitly by the host for this connection.
    pub fn explicit_key(
        connection_id: impl Into<String>,
        key: impl Into<String>,
    ) -> ApiKeyCredentialSource {
        let key = key.into();
        ApiKeyCredentialSource::new(connection_id, move |_| {
            if key.is_empty() {
                None
            } else {
                Some(key.clone())
            }
        })
    }

    /// Lookups performed (diagnostics/tests). Test entry points in 4E
    /// can assert the lookup stayed on this route.
    pub fn calls(&self) -> usize {
        self.calls.load(Ordering::SeqCst)
    }
}

impl CredentialSource for ApiKeyCredentialSource {
    fn credential<'a>(
        &'a self,
        connection_id: &'a str,
        _cancel: CancelToken,
    ) -> Pending<'a, Result<Credential, AuthError>> {
        Box::pin(async move {
            if connection_id != self.connection_id {
                return Err(AuthError::Unavailable {
                    connection_id: connection_id.to_string(),
                });
            }
            self.calls.fetch_add(1, Ordering::SeqCst);
            match (self.lookup)(&self.connection_id) {
                Some(secret) if !secret.is_empty() => {
                    Ok(Credential::api_key(&self.connection_id, secret))
                }
                _ => Err(AuthError::Unavailable {
                    connection_id: self.connection_id.clone(),
                }),
            }
        })
    }
}

/// API keys persisted in a dedicated `siwc::store::PrivateFiles`
/// directory (owner-only directory and 0600 entries). The directory is
/// separate from the ChatGPT account store and from user settings, and
/// this store never reads a project-local file. Entry contents are
/// private to siwc; callers receive a key only through [`get`].
///
/// [`get`]: PrivateApiKeyStore::get
#[derive(Clone)]
pub struct PrivateApiKeyStore {
    store: siwc::store::PrivateFiles,
}

impl PrivateApiKeyStore {
    /// Open (creating if missing) the dedicated private credential
    /// directory. The path must be absolute, contain no `..`, and name
    /// a directory private to this user.
    pub fn open(dir: &Path) -> Result<PrivateApiKeyStore, AuthFailure> {
        let store = siwc::store::PrivateFiles::open(dir).map_err(|e| classify_siwc(&e))?;
        Ok(PrivateApiKeyStore { store })
    }

    fn entry(connection_id: &str) -> Result<EntryName, AuthFailure> {
        EntryName::new(connection_id).map_err(|_| {
            AuthFailure::denied("invalid_connection", "unsupported credential connection")
        })
    }

    pub fn get(&self, connection_id: &str) -> Result<Option<String>, AuthFailure> {
        let entry = Self::entry(connection_id)?;
        let stored = self.store.read(&entry).map_err(|e| classify_siwc(&e))?;
        match stored {
            None => Ok(None),
            Some(stored) => match std::str::from_utf8(stored.expose()) {
                Ok(text) if !text.trim().is_empty() => Ok(Some(text.to_string())),
                Ok(_) => Ok(None),
                Err(_) => Err(AuthFailure::denied(
                    "credential_corrupt",
                    "the stored API key is corrupt; save it again",
                )),
            },
        }
    }

    pub fn save(&self, connection_id: &str, key: &str) -> Result<(), AuthFailure> {
        let entry = Self::entry(connection_id)?;
        if key.trim().is_empty() {
            return Err(AuthFailure::denied(
                "invalid_credential",
                "the API key is empty",
            ));
        }
        self.store
            .write(&entry, key.as_bytes())
            .map_err(|e| classify_siwc(&e))
    }

    pub fn remove(&self, connection_id: &str) -> Result<(), AuthFailure> {
        let entry = Self::entry(connection_id)?;
        self.store.remove(&entry).map_err(|e| classify_siwc(&e))
    }
}

// ---------------------------------------------------------------------------
// ChatGPT subscription route (injected seams).
// ---------------------------------------------------------------------------

/// Subscription credentials for exactly one connection, over injected
/// account/refresh seams.
///
/// Account selection, in order: the explicitly configured account id;
/// otherwise the single signed-in account. Several signed-in accounts
/// with no explicit choice is a denial (`account_selection_required`)
/// — credentials are never picked silently across accounts. The
/// chosen account must be signed in and hold plan permission; both
/// failures are denials distinct from transient refresh failures.
/// Refreshes are serialized in-process by a lock (siwc additionally
/// serializes across processes).
pub struct ChatGptCredentialSource {
    connection_id: String,
    account_id: Option<String>,
    accounts: Arc<dyn AccountSource>,
    refresher: Arc<dyn TokenRefresher>,
    refresh_lock: tokio::sync::Mutex<()>,
}

impl ChatGptCredentialSource {
    pub fn new(
        connection_id: impl Into<String>,
        accounts: Arc<dyn AccountSource>,
        refresher: Arc<dyn TokenRefresher>,
    ) -> ChatGptCredentialSource {
        ChatGptCredentialSource {
            connection_id: connection_id.into(),
            account_id: None,
            accounts,
            refresher,
            refresh_lock: tokio::sync::Mutex::new(()),
        }
    }

    /// Pin this connection to one persisted account
    /// (`--account` selection in the CLI).
    pub fn with_account(mut self, account_id: impl Into<String>) -> ChatGptCredentialSource {
        self.account_id = Some(account_id.into());
        self
    }

    async fn choose_account(&self, cancel: &CancelToken) -> Result<AccountRecord, AuthFailure> {
        if let Some(explicit) = &self.account_id {
            let all = race_cancel(cancel, self.accounts.accounts(cancel.clone())).await??;
            return all
                .into_iter()
                .find(|a| &a.account_id == explicit)
                .ok_or_else(|| {
                    AuthFailure::unavailable("unknown_account", "no such ChatGPT account is stored")
                });
        }
        let all = race_cancel(cancel, self.accounts.accounts(cancel.clone())).await??;
        let signed_in: Vec<AccountRecord> = all
            .into_iter()
            .filter(|a| a.state == AccountState::SignedIn)
            .collect();
        match signed_in.len() {
            1 => Ok(signed_in.into_iter().next().unwrap()),
            0 => Err(AuthFailure::unavailable(
                "no_signed_in_account",
                "no ChatGPT account is signed in",
            )),
            _ => Err(AuthFailure::denied(
                "account_selection_required",
                "several ChatGPT accounts are signed in; select one explicitly",
            )),
        }
    }
}

impl CredentialSource for ChatGptCredentialSource {
    fn credential<'a>(
        &'a self,
        connection_id: &'a str,
        cancel: CancelToken,
    ) -> Pending<'a, Result<Credential, AuthError>> {
        Box::pin(async move {
            if connection_id != self.connection_id {
                return Err(AuthError::Unavailable {
                    connection_id: connection_id.to_string(),
                });
            }
            let fail = |failure: AuthFailure| failure.into_auth_error(connection_id);
            if cancel.is_cancelled() {
                return Err(fail(AuthFailure::cancelled()));
            }
            let account = self.choose_account(&cancel).await.map_err(fail)?;
            match account.state {
                AccountState::SignedIn => {}
                AccountState::SignedOut | AccountState::SignInRequired => {
                    return Err(fail(AuthFailure::denied(
                        "sign_in_required",
                        "ChatGPT sign-in is required again",
                    )));
                }
                AccountState::RegistrationRejected => {
                    return Err(fail(AuthFailure::denied(
                        "client_rejected",
                        "the provider no longer accepts this app registration",
                    )));
                }
            }
            if !account.plan_use {
                return Err(fail(AuthFailure::denied(
                    "plan_use_not_granted",
                    "the sign-in does not grant ChatGPT plan use",
                )));
            }
            // Serialize refreshes for this source; siwc additionally
            // holds its per-account lock across processes. Cancellation
            // is re-checked after acquiring the lock.
            let _guard = race_cancel(&cancel, self.refresh_lock.lock())
                .await
                .map_err(fail)?;
            if cancel.is_cancelled() {
                return Err(fail(AuthFailure::cancelled()));
            }
            let token = race_cancel(
                &cancel,
                self.refresher
                    .access_token(&account.account_id, cancel.clone()),
            )
            .await
            .map_err(fail)?
            .map_err(fail)?;
            if token.is_empty() {
                return Err(fail(AuthFailure::transient(
                    "empty_token",
                    "token refresh returned no token",
                )));
            }
            Ok(Credential::subscription(
                connection_id,
                token,
                account.account_id.clone(),
            ))
        })
    }
}

// ---------------------------------------------------------------------------
// Routing across connections: exact match only, no fallback.
// ---------------------------------------------------------------------------

/// Dispatches to the source registered for exactly the requested
/// connection. An unregistered connection is `Unavailable`; a failed
/// route is reported as-is — another route's credential is never
/// substituted (ADR 0067).
pub struct RoutedCredentialSource {
    routes: Vec<(String, Arc<dyn CredentialSource>)>,
}

impl RoutedCredentialSource {
    pub fn new(routes: Vec<(String, Arc<dyn CredentialSource>)>) -> RoutedCredentialSource {
        RoutedCredentialSource { routes }
    }

    pub fn with_route(
        mut self,
        connection_id: impl Into<String>,
        source: Arc<dyn CredentialSource>,
    ) -> RoutedCredentialSource {
        self.routes.push((connection_id.into(), source));
        self
    }
}

impl CredentialSource for RoutedCredentialSource {
    fn credential<'a>(
        &'a self,
        connection_id: &'a str,
        cancel: CancelToken,
    ) -> Pending<'a, Result<Credential, AuthError>> {
        Box::pin(async move {
            match self.routes.iter().find(|(id, _)| id == connection_id) {
                Some((_, source)) => source.credential(connection_id, cancel).await,
                None => Err(AuthError::Unavailable {
                    connection_id: connection_id.to_string(),
                }),
            }
        })
    }
}

// ---------------------------------------------------------------------------
// Production siwc backend.
// ---------------------------------------------------------------------------

fn account_record(account: &siwc::Account) -> AccountRecord {
    let state = match account.state() {
        siwc::AccountState::SignedIn => AccountState::SignedIn,
        siwc::AccountState::SignedOut => AccountState::SignedOut,
        siwc::AccountState::SignInRequired => AccountState::SignInRequired,
        siwc::AccountState::RegistrationRejected => AccountState::RegistrationRejected,
        _ => AccountState::SignInRequired,
    };
    AccountRecord {
        account_id: account.id().as_str().to_string(),
        label: account.label().map(str::to_string),
        state,
        plan_use: account.plan_use(),
    }
}

/// Production backend over a `siwc::Client`. Blocking siwc calls run
/// on background threads (siwc's own async wrappers); cancellation
/// races the work and, for sign-in, also cancels the siwc canceller.
#[derive(Clone)]
pub struct SiwcBackend {
    client: siwc::Client,
}

impl SiwcBackend {
    pub fn with_client(client: siwc::Client) -> SiwcBackend {
        SiwcBackend { client }
    }

    pub fn client(&self) -> &siwc::Client {
        &self.client
    }

    /// Production construction: app name for the consent screen,
    /// `PrivateFiles` store in `store_dir`, `Https` transport.
    pub fn private_files(app_name: &str, store_dir: &Path) -> Result<SiwcBackend, AuthFailure> {
        let app = siwc::AppName::new(app_name).map_err(|e| classify_siwc(&e))?;
        let store = siwc::store::PrivateFiles::open(store_dir).map_err(|e| classify_siwc(&e))?;
        let transport = siwc::Https::new().map_err(|e| classify_siwc(&e))?;
        Ok(SiwcBackend {
            client: siwc::Client::new(app, store, transport),
        })
    }

    async fn accounts_blocking(&self) -> Result<Vec<AccountRecord>, AuthFailure> {
        let client = self.client.clone();
        let accounts = siwc::background::run(move || client.accounts())
            .await
            .map_err(|e| classify_siwc(&e))?;
        Ok(accounts.iter().map(account_record).collect())
    }

    /// The account the user last selected in siwc (if any).
    pub async fn selected_account(
        &self,
        cancel: CancelToken,
    ) -> Result<Option<AccountRecord>, AuthFailure> {
        let client = self.client.clone();
        let selected = race_cancel(&cancel, async move {
            siwc::background::run(move || client.selected_account()).await
        })
        .await??;
        Ok(selected.as_ref().map(account_record))
    }

    /// Persist the UI/CLI account selection (`None` clears it).
    pub async fn select_account(
        &self,
        account_id: Option<&str>,
        cancel: CancelToken,
    ) -> Result<(), AuthFailure> {
        let parsed = match account_id {
            Some(id) => Some(siwc::AccountId::parse(id).map_err(|e| classify_siwc(&e))?),
            None => None,
        };
        let client = self.client.clone();
        race_cancel(&cancel, async move {
            siwc::background::run(move || client.select_account(parsed.as_ref())).await
        })
        .await??;
        Ok(())
    }

    /// Start a browser sign-in: a new registration when `account_id`
    /// is `None`, otherwise a returning sign-in for that persisted
    /// account (its issued registration is reused). Prefer this over
    /// [`SiwcBackend::login`] when the CLI must show the start link if
    /// opening the browser fails.
    pub fn begin_login(&self, account_id: Option<&str>) -> Result<LoginAttempt, AuthFailure> {
        let sign_in = match account_id {
            Some(id) => {
                let parsed = siwc::AccountId::parse(id).map_err(|e| classify_siwc(&e))?;
                self.client
                    .sign_in_again(&parsed)
                    .map_err(|e| classify_siwc(&e))?
            }
            None => self.client.add_account().map_err(|e| classify_siwc(&e))?,
        };
        Ok(LoginAttempt { sign_in })
    }

    /// Revoke and delete the account's stored access token, keeping
    /// its registration for a later returning sign-in.
    pub async fn sign_out(&self, account_id: &str, cancel: CancelToken) -> Result<(), AuthFailure> {
        if cancel.is_cancelled() {
            return Err(AuthFailure::cancelled());
        }
        let parsed = siwc::AccountId::parse(account_id).map_err(|e| classify_siwc(&e))?;
        let sign_out = race_cancel(&cancel, self.client.sign_out_async(&parsed)).await??;
        // Local tokens are removed whether or not revocation was confirmed.
        // The caller still gets a successful local sign-out; expose the
        // confirmation when the UI has a place to show it.
        let _ = sign_out.revocation_confirmed();
        Ok(())
    }

    /// Full browser sign-in for the CLI (`--login chatgpt`): reuses
    /// the selected returning account when no explicit id is given
    /// and one is selected, else registers a new account. Opens the
    /// browser and waits for completion up to `timeout`.
    pub async fn login(
        &self,
        account_id: Option<&str>,
        cancel: CancelToken,
        timeout: Duration,
    ) -> Result<AccountRecord, AuthFailure> {
        let attempt = match account_id {
            Some(_) => self.begin_login(account_id)?,
            None => match self.selected_account(cancel.clone()).await? {
                Some(selected) => self.begin_login(Some(&selected.account_id))?,
                None => self.begin_login(None)?,
            },
        };
        // If the browser cannot be opened the CLI should show the
        // start link; this convenience path still waits, matching a
        // headed run. Headless callers use `begin_login` directly.
        let _ = attempt.open_browser();
        attempt.finish(cancel, timeout).await
    }
}

impl AccountSource for SiwcBackend {
    fn accounts<'a>(
        &'a self,
        cancel: CancelToken,
    ) -> Pending<'a, Result<Vec<AccountRecord>, AuthFailure>> {
        Box::pin(async move { race_cancel(&cancel, self.accounts_blocking()).await? })
    }
}

impl TokenRefresher for SiwcBackend {
    fn access_token<'a>(
        &'a self,
        account_id: &'a str,
        cancel: CancelToken,
    ) -> Pending<'a, Result<String, AuthFailure>> {
        Box::pin(async move {
            if cancel.is_cancelled() {
                return Err(AuthFailure::cancelled());
            }
            let parsed = siwc::AccountId::parse(account_id).map_err(|e| classify_siwc(&e))?;
            let token = race_cancel(&cancel, self.client.access_token_async(&parsed)).await??;
            Ok(token.expose().to_string())
        })
    }
}

impl ModelDiscovery for SiwcBackend {
    fn models<'a>(
        &'a self,
        account_id: &'a str,
        cancel: CancelToken,
    ) -> Pending<'a, Result<Vec<String>, AuthFailure>> {
        Box::pin(async move {
            if cancel.is_cancelled() {
                return Err(AuthFailure::cancelled());
            }
            let parsed = siwc::AccountId::parse(account_id).map_err(|e| classify_siwc(&e))?;
            let models = race_cancel(&cancel, self.client.models_async(&parsed)).await??;
            Ok(models.iter().map(|m| m.id().to_string()).collect())
        })
    }
}

impl AccountSignOut for SiwcBackend {
    fn sign_out<'a>(
        &'a self,
        account_id: &'a str,
        cancel: CancelToken,
    ) -> Pending<'a, Result<(), AuthFailure>> {
        Box::pin(async move { self.sign_out(account_id, cancel).await })
    }
}

/// An in-progress browser sign-in. The start link is a secret-bearing
/// URL: show it to the user, never log it.
pub struct LoginAttempt {
    sign_in: siwc::SignIn,
}

impl LoginAttempt {
    pub fn start_link(&self) -> &str {
        self.sign_in.start_link()
    }

    pub fn open_browser(&self) -> Result<(), AuthFailure> {
        self.sign_in.open_browser().map_err(|e| classify_siwc(&e))
    }

    /// Wait for the browser to complete the sign-in. Cancellation of
    /// `cancel` cancels the siwc wait as well. On success the account
    /// is persisted (registration + credentials) for returning use.
    pub async fn finish(
        self,
        cancel: CancelToken,
        timeout: Duration,
    ) -> Result<AccountRecord, AuthFailure> {
        let canceller = self.sign_in.canceller();
        let watcher = {
            let canceller = canceller.clone();
            let token = cancel.clone();
            tokio::spawn(async move {
                token.cancelled().await;
                canceller.cancel();
            })
        };
        let result = race_cancel(&cancel, self.sign_in.finish_async(timeout)).await;
        watcher.abort();
        let completed = result??;
        Ok(account_record(completed.account()))
    }
}

/// Production subscription credential source on the canonical
/// `chatgpt` connection (or a caller-named one), over a shared
/// [`SiwcBackend`]. 4E wires this from `--login chatgpt` /
/// `--connection chatgpt --model ID`.
pub struct SiwcCredentialSource {
    inner: ChatGptCredentialSource,
    backend: Arc<SiwcBackend>,
}

impl SiwcCredentialSource {
    pub fn new(
        backend: Arc<SiwcBackend>,
        connection_id: impl Into<String>,
    ) -> SiwcCredentialSource {
        let accounts: Arc<dyn AccountSource> = backend.clone();
        let refresher: Arc<dyn TokenRefresher> = backend.clone();
        SiwcCredentialSource {
            inner: ChatGptCredentialSource::new(connection_id, accounts, refresher),
            backend,
        }
    }

    pub fn with_account(self, account_id: impl Into<String>) -> SiwcCredentialSource {
        SiwcCredentialSource {
            inner: self.inner.with_account(account_id),
            backend: self.backend,
        }
    }

    /// Model discovery for one account, for building the catalog.
    pub fn backend(&self) -> &Arc<SiwcBackend> {
        &self.backend
    }
}

impl CredentialSource for SiwcCredentialSource {
    fn credential<'a>(
        &'a self,
        connection_id: &'a str,
        cancel: CancelToken,
    ) -> Pending<'a, Result<Credential, AuthError>> {
        self.inner.credential(connection_id, cancel)
    }
}

/// Connection kind for a canonical CLI connection id, if known.
pub fn kind_for_connection(connection_id: &str) -> Option<ConnectionKind> {
    match connection_id {
        super::catalog::CHATGPT_CONNECTION_ID => Some(ConnectionKind::ChatGptSubscription),
        super::catalog::API_KEY_CONNECTION_ID
        | super::ANTHROPIC_CONNECTION_ID
        | super::catalog::OPENCODE_GO_CONNECTION_ID => Some(ConnectionKind::ApiKey),
        _ => None,
    }
}

// ---------------------------------------------------------------------------
// Fake seams: test entry points for 4E (no network, no credentials).
// ---------------------------------------------------------------------------

#[derive(Default)]
struct CallLog {
    count: AtomicUsize,
}

impl CallLog {
    fn hit(&self) -> usize {
        self.count.fetch_add(1, Ordering::SeqCst) + 1
    }
    fn get(&self) -> usize {
        self.count.load(Ordering::SeqCst)
    }
}

/// Fake persisted accounts for tests.
pub struct FakeAccountSource {
    outcome: Result<Vec<AccountRecord>, AuthFailure>,
    calls: Arc<CallLog>,
}

impl FakeAccountSource {
    pub fn new(records: Vec<AccountRecord>) -> FakeAccountSource {
        FakeAccountSource {
            outcome: Ok(records),
            calls: Arc::default(),
        }
    }

    pub fn failing(failure: AuthFailure) -> FakeAccountSource {
        FakeAccountSource {
            outcome: Err(failure),
            calls: Arc::default(),
        }
    }

    pub fn calls(&self) -> usize {
        self.calls.get()
    }
}

impl AccountSource for FakeAccountSource {
    fn accounts<'a>(
        &'a self,
        _cancel: CancelToken,
    ) -> Pending<'a, Result<Vec<AccountRecord>, AuthFailure>> {
        Box::pin(async move {
            self.calls.hit();
            self.outcome.clone()
        })
    }
}

/// Explicit release gate for [`FakeTokenRefresher::with_gate`]: gated
/// token refreshes wait here until the holder calls
/// [`RefreshGate::release`], so a test can hold one refresh in flight
/// and prove a second caller cannot enter meanwhile — no sleeps.
pub struct RefreshGate {
    released: tokio::sync::watch::Sender<bool>,
}

impl RefreshGate {
    pub fn new() -> RefreshGate {
        let (released, _) = tokio::sync::watch::channel(false);
        RefreshGate { released }
    }

    /// Let every gated refresh proceed, including later callers.
    pub fn release(&self) {
        let _ = self.released.send(true);
    }

    fn receiver(&self) -> tokio::sync::watch::Receiver<bool> {
        self.released.subscribe()
    }
}

impl Default for RefreshGate {
    fn default() -> RefreshGate {
        RefreshGate::new()
    }
}

/// Fake token refresh: per-account tokens, one failure for all
/// accounts, call counting, and in-flight tracking so tests can prove
/// refreshes were serialized.
pub struct FakeTokenRefresher {
    tokens: HashMap<String, String>,
    failure: Option<AuthFailure>,
    gate: Option<Arc<RefreshGate>>,
    calls: Arc<CallLog>,
    in_flight: Arc<AtomicUsize>,
    max_in_flight: Arc<AtomicUsize>,
}

impl FakeTokenRefresher {
    pub fn new() -> FakeTokenRefresher {
        FakeTokenRefresher {
            tokens: HashMap::new(),
            failure: None,
            gate: None,
            calls: Arc::default(),
            in_flight: Arc::new(AtomicUsize::new(0)),
            max_in_flight: Arc::new(AtomicUsize::new(0)),
        }
    }

    pub fn with_token(
        mut self,
        account_id: impl Into<String>,
        token: impl Into<String>,
    ) -> FakeTokenRefresher {
        self.tokens.insert(account_id.into(), token.into());
        self
    }

    pub fn failing(mut self, failure: AuthFailure) -> FakeTokenRefresher {
        self.failure = Some(failure);
        self
    }

    /// Hold every refresh at `gate` until the test releases it.
    pub fn with_gate(mut self, gate: Arc<RefreshGate>) -> FakeTokenRefresher {
        self.gate = Some(gate);
        self
    }

    pub fn calls(&self) -> usize {
        self.calls.get()
    }

    pub fn max_in_flight(&self) -> usize {
        self.max_in_flight.load(Ordering::SeqCst)
    }
}

impl Default for FakeTokenRefresher {
    fn default() -> FakeTokenRefresher {
        FakeTokenRefresher::new()
    }
}

impl TokenRefresher for FakeTokenRefresher {
    fn access_token<'a>(
        &'a self,
        account_id: &'a str,
        _cancel: CancelToken,
    ) -> Pending<'a, Result<String, AuthFailure>> {
        Box::pin(async move {
            self.calls.hit();
            let now = self.in_flight.fetch_add(1, Ordering::SeqCst) + 1;
            self.max_in_flight.fetch_max(now, Ordering::SeqCst);
            if let Some(gate) = &self.gate {
                let mut released = gate.receiver();
                let _ = released.wait_for(|open| *open).await;
            }
            self.in_flight.fetch_sub(1, Ordering::SeqCst);
            if let Some(failure) = &self.failure {
                return Err(failure.clone());
            }
            self.tokens.get(account_id).cloned().ok_or_else(|| {
                AuthFailure::unavailable("unknown_account", "no such ChatGPT account is stored")
            })
        })
    }
}

/// Fake per-account model discovery for tests.
pub struct FakeModelDiscovery {
    models: HashMap<String, Vec<String>>,
    failure: Option<AuthFailure>,
    calls: Arc<CallLog>,
}

impl FakeModelDiscovery {
    pub fn new() -> FakeModelDiscovery {
        FakeModelDiscovery {
            models: HashMap::new(),
            failure: None,
            calls: Arc::default(),
        }
    }

    pub fn with_models(
        mut self,
        account_id: impl Into<String>,
        models: Vec<String>,
    ) -> FakeModelDiscovery {
        self.models.insert(account_id.into(), models);
        self
    }

    pub fn failing(mut self, failure: AuthFailure) -> FakeModelDiscovery {
        self.failure = Some(failure);
        self
    }

    pub fn calls(&self) -> usize {
        self.calls.get()
    }
}

impl Default for FakeModelDiscovery {
    fn default() -> FakeModelDiscovery {
        FakeModelDiscovery::new()
    }
}

impl ModelDiscovery for FakeModelDiscovery {
    fn models<'a>(
        &'a self,
        account_id: &'a str,
        _cancel: CancelToken,
    ) -> Pending<'a, Result<Vec<String>, AuthFailure>> {
        Box::pin(async move {
            self.calls.hit();
            if let Some(failure) = &self.failure {
                return Err(failure.clone());
            }
            Ok(self.models.get(account_id).cloned().unwrap_or_default())
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::contracts::Limits;
    use crate::providers::catalog::{CHATGPT_CONNECTION_ID, ConfiguredCatalog};

    const CHAT: &str = CHATGPT_CONNECTION_ID;

    fn source_with(
        account_id: Option<&str>,
        accounts: Arc<FakeAccountSource>,
        refresher: Arc<FakeTokenRefresher>,
    ) -> ChatGptCredentialSource {
        let mut source = ChatGptCredentialSource::new(
            CHAT,
            accounts as Arc<dyn AccountSource>,
            refresher as Arc<dyn TokenRefresher>,
        );
        if let Some(id) = account_id {
            source = source.with_account(id);
        }
        source
    }

    #[tokio::test]
    async fn api_key_lookup_runs_only_for_its_explicit_route() {
        let seen = Arc::new(CallLog::default());
        let seen2 = seen.clone();
        let source = ApiKeyCredentialSource::new("api-key", move |_| {
            seen2.hit();
            Some("sk-live".to_string())
        });

        // Wrong route: unavailable, lookup untouched, no fallback.
        let error = source
            .credential(CHAT, CancelToken::new())
            .await
            .unwrap_err();
        assert!(matches!(
            error,
            AuthError::Unavailable { ref connection_id } if connection_id == CHAT
        ));
        assert_eq!(seen.get(), 0);

        let credential = source
            .credential("api-key", CancelToken::new())
            .await
            .unwrap();
        assert_eq!(credential.kind(), &ConnectionKind::ApiKey);
        assert_eq!(seen.get(), 1);
        assert!(!format!("{credential:?}").contains("sk-live"));
    }

    #[tokio::test]
    async fn api_key_missing_or_empty_is_unavailable() {
        let missing = ApiKeyCredentialSource::explicit_key("api-key", "");
        assert!(matches!(
            missing.credential("api-key", CancelToken::new()).await,
            Err(AuthError::Unavailable { .. })
        ));
        let none = ApiKeyCredentialSource::new("api-key", |_| None);
        assert!(matches!(
            none.credential("api-key", CancelToken::new()).await,
            Err(AuthError::Unavailable { .. })
        ));
    }

    #[tokio::test]
    async fn chatgpt_selects_explicit_account_and_refreshes_it() {
        let accounts = Arc::new(FakeAccountSource::new(vec![
            AccountRecord::signed_in("acct-a"),
            AccountRecord::signed_in("acct-b"),
        ]));
        let refresher = Arc::new(
            FakeTokenRefresher::new()
                .with_token("acct-a", "tok-a")
                .with_token("acct-b", "tok-b"),
        );
        let source = source_with(Some("acct-b"), accounts, refresher.clone());

        let credential = source.credential(CHAT, CancelToken::new()).await.unwrap();
        assert_eq!(credential.kind(), &ConnectionKind::ChatGptSubscription);
        assert_eq!(credential.account_id(), Some("acct-b"));
        assert_eq!(credential.secret(), "tok-b");
        assert_eq!(refresher.calls(), 1);
    }

    #[tokio::test]
    async fn chatgpt_auto_selects_the_single_signed_in_account() {
        let accounts = Arc::new(FakeAccountSource::new(vec![
            AccountRecord::new("acct-old", AccountState::SignedOut, true),
            AccountRecord::signed_in("acct-a"),
        ]));
        let refresher = Arc::new(FakeTokenRefresher::new().with_token("acct-a", "tok-a"));
        let source = source_with(None, accounts, refresher);

        let credential = source.credential(CHAT, CancelToken::new()).await.unwrap();
        assert_eq!(credential.account_id(), Some("acct-a"));
    }

    #[tokio::test]
    async fn chatgpt_ambiguous_accounts_are_denied_without_refresh() {
        let accounts = Arc::new(FakeAccountSource::new(vec![
            AccountRecord::signed_in("acct-a"),
            AccountRecord::signed_in("acct-b"),
        ]));
        let refresher = Arc::new(FakeTokenRefresher::new().with_token("acct-a", "tok-a"));
        let source = source_with(None, accounts, refresher.clone());

        let error = source
            .credential(CHAT, CancelToken::new())
            .await
            .unwrap_err();
        assert!(matches!(
            error,
            AuthError::Denied { ref code, .. } if code == "account_selection_required"
        ));
        assert_eq!(refresher.calls(), 0);
    }

    #[tokio::test]
    async fn chatgpt_plan_permission_is_checked_separately_from_identity() {
        let accounts = Arc::new(FakeAccountSource::new(vec![AccountRecord::new(
            "acct-a",
            AccountState::SignedIn,
            false,
        )]));
        let refresher = Arc::new(FakeTokenRefresher::new().with_token("acct-a", "tok-a"));
        let source = source_with(None, accounts, refresher.clone());

        let error = source
            .credential(CHAT, CancelToken::new())
            .await
            .unwrap_err();
        assert!(matches!(
            error,
            AuthError::Denied { ref code, .. } if code == "plan_use_not_granted"
        ));
        assert_eq!(refresher.calls(), 0);
    }

    #[tokio::test]
    async fn chatgpt_no_signed_in_account_is_unavailable() {
        let accounts = Arc::new(FakeAccountSource::new(vec![AccountRecord::new(
            "acct-a",
            AccountState::SignedOut,
            true,
        )]));
        let refresher = Arc::new(FakeTokenRefresher::new());
        let source = source_with(None, accounts, refresher);

        let error = source
            .credential(CHAT, CancelToken::new())
            .await
            .unwrap_err();
        assert!(matches!(error, AuthError::Unavailable { .. }));
    }

    #[tokio::test]
    async fn refresh_denial_and_transient_stay_distinct() {
        let accounts = || {
            Arc::new(FakeAccountSource::new(vec![AccountRecord::signed_in(
                "acct-a",
            )]))
        };
        let denied_src = source_with(
            None,
            accounts(),
            Arc::new(
                FakeTokenRefresher::new().failing(AuthFailure::denied("invalid_grant", "rejected")),
            ),
        );
        let error = denied_src
            .credential(CHAT, CancelToken::new())
            .await
            .unwrap_err();
        assert!(matches!(
            error,
            AuthError::Denied { ref code, .. } if code == "invalid_grant"
        ));

        let transient_src = source_with(
            None,
            accounts(),
            Arc::new(
                FakeTokenRefresher::new()
                    .failing(AuthFailure::transient("temporarily_unavailable", "later")),
            ),
        );
        let error = transient_src
            .credential(CHAT, CancelToken::new())
            .await
            .unwrap_err();
        assert!(matches!(
            error,
            AuthError::Transient { ref code, .. } if code == "temporarily_unavailable"
        ));
    }

    #[tokio::test]
    async fn cancelled_credential_request_never_refreshes() {
        let accounts = Arc::new(FakeAccountSource::new(vec![AccountRecord::signed_in(
            "acct-a",
        )]));
        let refresher = Arc::new(FakeTokenRefresher::new().with_token("acct-a", "tok-a"));
        let source = source_with(None, accounts, refresher.clone());
        let cancel = CancelToken::new();
        cancel.cancel();

        let error = source.credential(CHAT, cancel).await.unwrap_err();
        assert!(matches!(error, AuthError::Cancelled));
        assert_eq!(refresher.calls(), 0);
    }

    #[tokio::test]
    async fn refreshes_are_serialized_across_concurrent_callers() {
        let accounts = Arc::new(FakeAccountSource::new(vec![AccountRecord::signed_in(
            "acct-a",
        )]));
        let gate = Arc::new(RefreshGate::new());
        let refresher = Arc::new(
            FakeTokenRefresher::new()
                .with_token("acct-a", "tok-a")
                .with_gate(gate.clone()),
        );
        let source = Arc::new(source_with(None, accounts.clone(), refresher.clone()));

        // First caller enters the refresh and is held at the gate.
        let first_source = source.clone();
        let first =
            tokio::spawn(async move { first_source.credential(CHAT, CancelToken::new()).await });
        let mut spins = 0;
        while refresher.calls() < 1 {
            tokio::task::yield_now().await;
            spins += 1;
            assert!(spins < 10_000, "first refresh never entered");
        }

        // Second caller runs its account lookup, but must then block
        // on the source's refresh lock instead of entering the
        // refresher. Poll it while the first refresh is held: giving
        // it the runtime repeatedly must never let it in.
        let second_source = source.clone();
        let second =
            tokio::spawn(async move { second_source.credential(CHAT, CancelToken::new()).await });
        spins = 0;
        while accounts.calls() < 2 {
            tokio::task::yield_now().await;
            spins += 1;
            assert!(spins < 10_000, "second caller never reached account lookup");
        }
        for _ in 0..100 {
            tokio::task::yield_now().await;
            assert_eq!(
                refresher.calls(),
                1,
                "second refresh entered while the first was held"
            );
            assert_eq!(refresher.max_in_flight(), 1, "refreshes must not overlap");
            assert!(!second.is_finished(), "second caller finished early");
        }

        gate.release();
        first.await.unwrap().unwrap();
        second.await.unwrap().unwrap();
        assert_eq!(refresher.calls(), 2);
        assert_eq!(refresher.max_in_flight(), 1, "refreshes must not overlap");
    }

    #[tokio::test]
    async fn chatgpt_limit_failure_never_touches_api_key_route() {
        // Limit isolation at the credential layer (the streamed limit
        // after an edit preview is exercised end-to-end in 4E): a
        // ChatGPT failure leaves the selected connection unchanged
        // and the API-key lookup untouched.
        let accounts = Arc::new(FakeAccountSource::new(vec![AccountRecord::signed_in(
            "acct-a",
        )]));
        let chat = source_with(
            None,
            accounts,
            Arc::new(
                FakeTokenRefresher::new().failing(AuthFailure::denied("usage_limit", "plan limit")),
            ),
        );
        let api = ApiKeyCredentialSource::explicit_key("api-key", "sk-x");
        let routed = RoutedCredentialSource::new(vec![])
            .with_route(CHAT, Arc::new(chat))
            .with_route("api-key", Arc::new(api));

        let error = routed
            .credential(CHAT, CancelToken::new())
            .await
            .unwrap_err();
        assert!(matches!(
            error,
            AuthError::Denied { ref connection_id, .. } if connection_id == CHAT
        ));
        assert_eq!(
            routed
                .credential("unconfigured", CancelToken::new())
                .await
                .unwrap_err(),
            AuthError::Unavailable {
                connection_id: "unconfigured".to_string()
            }
        );
    }

    #[tokio::test]
    async fn discovery_builds_a_catalog_for_the_account() {
        let discovery = FakeModelDiscovery::new()
            .with_models("acct-a", vec!["gpt-a".to_string(), "gpt-b".to_string()]);
        let models = discovery
            .models("acct-a", CancelToken::new())
            .await
            .unwrap();
        let catalog = ConfiguredCatalog::from_discovered(
            CHAT,
            ConnectionKind::ChatGptSubscription,
            &models,
            Limits {
                window: 1000,
                reserve: 100,
                framing: 10,
            },
            None,
        )
        .unwrap();
        assert_eq!(
            <ConfiguredCatalog as crate::providers::AliasResolver>::resolve(&catalog, "gpt-b")
                .unwrap()
                .connection_id,
            CHAT
        );
        assert_eq!(discovery.calls(), 1);
    }

    #[test]
    fn classify_siwc_keeps_codes_and_drops_provider_text() {
        let error = siwc::AccountId::parse("not-an-account-id").unwrap_err();
        let failure = classify_siwc(&error);
        assert_eq!(failure.class, FailureClass::Denied);
        assert_eq!(failure.code, "invalid_input");
        assert!(!failure.message.contains("not-an-account-id"));
        let app_error = siwc::AppName::new("").unwrap_err();
        assert_eq!(classify_siwc(&app_error).code, "invalid_input");
    }

    #[tokio::test]
    async fn production_backend_constructs_offline_over_private_files() {
        // Construction only: no sign-in, no network, no credentials.
        let dir = tempfile::tempdir().unwrap();
        let store_dir = dir.path().join("siwc");
        let backend = SiwcBackend::private_files("Mote", &store_dir).unwrap();
        let accounts = backend.accounts(CancelToken::new()).await.unwrap();
        assert!(accounts.is_empty());
    }

    #[tokio::test]
    async fn siwc_sign_out_reuses_client_and_classifies_unknown_account() {
        let dir = tempfile::tempdir().unwrap();
        let store_dir = dir.path().join("siwc");
        let backend = SiwcBackend::private_files("Mote", &store_dir).unwrap();
        let failure = backend
            .sign_out("acct-missing", CancelToken::new())
            .await
            .unwrap_err();
        assert_eq!(failure.class, FailureClass::Denied);
        let invalid = backend
            .sign_out("not an id", CancelToken::new())
            .await
            .unwrap_err();
        assert_eq!(invalid.class, FailureClass::Denied);
    }

    #[test]
    fn private_api_key_store_persists_owner_only_and_removes() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let credentials = dir.path().join("credentials");
        let store = PrivateApiKeyStore::open(&credentials).unwrap();
        store.save("opencode-go", "sk-private-test").unwrap();
        assert_eq!(
            store.get("opencode-go").unwrap().as_deref(),
            Some("sk-private-test")
        );
        assert_eq!(store.get("anthropic").unwrap(), None);
        let dir_mode = std::fs::metadata(&credentials)
            .unwrap()
            .permissions()
            .mode()
            & 0o777;
        assert_eq!(dir_mode, 0o700);
        let entry = credentials.join("opencode-go");
        let file_mode = std::fs::metadata(&entry).unwrap().permissions().mode() & 0o777;
        assert_eq!(file_mode, 0o600);
        store.remove("opencode-go").unwrap();
        assert_eq!(store.get("opencode-go").unwrap(), None);
    }
}
