//! The configured MCP servers of a running Mote: which are connected, why
//! the others are not, and the changes `/mcp` makes.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, Weak};
use std::time::Duration;

use anyhow::Context as _;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use tokio::sync::{mpsc, watch};
use tokio::task::AbortHandle;

use super::config::{self, Declared, Source};
use super::oauth::{self, TokenStore};
use super::{
    DiscoveredTool, McpClient, McpServerConfig, McpTransport, NativeMcpClient, has_authorization,
};
use crate::contracts::{Fault, Pending};
use crate::tools::{McpServerEntry, McpServers};

/// What the user chose with `/mcp`, saved between runs.
#[derive(Debug, Default, Serialize, Deserialize)]
struct Choices {
    /// Source file, then server name.
    #[serde(default)]
    files: BTreeMap<String, BTreeMap<String, Choice>>,
}

#[derive(Debug, Default, Serialize, Deserialize)]
struct Choice {
    /// The project entry that may start, as written. A changed entry
    /// needs approval again.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    approved: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    enabled: Option<bool>,
}

/// Where the hub reads servers from and saves choices to.
#[derive(Clone, Debug)]
pub struct McpFiles {
    pub user: PathBuf,
    pub choices: PathBuf,
    /// Directory of the saved sign-ins.
    pub tokens: PathBuf,
}

/// What `/mcp` shows now, and what it has to say once a sign-in ends.
pub struct Reply {
    pub text: String,
    pub later: Option<Pending<'static, String>>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum State {
    Connecting,
    Connected,
    Failed(String),
    Disabled,
    Unapproved,
    NeedsSignIn,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Overview {
    pub servers: Vec<ServerStatus>,
    pub problems: Vec<String>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct ServerStatus {
    pub name: String,
    pub source: String,
    pub target: String,
    pub state: State,
    pub tools: Vec<String>,
    pub browser_login: bool,
    pub review: Option<Review>,
}

/// The declaration displayed for approval. Avoid printing it in debug output.
#[derive(Clone, PartialEq)]
pub struct Review(Declared);

impl std::fmt::Debug for Review {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Review")
            .field("name", &self.0.name)
            .finish_non_exhaustive()
    }
}

impl Review {
    pub fn entry(&self) -> &Value {
        &self.0.entry
    }
}

struct Server {
    declared: Declared,
    /// `None` when the entry is invalid.
    config: Option<McpServerConfig>,
    state: State,
    connected: Option<Arc<McpServerEntry>>,
    /// The connection being made, while `Connecting`.
    attempt: Option<Attempt>,
}

/// One server's connection in the making, in a task of its own.
struct Attempt {
    client: Arc<NativeMcpClient>,
    task: AbortHandle,
    /// Closes once the task has ended and its result is applied.
    done: watch::Receiver<()>,
}

#[derive(Default)]
struct Inner {
    /// The directory the files were read for.
    directory: Option<PathBuf>,
    servers: BTreeMap<String, Server>,
    problems: Vec<String>,
    /// `--mcp` servers disabled for this run.
    disabled_flags: BTreeSet<String>,
    /// How often the files were read.
    reads: u64,
}

/// Owns the connections to every configured server.
pub struct McpHub {
    files: McpFiles,
    flags: Vec<McpServerConfig>,
    timeout: Duration,
    published: McpServers,
    inner: tokio::sync::Mutex<Inner>,
    /// Every client made, so that an interrupted start can stop them.
    clients: Mutex<Vec<Weak<NativeMcpClient>>>,
    /// Sign-ins that wait for the browser, by server, to hand a pasted
    /// address to.
    logins: Mutex<BTreeMap<String, Waiting>>,
    /// Numbers the sign-ins, so that a sign-in ending removes only its own
    /// entry.
    next_login: AtomicU64,
    open_browser: fn(&str),
}

/// A sign-in that waits for its address to be pasted.
struct Waiting {
    number: u64,
    paste: mpsc::Sender<String>,
}

/// Removes the entry of a sign-in when it ends, unless a newer sign-in for
/// the same server has replaced it. Dropping the future of the sign-in
/// drops this too.
struct WaitingGuard {
    hub: Arc<McpHub>,
    name: String,
    number: u64,
}

impl Drop for WaitingGuard {
    fn drop(&mut self) {
        let mut logins = self.hub.logins.lock().unwrap();
        if logins
            .get(&self.name)
            .is_some_and(|waiting| waiting.number == self.number)
        {
            logins.remove(&self.name);
        }
    }
}

impl McpHub {
    /// `flags` are the `--mcp` servers. They win over the files.
    pub fn new(files: McpFiles, flags: Vec<McpServerConfig>, timeout: Duration) -> McpHub {
        McpHub {
            files,
            flags,
            timeout,
            published: McpServers::default(),
            inner: Default::default(),
            clients: Default::default(),
            logins: Default::default(),
            next_login: AtomicU64::new(0),
            open_browser: |_| {},
        }
    }

    /// Open sign-in pages with `open`, besides showing their address.
    pub fn with_browser(mut self, open: fn(&str)) -> McpHub {
        self.open_browser = open;
        self
    }

    /// The connected servers, kept up to date. For the tool registry.
    pub fn servers(&self) -> McpServers {
        self.published.clone()
    }

    /// Read the files for `directory` and bring the connections in line:
    /// changed and removed servers are stopped, and new ones start to
    /// connect, without waiting for them. The returned future ends once no
    /// server is connecting, with what the user should be told. It says
    /// nothing if the files were read again meanwhile.
    ///
    /// Nothing happens for the directory already read, unless `retry` asks
    /// to read the files again and try the servers that failed.
    pub async fn sync(
        self: &Arc<Self>,
        directory: &Path,
        retry: bool,
    ) -> Pending<'static, Vec<String>> {
        let mut inner = self.inner.lock().await;
        if !retry && inner.directory.as_deref() == Some(directory) {
            return Box::pin(async { Vec::new() });
        }
        let mut found = config::read(&self.files.user, directory);
        for flag in &self.flags {
            found.servers.insert(
                flag.name.clone(),
                Declared {
                    name: flag.name.clone(),
                    source: Source::Flag,
                    entry: Value::Null,
                },
            );
        }
        let choices = self.load_choices().unwrap_or_else(|error| {
            found.problems.push(format!("{error:#}"));
            Choices::default()
        });
        let mut old = std::mem::take(&mut inner.servers);
        let mut servers = BTreeMap::new();
        for (name, declared) in found.servers {
            let mut server = self.plan(declared, directory, &choices, &inner.disabled_flags);
            if let Some(previous) = old.remove(&name) {
                let kept = matches!(server.state, State::Connecting)
                    && previous.config == server.config
                    && (previous.connected.is_some() || previous.attempt.is_some());
                if kept {
                    server.state = previous.state;
                    server.connected = previous.connected;
                    server.attempt = previous.attempt;
                } else {
                    stop(previous).await;
                }
            }
            servers.insert(name, server);
        }
        for previous in old.into_values() {
            stop(previous).await;
        }
        for (name, server) in &mut servers {
            self.connect(name, server);
        }
        inner.servers = servers;
        inner.problems = found.problems;
        inner.directory = Some(directory.to_path_buf());
        inner.reads += 1;
        let read = inner.reads;
        self.publish(&inner);
        let hub = Arc::clone(self);
        Box::pin(async move {
            hub.settled().await;
            let inner = hub.inner.lock().await;
            if inner.reads == read {
                notes(&inner)
            } else {
                Vec::new()
            }
        })
    }

    /// Wait until no server is connecting.
    pub async fn settled(&self) {
        self.published.settled().await;
    }

    /// What one declaration should do. `Connecting` means "connect it".
    fn plan(
        &self,
        declared: Declared,
        directory: &Path,
        choices: &Choices,
        disabled_flags: &BTreeSet<String>,
    ) -> Server {
        let choice = choices
            .files
            .get(&declared.source.to_string())
            .and_then(|servers| servers.get(&declared.name));
        let resolved = match &declared.source {
            Source::Flag => Ok(self
                .flags
                .iter()
                .find(|flag| flag.name == declared.name)
                .expect("a flag declaration comes from a flag")
                .clone()),
            _ => config::resolve(&declared, directory, &|name| std::env::var(name).ok()),
        };
        let enabled = match &declared.source {
            Source::Flag => !disabled_flags.contains(&declared.name),
            _ => choice
                .and_then(|choice| choice.enabled)
                .unwrap_or_else(|| !config::disabled_in_file(&declared.entry)),
        };
        let approved = !matches!(declared.source, Source::Project(_))
            || choice.and_then(|choice| choice.approved.as_ref()) == Some(&declared.entry);
        let (config, state) = match resolved {
            _ if !enabled => (None, State::Disabled),
            // Before the entry is judged: an unapproved file says nothing
            // about the user's environment.
            _ if !approved => (None, State::Unapproved),
            Ok(config) => (Some(config), State::Connecting),
            Err(error) => (
                None,
                State::Failed(format!("mcp server {:?}: {error:#}", declared.name)),
            ),
        };
        Server {
            declared,
            config,
            state,
            connected: None,
            attempt: None,
        }
    }

    /// Start to connect a server that is `Connecting` and has no connection
    /// or attempt yet.
    fn connect(self: &Arc<Self>, name: &str, server: &mut Server) {
        if !matches!(server.state, State::Connecting)
            || server.connected.is_some()
            || server.attempt.is_some()
        {
            return;
        }
        let Some(config) = server.config.clone() else {
            return;
        };
        let client = Arc::new(
            NativeMcpClient::new()
                .with_timeout(self.timeout)
                .with_tokens(self.files.tokens.clone()),
        );
        {
            let mut clients = self.clients.lock().unwrap();
            clients.retain(|client| client.strong_count() > 0);
            clients.push(Arc::downgrade(&client));
        }
        let (finished, done) = watch::channel(());
        let task = tokio::spawn({
            let hub = Arc::clone(self);
            let client = Arc::clone(&client);
            let name = name.to_string();
            async move {
                let _finished = finished;
                let found = client.discover(&config).await;
                let instructions = match &found {
                    Ok(_) => client.instructions(&config).await,
                    Err(_) => {
                        client.kill_spawned();
                        client.close().await;
                        None
                    }
                };
                hub.connected(&name, config, client, found, instructions)
                    .await;
            }
        });
        server.attempt = Some(Attempt {
            client,
            task: task.abort_handle(),
            done,
        });
    }

    /// Apply what an attempt found, unless the server was stopped or
    /// replaced meanwhile.
    async fn connected(
        &self,
        name: &str,
        config: McpServerConfig,
        client: Arc<NativeMcpClient>,
        found: Result<Vec<DiscoveredTool>, Fault>,
        instructions: Option<String>,
    ) {
        let mut inner = self.inner.lock().await;
        let Some(server) = inner.servers.get_mut(name).filter(|server| {
            server
                .attempt
                .as_ref()
                .is_some_and(|attempt| Arc::ptr_eq(&attempt.client, &client))
        }) else {
            return;
        };
        server.attempt = None;
        match found {
            Ok(tools) => {
                server.state = State::Connected;
                server.connected = Some(Arc::new(McpServerEntry {
                    config,
                    client,
                    tools,
                    instructions,
                }));
            }
            Err(fault) => {
                let reason = one_line(&fault);
                server.state = if signs_in(&config) && wants_sign_in(&reason) {
                    State::NeedsSignIn
                } else {
                    State::Failed(reason)
                };
            }
        }
        self.publish(&inner);
    }

    /// Give up on the servers still connecting, and stop their processes.
    pub async fn stop_connecting(&self) {
        let mut inner = self.inner.lock().await;
        for server in inner.servers.values_mut() {
            if let Some(attempt) = server.attempt.take() {
                server.state = State::Failed("stopped before it connected".to_string());
                abandon(attempt).await;
            }
        }
        self.publish(&inner);
    }

    fn publish(&self, inner: &Inner) {
        self.published.set(
            inner
                .servers
                .values()
                .filter_map(|server| server.connected.clone())
                .collect(),
            inner
                .servers
                .values()
                .any(|server| server.attempt.is_some()),
        );
    }

    /// The overview once it differs from `seen`.
    pub async fn overview_after(&self, seen: &Overview) -> Overview {
        let mut changes = self.published.changes();
        loop {
            let overview = self.overview().await;
            if overview != *seen || changes.changed().await.is_err() {
                return overview;
            }
        }
    }

    /// SIGKILL every local server started, without waiting. For a signal
    /// that arrives while servers start.
    pub fn kill_spawned(&self) {
        for client in self.clients.lock().unwrap().iter() {
            if let Some(client) = client.upgrade() {
                client.kill_spawned();
            }
        }
    }

    pub async fn overview(&self) -> Overview {
        let inner = self.inner.lock().await;
        let servers = inner
            .servers
            .values()
            .map(|server| ServerStatus {
                name: server.declared.name.clone(),
                source: server.declared.source.to_string(),
                target: target(server),
                state: server.state.clone(),
                tools: server
                    .connected
                    .iter()
                    .flat_map(|entry| &entry.tools)
                    .map(|tool| tool.reference.original_name.clone())
                    .collect(),
                browser_login: server.config.as_ref().is_some_and(signs_in),
                review: (server.state == State::Unapproved)
                    .then(|| Review(server.declared.clone())),
            })
            .collect();
        Overview {
            servers,
            problems: inner.problems.clone(),
        }
    }

    /// Apply the same actions as the slash command. A picker approval also
    /// checks that the declaration still matches what the user reviewed.
    pub async fn run_action(
        self: &Arc<Self>,
        action: Action,
        name: &str,
        review: Option<&Review>,
    ) -> anyhow::Result<Reply> {
        if action == Action::Login {
            return self.login(name).await;
        }
        let text = self.act(action, name, review).await?;
        Ok(Reply { text, later: None })
    }

    /// The arguments of `/mcp`.
    pub async fn command(self: &Arc<Self>, arguments: &[String]) -> anyhow::Result<Reply> {
        let done = |text: String| Reply { text, later: None };
        match arguments {
            [action, name, url] if action == "login" => {
                let waiting = self
                    .logins
                    .lock()
                    .unwrap()
                    .get(name)
                    .map(|waiting| waiting.paste.clone());
                let sent = waiting.is_some_and(|paste| paste.try_send(url.clone()).is_ok());
                if !sent {
                    anyhow::bail!("no sign-in waits for {name:?}; start with /mcp login {name}");
                }
                Ok(done(format!("{name}: signing in")))
            }
            [] => {
                let inner = self.inner.lock().await;
                Ok(done(report(&inner)))
            }
            [action, name] => {
                let Some(action) = Action::ALL.into_iter().find(|known| known.verb() == action)
                else {
                    anyhow::bail!("unknown action {action:?}; usage: {}", Action::synopsis());
                };
                self.run_action(action, name, None).await
            }
            _ => anyhow::bail!("usage: {}", Action::synopsis()),
        }
    }

    /// Start a browser sign-in. The reply's `later` waits for it.
    async fn login(self: &Arc<Self>, name: &str) -> anyhow::Result<Reply> {
        let config = {
            let inner = self.inner.lock().await;
            let server = inner
                .servers
                .get(name)
                .with_context(|| format!("no mcp server is named {name:?}"))?;
            if matches!(server.state, State::Disabled | State::Unapproved) {
                anyhow::bail!("mcp server {name:?} is not enabled and approved");
            }
            server.config.clone().filter(signs_in).with_context(|| {
                format!(
                    "mcp server {name:?} has no browser sign-in: it is local, \
                         or its entry sets an Authorization header"
                )
            })?
        };
        let McpTransport::Http { url, oauth, .. } = &config.transport else {
            anyhow::bail!("mcp server {name:?} is not an HTTP server");
        };
        let store = TokenStore::new(&self.files.tokens, name, url);
        let login = tokio::time::timeout(self.timeout, oauth::begin(url, oauth, store))
            .await
            .map_err(|_| anyhow::anyhow!("mcp server {name:?} did not answer in time"))?
            .map_err(|error| sign_in_error(name, url, &error))?;
        let (paste, pasted) = mpsc::channel(1);
        let number = self.next_login.fetch_add(1, Ordering::Relaxed);
        // Replacing an earlier sign-in drops its sender, which ends its wait.
        self.logins
            .lock()
            .unwrap()
            .insert(name.to_string(), Waiting { number, paste });
        let waiting = WaitingGuard {
            hub: Arc::clone(self),
            name: name.to_string(),
            number,
        };
        (self.open_browser)(&login.url);
        let text = format!(
            "{name}: sign in with your browser at\n{}\n\
             If the browser is on another machine, paste the address it ends on: \
             /mcp login {name} ADDRESS",
            login.url
        );
        let hub = Arc::clone(self);
        let name = name.to_string();
        let later: Pending<'static, String> = Box::pin(async move {
            // An earlier sign-in that already has its redirect still
            // finishes and reconnects, even when a later one has replaced it.
            let finished = login.finish(pasted).await;
            drop(waiting);
            if let Err(error) = finished {
                return format!("{name}: sign-in failed: {error:#}");
            }
            match hub.act(Action::Reconnect, &name, None).await {
                Ok(status) => status,
                Err(error) => format!("{name}: {error:#}"),
            }
        });
        Ok(Reply {
            text,
            later: Some(later),
        })
    }

    /// Apply a local action and wait for the connection it starts. Others
    /// can read and change the hub meanwhile.
    async fn act(
        self: &Arc<Self>,
        action: Action,
        name: &str,
        review: Option<&Review>,
    ) -> anyhow::Result<String> {
        let mut inner = self.inner.lock().await;
        if let Some(review) = review
            && inner.servers.get(name).map(|server| &server.declared) != Some(&review.0)
        {
            anyhow::bail!("mcp server {name:?} changed; review its current configuration");
        }
        let directory = inner
            .directory
            .clone()
            .context("the mcp servers have not been read yet")?;
        let server = inner
            .servers
            .get(name)
            .with_context(|| format!("no mcp server is named {name:?}"))?;
        let declared = server.declared.clone();
        let mut choices = self.load_choices()?;
        match action {
            Action::Approve => {
                if !matches!(server.state, State::Unapproved) {
                    anyhow::bail!("mcp server {name:?} does not need approval");
                }
                choice(&mut choices, &declared).approved = Some(declared.entry.clone());
                self.save_choices(&choices)?;
            }
            Action::Enable | Action::Disable => {
                let enabled = matches!(action, Action::Enable);
                if declared.source == Source::Flag {
                    if enabled {
                        inner.disabled_flags.remove(name);
                    } else {
                        inner.disabled_flags.insert(name.to_string());
                    }
                } else {
                    choice(&mut choices, &declared).enabled = Some(enabled);
                    self.save_choices(&choices)?;
                }
            }
            Action::Reconnect => {
                if matches!(server.state, State::Disabled | State::Unapproved) {
                    anyhow::bail!("mcp server {name:?} is not enabled and approved");
                }
            }
            Action::Login => unreachable!("handled before applying local actions"),
            Action::Logout => {
                let url = match server.config.as_ref().map(|config| &config.transport) {
                    Some(McpTransport::Http { url, .. }) => url,
                    _ => anyhow::bail!("mcp server {name:?} has no sign-in to remove"),
                };
                TokenStore::new(&self.files.tokens, name, url).delete()?;
            }
        }
        let next = self.plan(declared, &directory, &choices, &inner.disabled_flags);
        if let Some(previous) = inner.servers.remove(name) {
            stop(previous).await;
        }
        let server = inner.servers.entry(name.to_string()).or_insert(next);
        self.connect(name, server);
        let done = server.attempt.as_ref().map(|attempt| attempt.done.clone());
        self.publish(&inner);
        drop(inner);
        if let Some(mut done) = done {
            while done.changed().await.is_ok() {}
        }
        let inner = self.inner.lock().await;
        let status = inner
            .servers
            .get(name)
            .map_or_else(|| "removed".to_string(), status);
        Ok(format!("{name}: {status}"))
    }

    fn load_choices(&self) -> anyhow::Result<Choices> {
        let path = &self.files.choices;
        let text = match std::fs::read_to_string(path) {
            Ok(text) => text,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                return Ok(Choices::default());
            }
            Err(error) => {
                return Err(error).with_context(|| format!("cannot read {}", path.display()));
            }
        };
        serde_json::from_str(&text).with_context(|| format!("cannot read {}", path.display()))
    }

    fn save_choices(&self, choices: &Choices) -> anyhow::Result<()> {
        use std::io::Write as _;
        let path = &self.files.choices;
        let context = || format!("cannot save {}", path.display());
        let parent = path.parent().with_context(context)?;
        std::fs::create_dir_all(parent).with_context(context)?;
        // Renamed into place, so another Mote never reads half a file. An
        // approved entry may hold a token, so only the user may read it.
        let temporary = path.with_extension(format!("tmp.{}", std::process::id()));
        let mut options = std::fs::OpenOptions::new();
        options.write(true).create(true).truncate(true);
        #[cfg(unix)]
        std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
        let mut file = options.open(&temporary).with_context(context)?;
        file.write_all(&serde_json::to_vec_pretty(choices)?)
            .with_context(context)?;
        std::fs::rename(&temporary, path).with_context(context)?;
        Ok(())
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Action {
    Approve,
    Enable,
    Disable,
    Reconnect,
    Login,
    Logout,
}

impl Action {
    /// Every action, in the order `/mcp` lists them.
    pub const ALL: [Action; 6] = [
        Action::Approve,
        Action::Enable,
        Action::Disable,
        Action::Reconnect,
        Action::Login,
        Action::Logout,
    ];

    /// The word that names the action in `/mcp`.
    pub fn verb(self) -> &'static str {
        match self {
            Action::Approve => "approve",
            Action::Enable => "enable",
            Action::Disable => "disable",
            Action::Reconnect => "reconnect",
            Action::Login => "login",
            Action::Logout => "logout",
        }
    }

    /// The form of `/mcp` that takes a server name, for help and errors.
    pub fn synopsis() -> String {
        let verbs: Vec<&str> = Action::ALL.iter().map(|action| action.verb()).collect();
        format!("/mcp [{} NAME]", verbs.join("|"))
    }
}

/// Why a sign-in could not start, in one short line: a server may answer with
/// a whole web page.
fn sign_in_error(name: &str, url: &str, error: &anyhow::Error) -> anyhow::Error {
    let text = format!("{error:#}").replace(url, "its URL");
    if text.contains("registration failed") {
        return anyhow::anyhow!(
            "mcp server {name:?} does not let Mote register itself; \
             set \"oauth\": {{\"clientId\": \"…\"}} in its entry"
        );
    }
    let text = text.split('<').next().unwrap_or_default();
    let text: String = text.split_whitespace().collect::<Vec<_>>().join(" ");
    let short: String = text.chars().take(200).collect();
    anyhow::anyhow!(
        "cannot sign in to mcp server {name:?}: {}",
        short.trim_end_matches([':', ' '])
    )
}

/// Whether Mote may sign in to this server in a browser.
fn signs_in(config: &McpServerConfig) -> bool {
    matches!(&config.transport, McpTransport::Http { headers, .. } if !has_authorization(headers))
}

/// Whether a failed connection asks for a sign-in, or a new one.
fn wants_sign_in(reason: &str) -> bool {
    [
        "Auth required",
        "HTTP 401",
        "OAuth authorization required",
        "refresh token was rejected",
    ]
    .iter()
    .any(|sign| reason.contains(sign))
}

fn choice<'a>(choices: &'a mut Choices, declared: &Declared) -> &'a mut Choice {
    choices
        .files
        .entry(declared.source.to_string())
        .or_default()
        .entry(declared.name.clone())
        .or_default()
}

async fn abandon(mut attempt: Attempt) {
    attempt.task.abort();
    // Only an ended task has recorded every process it started.
    while attempt.done.changed().await.is_ok() {}
    attempt.client.kill_spawned();
    attempt.client.close().await;
}

async fn stop(server: Server) {
    if let Some(attempt) = server.attempt {
        abandon(attempt).await;
    }
    if let Some(entry) = server.connected {
        entry.client.close().await;
    }
}

fn one_line(fault: &Fault) -> String {
    let message = match fault {
        Fault::Invalid(message) => message.clone(),
        other => format!("{other:?}"),
    };
    message.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn notes(inner: &Inner) -> Vec<String> {
    let mut notes: Vec<String> = inner
        .problems
        .iter()
        .map(|problem| format!("skipped: {problem}"))
        .collect();
    for (name, server) in &inner.servers {
        match &server.state {
            State::Failed(reason) => notes.push(format!("skipped: {reason}")),
            State::Unapproved => notes.push(format!(
                "mcp server {name:?} from {} is not approved; see /mcp",
                server.declared.source
            )),
            State::NeedsSignIn => notes.push(format!(
                "mcp server {name:?} needs sign-in; type /mcp login {name}"
            )),
            State::Connecting | State::Connected | State::Disabled => {}
        }
    }
    notes
}

fn status(server: &Server) -> String {
    match &server.state {
        State::Connecting => "connecting".to_string(),
        State::Connected => {
            let count = server
                .connected
                .as_ref()
                .map_or(0, |entry| entry.tools.len());
            let unit = if count == 1 { "tool" } else { "tools" };
            format!("connected · {count} {unit}")
        }
        State::Failed(reason) => format!("failed · {reason}"),
        State::Disabled => "disabled".to_string(),
        State::Unapproved => "needs approval".to_string(),
        State::NeedsSignIn => "needs sign-in".to_string(),
    }
}

fn report(inner: &Inner) -> String {
    let mut lines = Vec::new();
    for problem in &inner.problems {
        lines.push(problem.clone());
    }
    if inner.servers.is_empty() {
        lines.push(format!(
            "No MCP servers. Add them to mcp.json in the Mote configuration directory, \
             or to {} in a project.",
            config::PROJECT_FILE
        ));
    }
    for (name, server) in &inner.servers {
        lines.push(format!("{name}  {}", status(server)));
        lines.push(format!("  from {}", server.declared.source));
        match &server.state {
            // All of it, because this is what the user approves.
            State::Unapproved => {
                lines.push(format!("  {}", server.declared.entry));
                lines.push(format!("  /mcp approve {name}"));
            }
            _ => lines.push(format!("  {}", target(server))),
        }
        if matches!(server.state, State::NeedsSignIn) {
            lines.push(format!("  /mcp login {name}"));
        }
        if let Some(entry) = &server.connected
            && !entry.tools.is_empty()
        {
            let tools: Vec<&str> = entry
                .tools
                .iter()
                .map(|tool| tool.reference.original_name.as_str())
                .collect();
            lines.push(format!("  tools: {}", tools.join(", ")));
        }
    }
    lines.join("\n")
}

/// The command or URL as written, so that a `${TOKEN}` stays a name.
fn target(server: &Server) -> String {
    let entry = &server.declared.entry;
    let text = |key: &str| entry.get(key).and_then(Value::as_str);
    if let Some(url) = text("url") {
        return url.to_string();
    }
    if let Some(command) = text("command") {
        let args = entry.get("args").and_then(Value::as_array);
        return std::iter::once(command)
            .chain(args.into_iter().flatten().filter_map(Value::as_str))
            .collect::<Vec<_>>()
            .join(" ");
    }
    match server.config.as_ref().map(|config| &config.transport) {
        Some(McpTransport::Stdio { command, args, .. }) => std::iter::once(command)
            .chain(args)
            .cloned()
            .collect::<Vec<_>>()
            .join(" "),
        _ => String::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tools::mcp::config::{PROJECT_FILE, USER_FILE};
    use serde_json::json;
    use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};

    const BOUND: Duration = Duration::from_secs(5);

    /// The entry of a local server running the shared fake in `mode`.
    fn fake(dir: &Path, name: &str, mode: &str) -> Value {
        let script = dir.join("mcp_stdio.sh");
        std::fs::write(&script, include_str!("../../../tests/support/mcp_stdio.sh")).unwrap();
        json!({
            "command": "/bin/sh",
            "args": [script, dir.join(format!("{name}.calls")), mode],
        })
    }

    fn flag(dir: &Path, name: &str, mode: &str) -> McpServerConfig {
        let declared = Declared {
            name: name.to_string(),
            source: Source::Flag,
            entry: fake(dir, name, mode),
        };
        config::resolve(&declared, dir, &|_| None).unwrap()
    }

    fn files(dir: &Path) -> McpFiles {
        McpFiles {
            user: dir.join(USER_FILE),
            choices: dir.join("choices.json"),
            tokens: dir.join("tokens"),
        }
    }

    fn write(path: &Path, servers: Value) {
        let mut config = json!({"mcpServers": null});
        config["mcpServers"] = servers;
        std::fs::write(path, config.to_string()).unwrap();
    }

    /// Read the files and wait for every server, for what the user is told.
    async fn synced(hub: &Arc<McpHub>, directory: &Path, retry: bool) -> Vec<String> {
        hub.sync(directory, retry).await.await
    }

    fn connected(hub: &McpHub) -> Vec<String> {
        let entries = hub.servers().snapshot();
        entries
            .iter()
            .map(|entry| entry.config.name.clone())
            .collect()
    }

    async fn command(hub: &Arc<McpHub>, action: &str, name: &str) -> String {
        let arguments = [action.to_string(), name.to_string()];
        hub.command(&arguments).await.unwrap().text
    }

    #[tokio::test]
    async fn broken_servers_are_left_out_and_reported_on_one_line() {
        let dir = tempfile::tempdir().unwrap();
        let mut flags: Vec<McpServerConfig> = [
            ("a-first", "ok"),
            ("b-exits", "exit-on-init"),
            ("c-garbage", "garbage"),
            ("d-schema", "bad-schema"),
            ("e-hangs", "hang-list"),
            ("f-second", "ok"),
        ]
        .into_iter()
        .map(|(name, mode)| flag(dir.path(), name, mode))
        .collect();
        flags.push(McpServerConfig {
            name: "g-missing".to_string(),
            transport: McpTransport::Stdio {
                command: "/nonexistent/mote-mcp-missing".to_string(),
                args: Vec::new(),
                env: Default::default(),
                cwd: None,
            },
            exposure: Default::default(),
            description: None,
        });
        let hub = Arc::new(McpHub::new(
            files(dir.path()),
            flags,
            Duration::from_millis(500),
        ));
        let notes = synced(&hub, dir.path(), false).await;
        assert_eq!(connected(&hub), ["a-first", "f-second"]);
        let want = [
            ("b-exits", "initialize"),
            ("c-garbage", "initialize"),
            ("d-schema", "invalid input schema"),
            ("e-hangs", "did not list its tools within"),
            ("g-missing", "failed to start"),
        ];
        assert_eq!(notes.len(), want.len(), "{notes:?}");
        for (note, (name, reason)) in notes.iter().zip(want) {
            assert!(note.starts_with("skipped: "), "{note}");
            assert!(note.contains(name) && note.contains(reason), "{note}");
            assert!(!note.contains('\n') && !note.contains("Invalid("), "{note}");
        }
    }

    /// Two servers that never list their tools are waited for together,
    /// so the start takes about one bound, not two.
    #[tokio::test]
    async fn slow_servers_start_together() {
        let dir = tempfile::tempdir().unwrap();
        let flags = vec![
            flag(dir.path(), "slow-a", "hang-list"),
            flag(dir.path(), "slow-b", "hang-list"),
        ];
        let bound = Duration::from_secs(1);
        let hub = Arc::new(McpHub::new(files(dir.path()), flags, bound));
        let started = std::time::Instant::now();
        assert_eq!(synced(&hub, dir.path(), false).await.len(), 2);
        assert!(
            started.elapsed() < bound * 3 / 2,
            "took {:?}",
            started.elapsed()
        );
    }

    #[tokio::test]
    async fn reading_the_files_does_not_wait_for_servers() {
        let dir = tempfile::tempdir().unwrap();
        let flags = vec![
            flag(dir.path(), "good", "ok"),
            flag(dir.path(), "slow", "gated"),
        ];
        let hub = Arc::new(McpHub::new(files(dir.path()), flags, BOUND));
        let told = hub.sync(dir.path(), false).await;
        let before = hub.overview().await;
        let states = |overview: &Overview| -> Vec<State> {
            overview.servers.iter().map(|s| s.state.clone()).collect()
        };
        assert_eq!(states(&before)[1], State::Connecting);
        // Another server can be changed while one still connects.
        assert!(command(&hub, "disable", "good").await.contains("disabled"));
        std::fs::write(dir.path().join("slow.calls.go"), "").unwrap();
        assert!(told.await.is_empty());
        assert_eq!(connected(&hub), ["slow"]);
        let after = hub.overview_after(&before).await;
        assert_eq!(states(&after), [State::Disabled, State::Connected]);
    }

    #[tokio::test]
    async fn every_action_verb_is_parsed() {
        let dir = tempfile::tempdir().unwrap();
        let hub = Arc::new(McpHub::new(files(dir.path()), Vec::new(), BOUND));
        synced(&hub, dir.path(), false).await;
        for verb in [
            "approve",
            "enable",
            "disable",
            "reconnect",
            "login",
            "logout",
        ] {
            let arguments = [verb.to_string(), "missing".to_string()];
            let error = hub.command(&arguments).await.err().unwrap();
            assert_eq!(
                error.to_string(),
                "no mcp server is named \"missing\"",
                "{verb}"
            );
        }
    }

    #[tokio::test]
    async fn unknown_action_and_extra_arguments_show_the_usage() {
        let dir = tempfile::tempdir().unwrap();
        let hub = Arc::new(McpHub::new(files(dir.path()), Vec::new(), BOUND));
        let unknown = ["x".to_string(), "docs".to_string()];
        let error = hub.command(&unknown).await.err().unwrap();
        assert_eq!(
            error.to_string(),
            "unknown action \"x\"; usage: /mcp [approve|enable|disable|reconnect|login|logout NAME]"
        );
        let extra = [
            "approve".to_string(),
            "docs".to_string(),
            "more".to_string(),
        ];
        let error = hub.command(&extra).await.err().unwrap();
        assert_eq!(
            error.to_string(),
            "usage: /mcp [approve|enable|disable|reconnect|login|logout NAME]"
        );
    }

    #[tokio::test]
    async fn a_server_that_is_stopped_while_it_connects_stays_stopped() {
        let dir = tempfile::tempdir().unwrap();
        let flags = vec![flag(dir.path(), "slow", "gated")];
        let hub = Arc::new(McpHub::new(files(dir.path()), flags, BOUND));
        let told = hub.sync(dir.path(), false).await;
        assert!(command(&hub, "disable", "slow").await.contains("disabled"));
        assert!(told.await.is_empty());
        assert!(connected(&hub).is_empty());

        let told = hub.sync(&dir.path().join("elsewhere"), false).await;
        hub.stop_connecting().await;
        assert!(told.await.is_empty());
        assert!(connected(&hub).is_empty());
    }

    #[tokio::test]
    async fn a_project_server_starts_only_as_approved() {
        let dir = tempfile::tempdir().unwrap();
        let project = dir.path().join(PROJECT_FILE);
        write(&project, json!({"docs": fake(dir.path(), "docs", "ok")}));
        let hub = Arc::new(McpHub::new(files(dir.path()), Vec::new(), BOUND));
        let notes = synced(&hub, dir.path(), false).await;
        assert!(notes[0].contains("is not approved"), "{notes:?}");
        assert!(connected(&hub).is_empty());
        assert!(!dir.path().join("docs.calls").exists(), "it was started");
        let report = hub.command(&[]).await.unwrap().text;
        assert!(report.contains("/mcp approve docs"), "{report}");
        assert!(report.contains("mcp_stdio.sh"), "{report}");

        assert!(command(&hub, "approve", "docs").await.contains("connected"));
        assert_eq!(connected(&hub), ["docs"]);
        let again = Arc::new(McpHub::new(files(dir.path()), Vec::new(), BOUND));
        assert!(synced(&again, dir.path(), false).await.is_empty());
        assert_eq!(connected(&again), ["docs"]);

        let mut changed = fake(dir.path(), "docs", "ok");
        changed["env"] = json!({"EXTRA": "1"});
        write(&project, json!({"docs": changed}));
        let notes = synced(&again, dir.path(), true).await;
        assert!(notes[0].contains("is not approved"), "{notes:?}");
        assert!(connected(&again).is_empty());
    }

    #[tokio::test]
    async fn picker_approval_applies_only_to_the_reviewed_declaration() {
        let dir = tempfile::tempdir().unwrap();
        let project = dir.path().join(PROJECT_FILE);
        let original = fake(dir.path(), "docs", "ok");
        write(&project, json!({"docs": original}));
        let hub = Arc::new(McpHub::new(files(dir.path()), Vec::new(), BOUND));
        synced(&hub, dir.path(), false).await;
        let overview = hub.overview().await;
        let old_review = overview.servers[0].review.as_ref().unwrap();

        let mut changed = original;
        changed["env"] = json!({"EXTRA": "1"});
        write(&project, json!({"docs": changed}));
        synced(&hub, dir.path(), true).await;
        let error = hub
            .run_action(Action::Approve, "docs", Some(old_review))
            .await
            .err()
            .unwrap();
        assert!(error.to_string().contains("changed"), "{error:#}");
        assert!(connected(&hub).is_empty());

        let current = hub.overview().await;
        let review = current.servers[0].review.as_ref().unwrap();
        assert!(
            hub.run_action(Action::Approve, "docs", Some(review))
                .await
                .unwrap()
                .text
                .contains("connected")
        );
    }

    #[tokio::test]
    async fn disabling_lasts_until_enabled_again() {
        let dir = tempfile::tempdir().unwrap();
        let mut off = fake(dir.path(), "off", "ok");
        off["enabled"] = json!(false);
        write(
            &dir.path().join(USER_FILE),
            json!({"on": fake(dir.path(), "on", "ok"), "off": off}),
        );
        let hub = Arc::new(McpHub::new(files(dir.path()), Vec::new(), BOUND));
        assert!(synced(&hub, dir.path(), false).await.is_empty());
        assert_eq!(connected(&hub), ["on"]);

        command(&hub, "disable", "on").await;
        command(&hub, "enable", "off").await;
        assert_eq!(connected(&hub), ["off"]);
        let again = Arc::new(McpHub::new(files(dir.path()), Vec::new(), BOUND));
        synced(&again, dir.path(), false).await;
        assert_eq!(connected(&again), ["off"]);
    }

    /// An MCP server over HTTP that wants `Bearer secret`, with the OAuth
    /// server that hands it out. One request per connection, answered with
    /// JSON.
    struct HttpFake {
        url: String,
        /// The grant types the token endpoint was asked for.
        grants: Arc<Mutex<Vec<String>>>,
    }

    /// `lifetime` is how many seconds the first access token lasts.
    async fn http_server(lifetime: u64) -> HttpFake {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let url = format!("{base}/mcp");
        let grants: Arc<Mutex<Vec<String>>> = Default::default();
        let seen = Arc::clone(&grants);
        tokio::spawn(async move {
            while let Ok((mut stream, _)) = listener.accept().await {
                let (base, seen) = (base.clone(), Arc::clone(&seen));
                tokio::spawn(async move {
                    let mut request = Vec::new();
                    let mut chunk = [0u8; 4096];
                    let (head, body) = loop {
                        let read = stream.read(&mut chunk).await.unwrap_or(0);
                        if read == 0 {
                            return;
                        }
                        request.extend_from_slice(&chunk[..read]);
                        let text = String::from_utf8_lossy(&request);
                        let Some((head, body)) = text.split_once("\r\n\r\n") else {
                            continue;
                        };
                        let head = head.to_ascii_lowercase();
                        let length = head
                            .lines()
                            .find_map(|line| line.strip_prefix("content-length:"))
                            .map_or(0, |value| value.trim().parse().unwrap());
                        if body.len() >= length {
                            break (head, body.to_string());
                        }
                    };
                    let path = head.split_whitespace().nth(1).unwrap_or_default();
                    let (status, extra, reply) = answer(&base, &head, path, &body, lifetime, &seen);
                    let reply = format!(
                        "HTTP/1.1 {status}\r\ncontent-type: application/json\r\n{extra}\
                         content-length: {}\r\nconnection: close\r\n\r\n{reply}",
                        reply.len()
                    );
                    let _ = stream.write_all(reply.as_bytes()).await;
                });
            }
        });
        HttpFake { url, grants }
    }

    fn answer(
        base: &str,
        head: &str,
        path: &str,
        body: &str,
        lifetime: u64,
        grants: &Mutex<Vec<String>>,
    ) -> (&'static str, String, String) {
        let ok = |value: Value| ("200 OK", String::new(), value.to_string());
        let empty = |status| (status, String::new(), String::new());
        if path.starts_with("/.well-known/oauth-protected-resource") {
            return ok(json!({"resource": format!("{base}/mcp"), "authorization_servers": [base]}));
        }
        if path == "/.well-known/oauth-authorization-server" {
            return ok(json!({
                "issuer": base,
                "authorization_endpoint": format!("{base}/authorize"),
                "token_endpoint": format!("{base}/token"),
                "registration_endpoint": format!("{base}/register"),
                "response_types_supported": ["code"],
                "code_challenge_methods_supported": ["S256"],
            }));
        }
        if path == "/register" {
            let asked: Value = serde_json::from_str(body).unwrap();
            return (
                "201 Created",
                String::new(),
                json!({"client_id": "mote-test", "redirect_uris": asked["redirect_uris"]})
                    .to_string(),
            );
        }
        if path == "/token" {
            let grant = body
                .split('&')
                .find_map(|pair| pair.strip_prefix("grant_type="))
                .unwrap_or_default();
            let mut grants = grants.lock().unwrap();
            grants.push(grant.to_string());
            let expires = if grants.len() == 1 { lifetime } else { 3600 };
            return ok(json!({
                "access_token": "secret",
                "token_type": "Bearer",
                "expires_in": expires,
                "refresh_token": "again",
            }));
        }
        if !path.starts_with("/mcp") {
            return empty("404 Not Found");
        }
        if !head.contains("authorization: bearer secret") {
            let challenge = format!(
                "www-authenticate: Bearer resource_metadata=\
                 \"{base}/.well-known/oauth-protected-resource\"\r\n"
            );
            return ("401 Unauthorized", challenge, String::new());
        }
        let message: Value = serde_json::from_str(body).unwrap_or_default();
        let result = match message["method"].as_str() {
            Some("initialize") => json!({
                "protocolVersion": message["params"]["protocolVersion"],
                "capabilities": {"tools": {}},
                "serverInfo": {"name": "http-fake", "version": "1"},
            }),
            Some("tools/list") => json!({"tools": [
                {"name": "search", "inputSchema": {"type": "object"}},
            ]}),
            Some("tools/call") => json!({
                "content": [{"type": "text", "text": "found over http"}],
            }),
            _ if head.starts_with("post") => return empty("202 Accepted"),
            _ => return empty("405 Method Not Allowed"),
        };
        ok(json!({"jsonrpc": "2.0", "id": message["id"], "result": result}))
    }

    /// What the browser is sent back to after approving the sign-in shown in
    /// `text`.
    fn redirect(text: &str) -> String {
        back_to(text, "code=granted")
    }

    /// The address the browser ends on for the sign-in shown in `text`, with
    /// `answer` in its query.
    fn back_to(text: &str, answer: &str) -> String {
        let opened = text.lines().find(|line| line.starts_with("http")).unwrap();
        let opened = reqwest::Url::parse(opened).unwrap();
        let value = |key: &str| {
            let found = opened.query_pairs().find(|(name, _)| name == key);
            found.unwrap().1.into_owned()
        };
        format!(
            "{}?{answer}&state={}",
            value("redirect_uri"),
            value("state")
        )
    }

    fn paste(name: &str, address: String) -> [String; 3] {
        ["login".to_string(), name.to_string(), address]
    }

    fn start(name: &str) -> [String; 2] {
        ["login".to_string(), name.to_string()]
    }

    /// A hub with one server, `docs`, that wants a sign-in.
    async fn signing_in_hub() -> (tempfile::TempDir, Arc<McpHub>) {
        let dir = tempfile::tempdir().unwrap();
        let fake = http_server(3600).await;
        write(
            &dir.path().join(USER_FILE),
            json!({"docs": {"url": fake.url}}),
        );
        let hub = Arc::new(McpHub::new(files(dir.path()), Vec::new(), BOUND));
        synced(&hub, dir.path(), false).await;
        (dir, hub)
    }

    /// Two sign-ins for `docs`, the first still waiting for its address.
    async fn two_sign_ins(hub: &Arc<McpHub>) -> (Reply, Reply) {
        let first = hub.command(&start("docs")).await.unwrap();
        let second = hub.command(&start("docs")).await.unwrap();
        (first, second)
    }

    #[tokio::test]
    async fn an_earlier_sign_in_finishing_keeps_a_later_one_waiting() {
        let (_dir, hub) = signing_in_hub().await;

        let first = hub.command(&start("docs")).await.unwrap();
        // The address is queued in the first sign-in before the second starts.
        let queued = hub.command(&paste("docs", redirect(&first.text))).await;
        assert_eq!(queued.unwrap().text, "docs: signing in");
        let second = hub.command(&start("docs")).await.unwrap();
        // The earlier one still finishes, and connects.
        let done = first.later.unwrap().await;
        assert_eq!(done, "docs: connected · 1 tool");

        let pasted = hub.command(&paste("docs", redirect(&second.text))).await;
        assert_eq!(pasted.unwrap().text, "docs: signing in");
        assert_eq!(second.later.unwrap().await, "docs: connected · 1 tool");
        assert!(hub.logins.lock().unwrap().is_empty());
    }

    #[tokio::test]
    async fn a_replaced_sign_in_reports_it_and_the_later_one_still_takes_its_address() {
        let (_dir, hub) = signing_in_hub().await;

        let (first, second) = two_sign_ins(&hub).await;
        let done = first.later.unwrap().await;
        assert_eq!(
            done,
            "docs: sign-in failed: another sign-in replaced this one"
        );

        let pasted = hub.command(&paste("docs", redirect(&second.text))).await;
        assert_eq!(pasted.unwrap().text, "docs: signing in");
        assert_eq!(second.later.unwrap().await, "docs: connected · 1 tool");
        assert!(hub.logins.lock().unwrap().is_empty());
    }

    #[tokio::test]
    async fn a_dropped_sign_in_leaves_the_later_one_waiting() {
        let (_dir, hub) = signing_in_hub().await;

        let (first, second) = two_sign_ins(&hub).await;
        drop(first.later);
        assert!(hub.logins.lock().unwrap().contains_key("docs"));

        let pasted = hub.command(&paste("docs", redirect(&second.text))).await;
        assert_eq!(pasted.unwrap().text, "docs: signing in");
        assert_eq!(second.later.unwrap().await, "docs: connected · 1 tool");
        assert!(hub.logins.lock().unwrap().is_empty());
    }

    #[tokio::test]
    async fn a_refused_sign_in_leaves_no_waiting_entry() {
        let (_dir, hub) = signing_in_hub().await;

        let reply = hub.command(&start("docs")).await.unwrap();
        let refused = paste("docs", back_to(&reply.text, "error=denied"));
        assert_eq!(
            hub.command(&refused).await.unwrap().text,
            "docs: signing in"
        );
        assert_eq!(
            reply.later.unwrap().await,
            "docs: sign-in failed: the server refused the sign-in: denied"
        );
        assert!(hub.logins.lock().unwrap().is_empty());
    }

    #[tokio::test]
    async fn an_abandoned_sign_in_leaves_no_waiting_entry() {
        let (_dir, hub) = signing_in_hub().await;

        let reply = hub.command(&start("docs")).await.unwrap();
        assert!(hub.logins.lock().unwrap().contains_key("docs"));
        drop(reply.later);
        assert!(hub.logins.lock().unwrap().is_empty());
    }

    #[tokio::test]
    async fn a_browser_sign_in_is_saved_refreshed_and_removed() {
        let dir = tempfile::tempdir().unwrap();
        // Expired at once, so that the next connection refreshes.
        let fake = http_server(0).await;
        write(
            &dir.path().join(USER_FILE),
            json!({"docs": {"url": fake.url}}),
        );
        let hub = Arc::new(McpHub::new(files(dir.path()), Vec::new(), BOUND));
        let notes = synced(&hub, dir.path(), false).await;
        assert_eq!(
            notes,
            ["mcp server \"docs\" needs sign-in; type /mcp login docs"]
        );

        let arguments = ["login".to_string(), "docs".to_string()];
        let reply = hub.command(&arguments).await.unwrap();
        let browser = tokio::spawn(reqwest::get(redirect(&reply.text)));
        let done = reply.later.unwrap().await;
        assert_eq!(done, "docs: connected · 1 tool");
        assert_eq!(browser.await.unwrap().unwrap().status(), 200);
        assert_eq!(connected(&hub), ["docs"]);
        assert_eq!(
            *fake.grants.lock().unwrap(),
            ["authorization_code", "refresh_token"]
        );
        for file in std::fs::read_dir(dir.path().join("tokens")).unwrap() {
            use std::os::unix::fs::PermissionsExt as _;
            let mode = file.unwrap().metadata().unwrap().permissions().mode();
            assert_eq!(mode & 0o077, 0);
        }

        // Another run uses the saved sign-in.
        let again = Arc::new(McpHub::new(files(dir.path()), Vec::new(), BOUND));
        assert!(synced(&again, dir.path(), false).await.is_empty());
        assert_eq!(connected(&again), ["docs"]);

        assert_eq!(
            command(&again, "logout", "docs").await,
            "docs: needs sign-in"
        );
        assert!(connected(&again).is_empty());
    }

    /// For a browser on another machine, which cannot reach the callback.
    #[tokio::test]
    async fn a_pasted_address_finishes_the_sign_in() {
        let dir = tempfile::tempdir().unwrap();
        let fake = http_server(3600).await;
        write(
            &dir.path().join(USER_FILE),
            json!({"docs": {"url": fake.url}}),
        );
        let hub = Arc::new(McpHub::new(files(dir.path()), Vec::new(), BOUND));
        synced(&hub, dir.path(), false).await;
        let arguments = ["login".to_string(), "docs".to_string()];
        let reply = hub.command(&arguments).await.unwrap();
        let waiting = tokio::spawn(reply.later.unwrap());
        let pasted = [
            "login".to_string(),
            "docs".to_string(),
            redirect(&reply.text),
        ];
        hub.command(&pasted).await.unwrap();
        assert_eq!(waiting.await.unwrap(), "docs: connected · 1 tool");
    }

    #[tokio::test]
    async fn an_http_server_gets_the_headers_and_answers_calls() {
        let dir = tempfile::tempdir().unwrap();
        let url = http_server(3600).await.url;
        write(
            &dir.path().join(USER_FILE),
            json!({
                "good": {"url": url, "headers": {"Authorization": "Bearer secret"}},
                "refused": {"url": url},
            }),
        );
        let hub = Arc::new(McpHub::new(files(dir.path()), Vec::new(), BOUND));
        let notes = synced(&hub, dir.path(), false).await;
        assert_eq!(connected(&hub), ["good"], "{notes:?}");
        assert_eq!(notes.len(), 1, "{notes:?}");
        assert!(notes[0].contains("\"refused\""), "{notes:?}");
        assert!(
            !notes[0].contains("rmcp::") && !notes[0].contains(&url),
            "{notes:?}"
        );
        let entry = hub.servers().snapshot().remove(0);
        let text = entry
            .client
            .invoke(
                &entry.config,
                &entry.tools[0].reference,
                json!({}),
                &crate::contracts::CancelToken::new(),
            )
            .await
            .unwrap();
        assert_eq!(text, "found over http");
    }
}
