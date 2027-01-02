//! `mote` binary: interactive terminal and headless entry points over
//! the in-process session adapter.
//!
//! Both entry points share one session and the selected command
//! registry (`src/clients/local.rs`). The TUI and JSON server drive it
//! through `SessionPort`; headless line mode submits literal lines as turns. An explicit
//! `--connection NAME --model ID` selects that provider route
//! exactly, until the user picks another model; otherwise a resumed
//! session's saved model choice takes precedence over the saved
//! default. Without a connected model there is no route: the
//! terminal keeps prompts until one is connected, and headless
//! prompts fail. Saved routes may read stored credentials or reach
//! their provider. There is no fallback between routes. Run `--help`
//! for flags.

use anyhow::Context as _;
use std::io::{self, BufRead, Write};
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::Arc;
use std::time::Duration;

use clap::{CommandFactory, Parser};
use mote::clients::json::client::Program;
use mote::clients::json::server::{self, ServeError, Work};
use mote::clients::local::{LocalClient, LocalConfig, ProviderActions};
use mote::clients::tui::picker::model_label;
use mote::clients::tui::render::report::{countdown_seconds, fault_report, retry_line};
use mote::clients::tui::{ColorCapability, LoopConfig, run_real_with_startup_lines_and_theme};
use mote::commands::{COMMAND_MCP, COMMAND_PROMPT, COMMAND_RETRY};
use mote::contracts::{
    CancelToken, Event, Fault, InvokeOutcome, NoticeLevel, Observe, Pending, Preview, TurnId,
};
use mote::paths::AppPaths;
use mote::providers::auth::{AuthFailure, SiwcBackend};
use mote::providers::catalog::BuiltinConnection;
use mote::providers::catalog::management::ModelKey;
use mote::providers::effort::EffortChoice;
use mote::providers::endpoints::{CONNECTIONS_FILE, Endpoints};
use mote::providers::openai::OpenAiDecoder;
use mote::providers::transport::{ReqwestTransport, http_client};
use mote::providers::{ProviderDecoder, Transport};
use mote::session::catalog::{SessionMatch, find_session};
use mote::tools::ToolOptions;
use mote::tools::mcp::config::USER_FILE;
use mote::tools::mcp::hub::{McpFiles, McpHub};
use mote::tools::mcp::oauth::open_in_browser;
use mote::tools::mcp::{CONNECT_TIMEOUT, McpServerConfig, McpTransport};
use tokio::signal::unix::{Signal, SignalKind, signal};

mod launcher;
#[cfg(test)]
#[path = "launcher/tests.rs"]
mod launcher_tests;

/// An explicit production provider route ([`Cli::connection`]).
#[derive(Clone, Debug, PartialEq, Eq)]
enum ConnectionArg {
    BuiltIn(BuiltinConnection),
    /// A name from `connections.json`, checked once the file is read.
    Configured(String),
}

impl ConnectionArg {
    fn parse(value: &str) -> ConnectionArg {
        match BuiltinConnection::from_id(value) {
            Some(connection) => ConnectionArg::BuiltIn(connection),
            None => ConnectionArg::Configured(value.to_string()),
        }
    }
    fn connection_id(&self) -> &str {
        match self {
            ConnectionArg::BuiltIn(connection) => connection.id(),
            ConnectionArg::Configured(name) => name,
        }
    }
}

/// How this run reads input and writes answers.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Frontend {
    /// The interactive terminal.
    Terminal,
    /// `--headless`: previews and endings on stdout, one turn per input.
    Lines(LinesInput),
    /// `--headless --json`: another program drives the session. See
    /// [`mote::clients::json`].
    Json(JsonInput),
}

impl Frontend {
    fn headless(&self) -> bool {
        !matches!(self, Frontend::Terminal)
    }
}

/// What a `--headless` run does until it ends.
#[derive(Debug, Clone, PartialEq, Eq)]
enum LinesInput {
    /// One turn per non-empty stdin line; `/retry` tries again and `/quit`
    /// exits.
    Stdin,
    /// Run one turn from this text and exit.
    Prompt(String),
    /// Invoke one command through the registry and exit.
    Invoke {
        name: String,
        arguments: Vec<String>,
    },
}

/// What a `--headless --json` run is asked for.
#[derive(Debug, Clone, PartialEq, Eq)]
enum JsonInput {
    /// Requests arrive as JSON lines on stdin.
    Requests,
    /// Run one prompt and write only its events.
    Prompt(String),
}

#[derive(Debug)]
struct Cli {
    store: Option<PathBuf>,
    dir: PathBuf,
    init: Option<PathBuf>,
    home: Option<PathBuf>,
    session: Option<String>,
    new: Option<String>,
    continue_latest: bool,
    /// `Some("")` when `--resume` was given without a value.
    resume: Option<String>,
    frontend: Frontend,
    connection: Option<ConnectionArg>,
    model: Option<String>,
    login: Option<String>,
    account: Option<String>,
    effort: Option<EffortChoice>,
    identity: Option<String>,
    list_models: bool,
    mcp_servers: Vec<McpServerConfig>,
    hide_tools: Vec<String>,
}

/// Parse one `--mcp NAME=["program","arg",...]` value. The
/// array is the stdio command argv exactly as written (no shell
/// parsing, so arguments may contain spaces). Names are validated
/// here — before anything is spawned — mirroring the MCP client's
/// own rules: non-empty, unique, no `__` qualifier, and not ending
/// in `_`, so a qualified `<server>__<tool>` name always splits
/// unambiguously.
fn parse_mcp_spec(value: &str, existing: &[McpServerConfig]) -> anyhow::Result<McpServerConfig> {
    let (name, argv_json) = value
        .split_once('=')
        .with_context(|| format!("--mcp needs NAME=[\"program\",\"arg\",...], got {value:?}"))?;
    if name.is_empty() || name.contains("__") || name.ends_with('_') {
        anyhow::bail!(
            "ambiguous mcp server name {name:?}: must be non-empty, \
             contain no \"__\", and not end with '_'"
        );
    }
    if existing.iter().any(|config| config.name == name) {
        anyhow::bail!("duplicate mcp server name {name:?}");
    }
    let argv: Vec<String> = serde_json::from_str(argv_json).map_err(|error| {
        anyhow::anyhow!(
            "--mcp for server {name:?} needs a JSON array of strings \
             ([\"program\",\"arg\",...]): {error}"
        )
    })?;
    let (command, args) = argv
        .split_first()
        .with_context(|| format!("--mcp for server {name:?} needs a non-empty command"))?;
    if command.is_empty() {
        anyhow::bail!("--mcp for server {name:?} needs a non-empty command");
    }
    Ok(McpServerConfig {
        name: name.to_string(),
        transport: McpTransport::Stdio {
            command: command.clone(),
            args: args.to_vec(),
            env: Default::default(),
            cwd: None,
        },
        exposure: Default::default(),
        description: None,
    })
}

/// The `--mcp` value that gives `config`.
fn mcp_spec(config: &McpServerConfig) -> Option<String> {
    let McpTransport::Stdio { command, args, .. } = &config.transport else {
        return None;
    };
    let argv: Vec<&String> = std::iter::once(command).chain(args).collect();
    Some(format!("{}={}", config.name, serde_json::json!(argv)))
}

/// How a plugin starts another Mote like this one: the same plugins and tools,
/// but not the session, its model or where it is kept.
fn same_program(cli: &Cli) -> anyhow::Result<Program> {
    let path = std::env::current_exe().context("cannot find the running program")?;
    let mut args = Vec::new();
    let mut add = |name: &str, value: String| args.extend([name.to_string(), value]);
    for (name, path) in [("--init", &cli.init), ("--home", &cli.home)] {
        if let Some(path) = path {
            let path = path
                .to_str()
                .with_context(|| format!("{name} is not valid text: {}", path.display()))?;
            add(name, path.to_string());
        }
    }
    for spec in cli.mcp_servers.iter().filter_map(mcp_spec) {
        add("--mcp", spec);
    }
    for name in &cli.hide_tools {
        add("--hide-tool", name.clone());
    }
    Ok(Program { path, args })
}

fn parse_cli() -> anyhow::Result<Option<Cli>> {
    parse_cli_from(std::env::args().skip(1))
}

#[derive(Debug, Parser)]
#[command(
    name = "mote",
    about = "Persistent session client",
    version = env!("MOTE_VERSION"),
    args_override_self = true,
    after_help = "\
Updates:
  Run `mote update` to install the newest release and update the plugins.

Plugin repositories:
  Run `mote plugins --help` to list, check, install, update, restore or clean plugins.

Per-user files:
  config  $XDG_CONFIG_HOME/mote or ~/.config/mote
          settings.json, theme.json, init.lua, mcp.json and connections.json
          for your own OpenAI- or Anthropic-compatible endpoints
  data    $XDG_DATA_HOME/mote or ~/.local/share/mote
          saved sessions, ChatGPT accounts, and private API-key credentials
  cache   $XDG_CACHE_HOME/mote or ~/.cache/mote
          cached model catalogs, and when Mote last looked for a release"
)]
struct CliArgs {
    /// Run the interactive terminal (default).
    #[arg(long, action = clap::ArgAction::SetTrue, overrides_with = "headless")]
    interactive: bool,
    /// Read literal prompts from stdin, one turn per non-empty line; '/quit' exits.
    /// With --prompt, run a single turn and exit.
    #[arg(long, action = clap::ArgAction::SetTrue, overrides_with = "interactive")]
    headless: bool,
    /// Headless only: read requests from stdin and write answers and live events
    /// to stdout, one JSON object per line. With --prompt, only write the events.
    #[arg(long, action = clap::ArgAction::SetTrue, conflicts_with = "invoke")]
    json: bool,
    /// Session store root (default: $XDG_DATA_HOME/mote/sessions or
    /// ~/.local/share/mote/sessions).
    #[arg(long, value_name = "DIR", allow_hyphen_values = true)]
    store: Option<PathBuf>,
    /// Working directory recorded for new sessions, resolved to an absolute path
    /// (created if needed; default: current directory).
    #[arg(long, value_name = "DIR", allow_hyphen_values = true)]
    dir: Option<PathBuf>,
    /// Plugin init file (Lua { "./plugin.lua", ... }). Defaults to
    /// $XDG_CONFIG_HOME/mote/init.lua (~/.config/mote/init.lua) when present.
    #[arg(long, value_name = "PATH", allow_hyphen_values = true)]
    init: Option<PathBuf>,
    /// Home directory for plugins and for what Mote reads there, such as
    /// AGENTS.md (default: yours).
    #[arg(long, value_name = "DIR", allow_hyphen_values = true)]
    home: Option<PathBuf>,
    /// Resume session ID from the store.
    #[arg(
        long,
        value_name = "ID",
        allow_hyphen_values = true,
        conflicts_with = "new"
    )]
    session: Option<String>,
    /// Create a new session with this ID (default: generate an s-<pid>-<time> ID).
    #[arg(
        long,
        value_name = "ID",
        allow_hyphen_values = true,
        conflicts_with = "session"
    )]
    new: Option<String>,
    /// Resume the most recently used session of the working directory.
    #[arg(long = "continue", short = 'c', action = clap::ArgAction::SetTrue,
        conflicts_with_all = ["session", "new", "resume"])]
    continue_latest: bool,
    /// Choose a saved session from a list, or resume the one with this ID or name.
    /// With --headless, NAME is required.
    #[arg(long, short = 'r', value_name = "NAME", num_args = 0..=1, default_missing_value = "",
        conflicts_with_all = ["session", "new"])]
    resume: Option<String>,
    /// Headless only: run TEXT as one turn, then exit.
    #[arg(
        long,
        value_name = "TEXT",
        allow_hyphen_values = true,
        conflicts_with = "invoke"
    )]
    prompt: Option<String>,
    /// Headless only: invoke command NAME through the registry (separate from
    /// literal --prompt turns) and exit. NAME may include the leading '/'.
    #[arg(long, value_name = "NAME", allow_hyphen_values = true)]
    invoke: Option<String>,
    /// One argument for --invoke; repeatable.
    #[arg(long, allow_hyphen_values = true, requires = "invoke", action = clap::ArgAction::Append)]
    arg: Vec<String>,
    /// Configure an MCP server over stdio; repeatable. The JSON array is the
    /// command argv (no shell parsing). NAME must be non-empty, unique, contain
    /// no "__", and not end in '_'.
    #[arg(long, value_name = "NAME=[\"program\",\"arg\",...]", allow_hyphen_values = true,
        action = clap::ArgAction::Append)]
    mcp: Vec<String>,
    /// Hide the named tool from the model; repeatable.
    #[arg(long, value_name = "NAME", allow_hyphen_values = true, action = clap::ArgAction::Append)]
    hide_tool: Vec<String>,
    /// Production provider route: api-key, chatgpt, anthropic, opencode-go, or a
    /// name from connections.json. Requires --model ID; there is no fallback to
    /// another route. The model is used in every session of the run until you
    /// pick another one. Without --connection, a resumed session's saved model
    /// choice or the saved default is used. With neither, connect one with
    /// /login; a headless prompt then fails. api-key, anthropic and opencode-go
    /// read their stored key or the matching environment variable. chatgpt never
    /// reads either API key.
    #[arg(
        long,
        value_name = "NAME",
        allow_hyphen_values = true,
        requires = "model"
    )]
    connection: Option<String>,
    /// Provider model ID for --connection. For chatgpt the ID must be discovered
    /// for the signed-in account.
    #[arg(
        long,
        value_name = "ID",
        allow_hyphen_values = true,
        requires = "connection"
    )]
    model: Option<String>,
    /// Browser sign-in for ChatGPT (siwc). The credential is stored in the
    /// per-user data directory ($XDG_DATA_HOME/mote or ~/.local/share/mote),
    /// independent of this project. Exits after sign-in unless
    /// --connection/--model or --list-models are also given.
    #[arg(long, value_name = "chatgpt", allow_hyphen_values = true)]
    login: Option<String>,
    /// Pin this run/login to the stored ChatGPT account ID (chatgpt routes only).
    #[arg(long, value_name = "ID", allow_hyphen_values = true)]
    account: Option<String>,
    /// Launch-only reasoning effort for the initial session activation: off,
    /// minimal, low, medium, high, xhigh, max, or default. Not saved, and not
    /// applied to a later resume or fork. An unsupported level fails before
    /// the session opens.
    #[arg(long, value_name = "LEVEL", allow_hyphen_values = true)]
    effort: Option<String>,
    /// Who the agent is, in place of the opening lines of Mote's system
    /// prompt. Not saved with the session.
    #[arg(long, value_name = "TEXT", allow_hyphen_values = true)]
    identity: Option<String>,
    /// List configured models (cached ChatGPT models plus local key-backed
    /// entries) without opening a session, refreshing discovery first.
    #[arg(long, visible_alias = "models", action = clap::ArgAction::SetTrue)]
    list_models: bool,
}

fn parse_cli_from(args: impl Iterator<Item = String>) -> anyhow::Result<Option<Cli>> {
    let parsed = match CliArgs::try_parse_from(std::iter::once("mote".to_string()).chain(args)) {
        Ok(parsed) => parsed,
        Err(error)
            if matches!(
                error.kind(),
                clap::error::ErrorKind::DisplayHelp | clap::error::ErrorKind::DisplayVersion
            ) =>
        {
            error.print()?;
            return Ok(None);
        }
        Err(error) => return Err(error.into()),
    };
    validate_cli(parsed).map(Some).map_err(|error| {
        CliArgs::command()
            .error(
                clap::error::ErrorKind::ValueValidation,
                format!("{error:#}"),
            )
            .into()
    })
}

/// The frontend these flags ask for. The flags only a headless run reads need
/// `--headless`, and each kind of headless run accepts only what it can do.
fn frontend(
    headless: bool,
    json: bool,
    prompt: Option<String>,
    invoke: Option<String>,
    arguments: Vec<String>,
) -> anyhow::Result<Frontend> {
    // Validate the effective mode after clap applies the last override.
    // A clap requirement alone can accept an overridden --headless.
    if !headless {
        if prompt.is_some() {
            anyhow::bail!("--prompt is only valid with --headless");
        }
        if json {
            anyhow::bail!("--json is only valid with --headless");
        }
        if invoke.is_some() {
            anyhow::bail!("--invoke is only valid with --headless");
        }
        return Ok(Frontend::Terminal);
    }
    if json {
        if invoke.is_some() {
            anyhow::bail!("--json cannot be combined with --invoke");
        }
        return Ok(Frontend::Json(match prompt {
            Some(text) => JsonInput::Prompt(text),
            None => JsonInput::Requests,
        }));
    }
    // Clap makes --invoke and --prompt mutually exclusive.
    Ok(Frontend::Lines(if let Some(name) = invoke {
        LinesInput::Invoke { name, arguments }
    } else if let Some(text) = prompt {
        LinesInput::Prompt(text)
    } else {
        LinesInput::Stdin
    }))
}

fn validate_cli(parsed: CliArgs) -> anyhow::Result<Cli> {
    let frontend = frontend(
        parsed.headless,
        parsed.json,
        parsed.prompt,
        parsed.invoke,
        parsed.arg,
    )?;
    let mut cli = Cli {
        store: parsed.store,
        dir: parsed.dir.unwrap_or_else(|| PathBuf::from(".")),
        init: parsed.init,
        home: parsed.home,
        session: parsed.session,
        new: parsed.new,
        continue_latest: parsed.continue_latest,
        resume: parsed.resume,
        frontend,
        connection: parsed.connection.as_deref().map(ConnectionArg::parse),
        model: parsed.model,
        login: parsed.login,
        account: parsed.account,
        effort: parsed
            .effort
            .as_deref()
            .map(mote::commands::parse_effort_choice)
            .transpose()?,
        identity: parsed.identity,
        list_models: parsed.list_models,
        mcp_servers: Vec::new(),
        hide_tools: parsed.hide_tool,
    };
    for value in parsed.mcp {
        let config = parse_mcp_spec(&value, &cli.mcp_servers)?;
        cli.mcp_servers.push(config);
    }
    for value in &cli.hide_tools {
        if value.trim().is_empty() {
            anyhow::bail!("--hide-tool needs a tool name");
        }
    }
    if cli
        .identity
        .as_deref()
        .is_some_and(|text| text.trim().is_empty())
    {
        anyhow::bail!("--identity needs a text");
    }
    if cli.model.as_deref() == Some("") {
        anyhow::bail!("--model needs a non-empty model id");
    }
    if let Some(login) = &cli.login {
        if login != "chatgpt" {
            anyhow::bail!("--login only supports chatgpt");
        }
        if let Some(connection) = &cli.connection
            && *connection != ConnectionArg::BuiltIn(BuiltinConnection::ChatGpt)
        {
            anyhow::bail!(
                "--login chatgpt cannot be combined with --connection {}",
                connection.connection_id()
            );
        }
    }
    if cli.account.as_deref() == Some("") {
        anyhow::bail!("--account needs a non-empty account id");
    }
    if cli.account.is_some()
        && cli.connection != Some(ConnectionArg::BuiltIn(BuiltinConnection::ChatGpt))
        && cli.login.is_none()
    {
        anyhow::bail!("--account is only valid with --connection chatgpt");
    }
    if cli.frontend.headless() && cli.resume.as_deref() == Some("") {
        anyhow::bail!("--resume needs a session ID or name with --headless");
    }
    Ok(cli)
}

fn siwc_backend(data_root: &Path) -> anyhow::Result<Arc<SiwcBackend>> {
    Ok(Arc::new(SiwcBackend::private_files("mote", data_root)?))
}

fn production_deps(endpoints: Arc<Endpoints>) -> anyhow::Result<launcher::ClientDeps> {
    let transport: Arc<dyn Transport> =
        Arc::new(ReqwestTransport::new(endpoints).map_err(|error| {
            let code = error
                .into_model_error()
                .code
                .as_deref()
                .unwrap_or("http_client_failed")
                .to_string();
            anyhow::anyhow!("failed to build the HTTP client ({code})")
        })?);
    let decoder: Arc<dyn ProviderDecoder> = Arc::new(OpenAiDecoder::new());
    Ok(launcher::ClientDeps { transport, decoder })
}

/// HTTP client for the Anthropic adapter, which owns its send. It uses the
/// production transport's policy, so the same no-double-submit guarantees
/// hold.
fn anthropic_http_client(read_timeout: std::time::Duration) -> anyhow::Result<reqwest::Client> {
    http_client(read_timeout)
        .map_err(|_| anyhow::anyhow!("failed to build the HTTP client (http_client_failed)"))
}

/// Browser sign-in (`--login chatgpt`): start the siwc flow (returning
/// sign-in for `--account`/the selected account, else a new
/// registration), open the browser directly, wait for completion, and
/// persist the selection. Returns the signed-in account id for pinning
/// a same-process run.
/// The sign-in link is secret-bearing and must never be rendered.
fn browser_open_error(failure: &AuthFailure) -> String {
    format!(
        "could not open a browser for ChatGPT sign-in ({}); ensure a browser is available and retry",
        failure.code
    )
}

async fn run_login(account: Option<&str>, paths: &AppPaths) -> anyhow::Result<String> {
    paths.ensure_data_parent()?;
    let backend = siwc_backend(&paths.data)?;
    let cancel = CancelToken::new();
    let begin_id: Option<String> = match account {
        Some(id) => Some(id.to_string()),
        None => backend
            .selected_account(cancel.clone())
            .await?
            .map(|record| record.account_id),
    };
    let attempt = backend.begin_login(begin_id.as_deref())?;
    attempt
        .open_browser()
        .map_err(|failure| anyhow::Error::msg(browser_open_error(&failure)))?;
    let record = attempt
        .finish(cancel.clone(), std::time::Duration::from_secs(300))
        .await?;
    backend
        .select_account(Some(&record.account_id), cancel)
        .await?;
    eprintln!(
        "mote: signed in to ChatGPT (account {}); pass --account {} to pin this account",
        record.account_id, record.account_id
    );
    Ok(record.account_id)
}

// ---------------------------------------------------------------------------
// Entry points.
// ---------------------------------------------------------------------------

/// Headless observer: stream previews to stdout, mark endings.
/// (Interactive mode observes nothing here — the terminal renders
/// the same events itself and stdout belongs to the inline UI.)
fn headless_observe() -> Observe {
    Arc::new(move |_turn: TurnId, event: Event| {
        let mut stdout = io::stdout().lock();
        match &event {
            Event::Preview(Preview::Text(text)) => {
                let _ = write!(stdout, "{text}");
                let _ = stdout.flush();
            }
            Event::Completed(_) => {
                let _ = writeln!(stdout);
            }
            Event::Interrupted(_) => {
                let _ = writeln!(stdout, " [interrupted]");
            }
            // The error itself goes to stderr when the run ends.
            Event::Failed(_) => {
                let _ = writeln!(stdout);
            }
            Event::Retrying(Some(wait)) => {
                // Stderr may be a terminal that closed: `eprintln!` would panic.
                let line = retry_line(wait, countdown_seconds(wait.delay));
                let _ = writeln!(io::stderr(), "mote: {line}");
            }
            _ => {}
        }
    })
}

/// Resolve `--dir` to an absolute, canonical path (creating it if
/// needed) so the directory recorded for new sessions stays valid
/// regardless of the process working directory later.
fn absolute_dir(dir: &Path) -> anyhow::Result<PathBuf> {
    std::fs::create_dir_all(dir)
        .with_context(|| format!("cannot create directory {}", dir.display()))?;
    let absolute = if dir.is_absolute() {
        dir.to_path_buf()
    } else {
        std::env::current_dir()
            .context("cannot read current directory")?
            .join(dir)
    };
    absolute
        .canonicalize()
        .with_context(|| format!("cannot resolve directory {}", dir.display()))
}

/// What a failed command, prompt or request says: one readable message with
/// no debug dump. A model fault keeps its report but not the commands only a
/// terminal could run.
fn fault_error(fault: &Fault) -> anyhow::Error {
    anyhow::Error::msg(fault_message(fault))
}

fn fault_message(fault: &Fault) -> String {
    match fault {
        Fault::NoModel(reason) => format!(
            "{reason}. Run `mote` and use /login to connect one, \
             or pass --connection NAME --model ID"
        ),
        Fault::Invalid(message) => one_line(message),
        Fault::Extension { owner, message } => one_line(&format!(
            "{owner}: {}",
            mote::extensions::host::without_traceback(message)
        )),
        other => match fault_report(other) {
            Some(report) => report.without_next(),
            None => format!("{other:?}"),
        },
    }
}

/// A message that may span a few lines, put on one.
fn one_line(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Read stdin line by line, until `line` gives nothing. On a thread, because
/// a read of stdin cannot be cancelled and would keep the runtime from
/// closing.
fn read_stdin<T: Send + 'static>(
    line: fn(io::Result<String>) -> Option<T>,
) -> tokio::sync::mpsc::Receiver<T> {
    let (send, lines) = tokio::sync::mpsc::channel(16);
    std::thread::spawn(move || {
        for line in io::stdin().lock().lines().map_while(line) {
            if send.blocking_send(line).is_err() {
                break;
            }
        }
    });
    lines
}

/// Plugin failures already printed, so each is printed once as it happens.
struct Told<'a> {
    headless: &'a LocalClient,
    known: usize,
}

impl<'a> Told<'a> {
    fn new(headless: &'a LocalClient) -> Told<'a> {
        Told {
            headless,
            known: headless.diagnostics().len(),
        }
    }

    /// Print the plugin callbacks that failed since last time. Stderr may be a
    /// closed terminal: `eprintln!` would panic.
    fn tell(&mut self) {
        let known = self.headless.diagnostics();
        for diagnostic in known.iter().skip(self.known) {
            let _ = writeln!(io::stderr(), "{}", diagnostic_line(diagnostic));
        }
        self.known = known.len();
    }
}

/// A headless run to its end: a signal stops what runs, and a turn it
/// interrupts is saved first.
async fn run_headless(
    headless: &Arc<LocalClient>,
    frontend: &Frontend,
    output: Option<std::fs::File>,
) -> anyhow::Result<()> {
    let mut told = Told::new(headless);
    match frontend {
        Frontend::Lines(input) => lines_until_stopped(headless, input, &mut told).await,
        Frontend::Json(input) => {
            let output = output.context("a json run needs its stdout")?;
            json_until_stopped(headless, input, output, &mut told).await
        }
        Frontend::Terminal => unreachable!("the terminal has its own run"),
    }
}

/// Do `work` until it ends or Mote is asked to stop, as one of
/// [`STOP_SIGNALS`] does. A turn that runs then is interrupted and saved.
async fn lines_until_stopped(
    headless: &Arc<LocalClient>,
    input: &LinesInput,
    told: &mut Told<'_>,
) -> anyhow::Result<()> {
    let mut signals = StopSignals::catch()?;
    let work = run_lines(headless, input, told);
    tokio::pin!(work);
    tokio::select! {
        outcome = &mut work => {
            signals.release(&STOP_SIGNALS);
            return outcome;
        }
        () = signals.received() => {}
    }
    // A second interrupt or terminate signal can end the process at once.
    // Keep SIGHUP caught through the caller's cleanup: a closing terminal
    // can send it twice.
    signals.release(&[libc::SIGINT, libc::SIGTERM]);
    // The turn is part of work, so it can only end while that goes on.
    if headless.is_busy() {
        tokio::select! {
            () = headless.shutdown() => {}
            _ = &mut work => {}
        }
    }
    Err(anyhow::anyhow!(STOPPED))
}

/// `--headless`: one registry command, one prompt or prompts from stdin.
async fn run_lines(
    headless: &LocalClient,
    input: &LinesInput,
    told: &mut Told<'_>,
) -> anyhow::Result<()> {
    // A session of another directory has servers of its own to wait for.
    headless.mcp_settled().await;
    match input {
        LinesInput::Invoke { name, arguments } => invoke(headless, name, arguments).await,
        LinesInput::Prompt(text) => {
            let outcome = headless.turn(text.clone()).await;
            told.tell();
            outcome.map_err(|fault| fault_error(&fault))?;
            Ok(())
        }
        LinesInput::Stdin => {
            let mut lines = read_stdin(Some);
            while let Some(line) = lines.recv().await {
                let line = line?;
                let line = line.trim();
                if line.is_empty() {
                    continue;
                }
                if line == "/quit" {
                    break;
                }
                // A fault (in particular a failed save) exits the headless
                // client, matching the interactive client's fatal path.
                let outcome = if line == "/retry" {
                    headless.retry().await
                } else {
                    headless.turn(line.to_string()).await
                };
                told.tell();
                outcome.map_err(|fault| fault_error(&fault))?;
            }
            Ok(())
        }
    }
}

/// `--invoke NAME`: one command through the registry, never as literal prompt
/// text, so scripts can drive `/fork`, `/compact`, `/reload` and plugin
/// commands without a model turn.
async fn invoke(headless: &LocalClient, name: &str, arguments: &[String]) -> anyhow::Result<()> {
    let display = name.trim_start_matches('/');
    if display == COMMAND_RETRY && arguments.is_empty() {
        return headless.retry().await.map_err(|fault| fault_error(&fault));
    }
    if display == COMMAND_PROMPT && arguments.is_empty() {
        println!(
            "{}",
            headless
                .system_prompt()
                .await
                .map_err(|fault| fault_error(&fault))?
        );
        return Ok(());
    }
    if display == COMMAND_MCP {
        let reply = headless
            .mcp_command(arguments)
            .await
            .map_err(|fault| fault_error(&fault))?;
        println!("{}", reply.text);
        // This program waits for a sign-in, or it would be lost.
        if let Some(later) = reply.later {
            println!("{}", later.await);
        }
        return Ok(());
    }
    match headless
        .invoke_command(name, arguments.to_vec())
        .await
        .map_err(|fault| fault_error(&fault))?
    {
        InvokeOutcome::Handled => {
            println!("/{display}: handled");
            Ok(())
        }
        InvokeOutcome::MissingArgs => anyhow::bail!("/{display} needs arguments"),
        InvokeOutcome::Unavailable => anyhow::bail!("/{display} unavailable"),
    }
}

/// Keep stdout for this program alone. Whatever else prints from now on,
/// child processes included, goes to stderr.
fn take_stdout() -> anyhow::Result<std::fs::File> {
    use std::os::fd::FromRawFd;
    // SAFETY: both calls only take descriptor numbers, and the new descriptor
    // has no other owner.
    unsafe {
        let own = libc::fcntl(libc::STDOUT_FILENO, libc::F_DUPFD_CLOEXEC, 3);
        if own < 0 || libc::dup2(libc::STDERR_FILENO, libc::STDOUT_FILENO) < 0 {
            anyhow::bail!("cannot use stdout: {}", io::Error::last_os_error());
        }
        Ok(std::fs::File::from_raw_fd(own))
    }
}

/// Resolves once nothing can read `output` any more. A program that crashed
/// leaves its pipe like this, and a long tool call writes nothing that would
/// notice.
async fn reader_gone(output: std::os::fd::RawFd) {
    loop {
        tokio::time::sleep(Duration::from_secs(1)).await;
        let mut pipe = libc::pollfd {
            fd: output,
            // macOS reports a closed reader only when asked to.
            events: libc::POLLHUP,
            revents: 0,
        };
        // SAFETY: one valid entry, and a zero timeout returns at once.
        let ready = unsafe { libc::poll(&mut pipe, 1, 0) };
        if ready > 0 && pipe.revents & (libc::POLLERR | libc::POLLHUP) != 0 {
            return;
        }
    }
}

/// `--headless --json`: another program drives the session, and the end of
/// its input or a signal stops it.
async fn json_until_stopped(
    headless: &Arc<LocalClient>,
    input: &JsonInput,
    output: std::fs::File,
    told: &mut Told<'_>,
) -> anyhow::Result<()> {
    use std::os::fd::AsRawFd;
    let watched = output.try_clone()?;
    let mut signals = StopSignals::catch()?;
    let work = match input {
        JsonInput::Prompt(text) => Work::Prompt(text.clone()),
        JsonInput::Requests => Work::Requests(read_stdin(Result::ok)),
    };
    let outcome = server::serve(headless.clone(), work, output, async {
        tokio::select! {
            () = signals.received() => {}
            () = reader_gone(watched.as_raw_fd()) => {}
        }
    })
    .await;
    told.tell();
    signals.release(&STOP_SIGNALS);
    outcome.map_err(|error| match error {
        ServeError::Session(Fault::Cancelled) => anyhow::anyhow!(STOPPED),
        ServeError::Session(fault) => fault_error(&fault),
        error => error.into(),
    })
}

/// Signals that ask Mote to stop. A terminal that closes sends SIGHUP.
const STOP_SIGNALS: [libc::c_int; 3] = [libc::SIGINT, libc::SIGTERM, libc::SIGHUP];

/// Why Mote ended, after one of [`STOP_SIGNALS`].
const STOPPED: &str = "stopped";

/// The current actions for [`STOP_SIGNALS`].
fn signal_actions() -> Vec<libc::sigaction> {
    STOP_SIGNALS
        .iter()
        .map(|&signal| {
            // SAFETY: `sigaction` is plain data, for which all zeroes is a value.
            let mut action: libc::sigaction = unsafe { std::mem::zeroed() };
            // SAFETY: a null new action only reads the current one, into `action`.
            unsafe { libc::sigaction(signal, std::ptr::null(), &mut action) };
            action
        })
        .collect()
}

/// Put back the action read by [`signal_actions`] for one signal.
fn restore_signal_action(signal: libc::c_int, action: &libc::sigaction) {
    // SAFETY: restores an action read earlier from this process.
    unsafe { libc::sigaction(signal, action, std::ptr::null_mut()) };
}

/// [`STOP_SIGNALS`], caught instead of ending the process. tokio keeps its
/// handlers installed for the life of the process once a signal stream exists,
/// so whoever caught them must [release](StopSignals::release) them.
struct StopSignals {
    streams: Vec<Signal>,
    /// The actions to put back afterwards.
    saved: Vec<libc::sigaction>,
}

impl StopSignals {
    fn catch() -> anyhow::Result<StopSignals> {
        static CAUGHT: std::sync::OnceLock<Vec<libc::sigaction>> = std::sync::OnceLock::new();
        let saved = signal_actions();
        let streams = STOP_SIGNALS
            .iter()
            .map(|&number| signal(SignalKind::from_raw(number)))
            .collect::<Result<_, _>>()?;
        // tokio installs its handlers only the first time it is asked, so
        // catching the signals again needs them put back.
        let caught = CAUGHT.get_or_init(signal_actions);
        for ((&signal, saved), caught) in STOP_SIGNALS.iter().zip(&saved).zip(caught) {
            // `nohup` ignores it for Mote. A shell does the same with SIGINT
            // for any background job, which must not make it useless.
            let ignored = signal == libc::SIGHUP && saved.sa_sigaction == libc::SIG_IGN;
            restore_signal_action(signal, if ignored { saved } else { caught });
        }
        Ok(StopSignals { streams, saved })
    }

    /// Resolves at the next signal.
    async fn received(&mut self) {
        std::future::poll_fn(|context| {
            let mut streams = self.streams.iter_mut();
            match streams.any(|stream| stream.poll_recv(context).is_ready()) {
                true => std::task::Poll::Ready(()),
                false => std::task::Poll::Pending,
            }
        })
        .await;
    }

    /// Let these signals do again what they did before.
    fn release(&self, signals: &[libc::c_int]) {
        for (signal, action) in STOP_SIGNALS.iter().zip(&self.saved) {
            if signals.contains(signal) {
                restore_signal_action(*signal, action);
            }
        }
    }
}

/// Connect the configured MCP servers, all at once, and wait. One that fails
/// is left out, and its reason comes back as a line for the user. A signal to
/// stop meanwhile stops every server started so far and fails. For a headless
/// run, so that what it is asked first finds the tools; the terminal does not
/// wait.
async fn start_mcp_servers(hub: &Arc<McpHub>, directory: &Path) -> anyhow::Result<Vec<String>> {
    let mut signals = StopSignals::catch()?;
    let notes = tokio::select! {
        biased;
        () = signals.received() => None,
        notes = async { hub.sync(directory, false).await.await } => Some(notes),
    };
    signals.release(&STOP_SIGNALS);
    let Some(notes) = notes else {
        hub.kill_spawned();
        anyhow::bail!("interrupted while starting mcp servers");
    };
    Ok(notes)
}

struct SiwcBrowser {
    backend: Arc<SiwcBackend>,
}

impl launcher::runtime::BrowserLogin for SiwcBrowser {
    fn login<'a>(
        &'a self,
        account: Option<&'a str>,
        cancel: CancelToken,
    ) -> Pending<'a, Result<String, AuthFailure>> {
        let backend = self.backend.clone();
        let account = account.map(str::to_string);
        Box::pin(async move {
            let begin_id = match account {
                Some(id) => Some(id),
                None => backend
                    .selected_account(cancel.clone())
                    .await?
                    .map(|record| record.account_id),
            };
            let attempt = backend.begin_login(begin_id.as_deref())?;
            attempt.open_browser().map_err(|failure| AuthFailure {
                message: browser_open_error(&failure),
                ..failure
            })?;
            let record = attempt
                .finish(cancel.clone(), std::time::Duration::from_secs(300))
                .await?;
            backend
                .select_account(Some(&record.account_id), cancel)
                .await?;
            Ok(record.account_id)
        })
    }
}

fn open_production_runtime(
    paths: &AppPaths,
    conversation: String,
    headless: bool,
) -> anyhow::Result<Arc<launcher::runtime::Runtime>> {
    paths.ensure_data_parent()?;
    let backend = siwc_backend(&paths.data)?;
    let endpoints = Arc::new(Endpoints::load(&paths.config)?);
    let deps = launcher::runtime::RuntimeDeps {
        accounts: backend.clone(),
        discovery: backend.clone(),
        sign_out: backend.clone(),
        refresher: backend.clone(),
        env: Arc::new(|name: &str| std::env::var(name).ok()),
        client: production_deps(endpoints.clone())?,
        endpoints,
        anthropic_http: Arc::new(anthropic_http_client),
        browser: Arc::new(SiwcBrowser { backend }),
        go_discovery: Arc::new(mote::providers::opencode_go::HttpGoDiscovery),
    };
    let runtime = launcher::runtime::Runtime::open_paths(
        paths.config.clone(),
        paths.data.clone(),
        paths.cache.clone(),
        conversation,
        headless,
        deps,
    )?;
    Ok(runtime)
}

enum PlannedSession {
    Resume(String),
    Create(String),
    /// A fresh session, saved with its first record.
    Fresh,
    /// The most recently used session of the working directory.
    Latest,
    /// The session with this ID or name; empty means choose from the list.
    Find(String),
}

impl PlannedSession {
    fn from_cli(cli: &Cli) -> PlannedSession {
        if cli.continue_latest {
            PlannedSession::Latest
        } else if let Some(query) = &cli.resume {
            PlannedSession::Find(query.trim().to_string())
        } else if let Some(id) = &cli.session {
            PlannedSession::Resume(id.clone())
        } else if let Some(id) = &cli.new {
            PlannedSession::Create(id.clone())
        } else {
            PlannedSession::Fresh
        }
    }

    /// Open the planned session. A list to choose from needs a terminal, and
    /// the terminal needs an open session, so that case starts a fresh one.
    async fn open(&self, headless: &LocalClient, choose: bool) -> anyhow::Result<()> {
        let id = match self {
            PlannedSession::Create(id) => {
                headless
                    .create(id)
                    .await
                    .map_err(|fault| fault_error(&fault))?;
                return Ok(());
            }
            PlannedSession::Fresh => {
                headless
                    .start()
                    .await
                    .map_err(|fault| fault_error(&fault))?;
                return Ok(());
            }
            PlannedSession::Resume(id) => id.clone(),
            PlannedSession::Latest => match headless
                .latest_session()
                .await
                .map_err(|fault| fault_error(&fault))?
            {
                Some(descriptor) => descriptor.id,
                None => {
                    anyhow::bail!("no saved session for {}", headless.directory().display());
                }
            },
            PlannedSession::Find(query) => {
                let rows = headless
                    .session_rows(true)
                    .await
                    .map_err(|fault| fault_error(&fault))?;
                match find_session(&rows, query) {
                    SessionMatch::One(id) => id,
                    SessionMatch::None if !query.is_empty() => {
                        anyhow::bail!("no saved session has the ID or name {query:?}");
                    }
                    _ if choose => {
                        headless
                            .start()
                            .await
                            .map_err(|fault| fault_error(&fault))?;
                        headless.request_session_picker(query.clone());
                        return Ok(());
                    }
                    _ => {
                        anyhow::bail!("several sessions are named {query:?}; use --session ID");
                    }
                }
            }
        };
        headless
            .resume(&id)
            .await
            .map_err(|fault| fault_error(&fault))?;
        Ok(())
    }
}

const PLUGINS_USAGE: &str = "\
usage: mote plugins [list|check|install|update [REPO]|restore|clean] [--init PATH]

  list      Show each repository in init.lua and its commit (default).
  check     Fetch and show the commits an update would bring.
  install   Clone what is missing, at the locked commit if there is one.
  update    Move to the newest versions that fit and rewrite plugins.lock.json.
  restore   Return every checkout to the commit in plugins.lock.json.
  clean     Delete checkouts that init.lua no longer names.
";

/// `mote plugins ...`: manage plugin repositories without opening a session.
async fn run_plugins(mut args: Vec<String>) -> anyhow::Result<()> {
    let usage = || anyhow::anyhow!(PLUGINS_USAGE);
    if args.iter().any(|arg| arg == "--help" || arg == "-h") {
        print!("{PLUGINS_USAGE}");
        return Ok(());
    }
    let mut explicit = None;
    if let Some(at) = args.iter().position(|arg| arg == "--init") {
        if at + 1 >= args.len() {
            return Err(usage());
        }
        explicit = Some(PathBuf::from(args.remove(at + 1)));
        args.remove(at);
    }
    let known = |word: &String| mote::extensions::repositories::ACTIONS.contains(&word.as_str());
    if args.len() > 2 || !args.first().is_none_or(known) {
        return Err(usage());
    }
    let app = AppPaths::resolve()?;
    let _logging = mote::logging::init(&app);
    let paths = app.plugins(explicit.as_deref());
    let init = app
        .resolve_init(explicit.as_deref())
        .with_context(|| format!("there is no {}", app.config.join("init.lua").display()))?;
    let listing = args.first().is_none_or(|action| action == "list");
    let outcome = mote::extensions::repositories::command(&args, &init, paths).await?;
    println!("{}", outcome.text);
    match outcome.failed {
        _ if listing => Ok(()),
        0 => Ok(()),
        1 => Err(anyhow::anyhow!("1 repository failed")),
        n => Err(anyhow::anyhow!("{n} repositories failed")),
    }
}

/// `mote update`: install the newest release and update the plugins.
async fn run_update(args: Vec<String>) -> anyhow::Result<()> {
    match args.iter().map(String::as_str).collect::<Vec<_>>()[..] {
        [] => {
            let paths = AppPaths::resolve()?;
            let _logging = mote::logging::init(&paths);
            mote::update::command(&paths).await
        }
        ["--help" | "-h"] => {
            print!("{}", mote::update::USAGE);
            Ok(())
        }
        _ => Err(anyhow::anyhow!(mote::update::USAGE)),
    }
}

/// The user's home folder, where `AGENTS.md`, skills and agents of their own are.
fn user_home() -> Option<PathBuf> {
    let home = std::env::var_os("HOME").filter(|home| !home.is_empty());
    home.map(PathBuf::from)
}

async fn run_list_models(paths: &AppPaths) -> anyhow::Result<()> {
    let runtime = open_production_runtime(paths, "mote-list-models".to_string(), true)?;
    let entries = match runtime.list_models(true).await {
        Ok(entries) => entries,
        Err(fault) => {
            runtime.close().await;
            return Err(fault_error(&fault));
        }
    };
    if entries.is_empty() {
        println!(
            "no models listed yet — use /login for ChatGPT, or launch with \
             `mote --connection api-key --model ID` (or anthropic) and refresh \
             choices with /models (Enter)"
        );
    } else {
        for entry in entries {
            let status = if entry.available {
                "available"
            } else {
                "unavailable"
            };
            let account = match &entry.key.account {
                Some(account) => format!(" account {account}"),
                None => String::new(),
            };
            println!(
                "{} {}{} {} ({status})",
                entry.provider, entry.key.connection, account, entry.key.model
            );
        }
    }
    runtime.close().await;
    Ok(())
}

async fn run() -> anyhow::Result<()> {
    let mut args = std::env::args().skip(1);
    match args.next().as_deref() {
        Some("plugins") => return run_plugins(args.collect()).await,
        Some("update") => return run_update(args.collect()).await,
        _ => {}
    }
    let cli = match parse_cli()? {
        Some(cli) => cli,
        None => return Ok(()),
    };
    let paths = AppPaths::resolve()?;
    let _logging = mote::logging::init(&paths);
    // `--login chatgpt` runs before listing or any session work; with
    // a chatgpt connection it also pins this run.
    let login_account = if cli.login.is_some() {
        let signed_in = run_login(cli.account.as_deref(), &paths).await?;
        if !cli.list_models && cli.connection.is_none() {
            return Ok(());
        }
        Some(signed_in)
    } else {
        None
    };
    if cli.list_models {
        return run_list_models(&paths).await;
    }
    let store_root = cli
        .store
        .clone()
        .unwrap_or_else(|| paths.data.join("sessions"));
    let directory = absolute_dir(&cli.dir)?;
    // Before anything can print: plugins and the programs they start must not
    // write between the JSON lines.
    let json_output = matches!(cli.frontend, Frontend::Json(_))
        .then(take_stdout)
        .transpose()?;
    let observe: Observe = if matches!(cli.frontend, Frontend::Lines(_)) {
        headless_observe()
    } else {
        Arc::new(|_, _| {})
    };
    let planned = PlannedSession::from_cli(&cli);
    // The runtime learns the session's own identity when one opens.
    let conversation = launcher::runtime::Runtime::conversation_id(&directory, "");
    let terminal_settings_root = paths.config.clone();
    let cache = paths.cache.clone();
    // Opening the runtime creates the private data directory before the
    // session backend creates its store underneath it.
    let runtime = open_production_runtime(&paths, conversation, cli.frontend.headless())?;
    if let Some(connection) = &cli.connection
        && !runtime.knows_connection(connection.connection_id())
    {
        runtime.close().await;
        anyhow::bail!(
            "unknown connection {}: not built in, and not in {}",
            connection.connection_id(),
            paths.config.join(CONNECTIONS_FILE).display()
        );
    }
    let explicit_key = match (&cli.connection, &cli.model) {
        (Some(connection), Some(model)) => {
            let account = if *connection == ConnectionArg::BuiltIn(BuiltinConnection::ChatGpt) {
                cli.account.clone().or_else(|| login_account.clone())
            } else {
                None
            };
            Some(ModelKey::new(
                connection.connection_id(),
                account,
                model.clone(),
            ))
        }
        _ => None,
    };
    let route = match &explicit_key {
        Some(key) => match runtime.prepare_route(key).await {
            Ok(prepared) => Some(prepared),
            Err(fault) if cli.frontend.headless() => {
                runtime.close().await;
                anyhow::bail!("{}; use /login or /models", fault_message(&fault));
            }
            // The terminal opens anyway and says what is wrong.
            Err(_) => None,
        },
        None => None,
    };
    let mut options = ToolOptions::default();
    options.hidden = cli.hide_tools.iter().cloned().collect();
    let files = McpFiles {
        user: paths.config.join(USER_FILE),
        choices: paths.data.join("mcp-choices.json"),
        tokens: paths.data.join("mcp-tokens"),
    };
    let hub = Arc::new(
        McpHub::new(files, cli.mcp_servers.clone(), CONNECT_TIMEOUT).with_browser(open_in_browser),
    );
    // Called only on the run path, never for `--help` or a login-only run.
    let mcp_startup = if cli.frontend.headless() {
        match start_mcp_servers(&hub, &directory).await {
            Ok(notes) => McpStartup::Settled(notes),
            Err(error) => {
                runtime.close().await;
                return Err(error);
            }
        }
    } else {
        McpStartup::Connecting(hub.sync(&directory, false).await)
    };
    options.mcp_servers = hub.servers();
    let init = paths.resolve_init(cli.init.as_deref());
    let mut headless = LocalClient::new_with_tools(
        LocalConfig {
            init,
            home: cli.home.clone().or_else(user_home),
            store_root,
            directory,
            route,
            model_alias: explicit_key.as_ref().map(|key| key.model.clone()),
            observe,
        },
        options,
    )
    .with_provider_actions(runtime.clone())
    .with_mcp(hub)
    .with_settings_root(paths.config.clone())
    .with_plugin_paths(paths.plugins(cli.init.as_deref()));
    if cli.store.is_none() {
        headless = headless.with_default_store();
    }
    match same_program(&cli) {
        Ok(program) => headless = headless.with_program(program),
        // Only plugins that run sessions miss it, and they say so.
        Err(error) => eprintln!("mote: {error:#}"),
    }
    if let Some(key) = explicit_key {
        headless = headless.with_explicit_launch_model(key);
    }
    if let Some(identity) = &cli.identity {
        headless = headless.with_identity(identity.clone());
    }
    if let Some(choice) = cli.effort
        && let Err(fault) = headless.set_launch_effort(choice)
    {
        runtime.close().await;
        return Err(fault_error(&fault));
    }
    let headless = Arc::new(headless);
    runtime.start_background_refresh();
    // Shutdown runs on every path once the headless exists —
    // including open failures and terminal/headless errors —
    // so a failed save or a fatal terminal fault still tears
    // the session/VM down cleanly instead of abandoning it.
    // `shutdown` itself cancels any active turn and starts no
    // new one, so EOF after a prompted turn cannot block here
    // on work the user already left.
    let outcome = open_and_run(
        &headless,
        &cli,
        &planned,
        mcp_startup,
        terminal_settings_root,
        cache,
        json_output,
    )
    .await;
    runtime.shutdown();
    headless.shutdown().await;
    runtime.close().await;
    outcome
}

/// The lines shown at startup. `model` is the model in use, or why there is
/// none.
fn startup_lines(
    frontend: &Frontend,
    model: Result<&str, &str>,
    session_id: Option<&str>,
    command_diagnostics: &[String],
    mcp_notes: &[String],
    diagnostics: &[mote::extensions::host::Diagnostic],
) -> Vec<String> {
    let mut lines = Vec::new();
    if matches!(frontend, Frontend::Lines(_)) {
        let (Ok(model) | Err(model)) = model;
        lines.push(format!("mote: {model}"));
        if let Some(id) = session_id {
            lines.push(format!("mote: session {id} (resume with --session {id})"));
        }
    } else if let Err(reason) = model {
        lines.push(format!("mote: {reason} · type /login to connect one"));
    }
    for diagnostic in command_diagnostics {
        lines.push(format!("mote: command diagnostic: {diagnostic}"));
    }
    for note in mcp_notes {
        lines.push(format!("mote: {note}"));
    }
    // Plugin setup/load warnings collected at VM open are not part
    // of the registry diagnostics above; surface them here too.
    // Registry messages routed into diagnostics() at VM open were
    // already included above and are not repeated.
    for diagnostic in diagnostics {
        if command_diagnostics.contains(&diagnostic.message) {
            continue;
        }
        lines.push(diagnostic_line(diagnostic));
    }
    lines
}

fn diagnostic_line(diagnostic: &mote::extensions::host::Diagnostic) -> String {
    match &diagnostic.owner {
        Some(owner) => format!("mote: diagnostic: {owner}: {}", diagnostic.message),
        None => format!("mote: diagnostic: {}", diagnostic.message),
    }
}

enum McpStartup {
    Settled(Vec<String>),
    Connecting(Pending<'static, Vec<String>>),
}

async fn open_and_run(
    headless: &Arc<LocalClient>,
    cli: &Cli,
    planned: &PlannedSession,
    mcp_startup: McpStartup,
    settings_root: PathBuf,
    cache: PathBuf,
    json_output: Option<std::fs::File>,
) -> anyhow::Result<()> {
    planned
        .open(headless, matches!(cli.frontend, Frontend::Terminal))
        .await?;
    // Startup diagnostics. In headless mode routine provider/session
    // banners are printed directly too. Interactively only warnings and
    // errors are handed to the terminal: startup clears only the visible
    // screen and homes the cursor, which would erase anything printed
    // beforehand, so the terminal commits these lines to scrollback above
    // the live prompt right after its anchor — visible rather than lost.
    let missing = headless.model_missing();
    let active = headless
        .active_model_key()
        .map(|key| format!("provider {}", model_label(&key)))
        .unwrap_or_default();
    let mcp_notes = match &mcp_startup {
        McpStartup::Settled(notes) => notes.as_slice(),
        McpStartup::Connecting(_) => &[],
    };
    let startup_lines = startup_lines(
        &cli.frontend,
        missing.as_deref().map_or(Ok(active.as_str()), Err),
        headless.session_id().as_deref(),
        &headless.command_diagnostics(),
        mcp_notes,
        &headless.diagnostics(),
    );
    match mcp_startup {
        McpStartup::Settled(_) => {
            for line in &startup_lines {
                eprintln!("{line}");
            }
            run_headless(headless, &cli.frontend, json_output).await
        }
        McpStartup::Connecting(connecting) => {
            run_terminal(headless, startup_lines, connecting, settings_root, cache).await
        }
    }
}

async fn run_terminal(
    headless: &Arc<LocalClient>,
    startup_lines: Vec<String>,
    mcp_connecting: Pending<'static, Vec<String>>,
    settings_root: PathBuf,
    cache: PathBuf,
) -> anyhow::Result<()> {
    let mut signals = StopSignals::catch()?;
    let news = tokio::spawn({
        let headless = Arc::clone(headless);
        async move {
            if let Some(text) = mote::update::daily_check(&cache).await
                && let Some(host) = headless.ui_host()
            {
                host.notice(text, NoticeLevel::Info);
            }
        }
    });
    let failed_servers = tokio::spawn({
        let headless = Arc::clone(headless);
        async move {
            for note in mcp_connecting.await {
                if let Some(host) = headless.ui_host() {
                    host.notice(note, NoticeLevel::Warning);
                }
            }
        }
    });
    let terminal = run_real_with_startup_lines_and_theme(
        Arc::clone(headless),
        LoopConfig::default(),
        startup_lines,
        settings_root,
        ColorCapability::from_env(),
    );
    // Ending the terminal in the middle of anything restores it. The
    // caller then stops the turn and all that runs.
    let ended = tokio::select! {
        ended = terminal => ended.map_err(|fault| fault_error(&fault)),
        () = signals.received() => Err(anyhow::anyhow!(STOPPED)),
    };
    // A second one of these ends the process at once. A terminal that
    // closes can send SIGHUP twice, by itself and from its shell, and that
    // must not cut the shutdown short.
    signals.release(&[libc::SIGINT, libc::SIGTERM]);
    news.abort();
    failed_servers.abort();
    ended?;
    // The terminal is restored by now, so this stays on screen. It may
    // also be closed, which `println!` would not survive.
    if let (Ok(true), Some(command)) = (headless.has_prompt().await, headless.resume_command()) {
        let _ = writeln!(io::stdout(), "To resume this session:\n{command}");
    }
    Ok(())
}

#[tokio::main]
async fn main() -> ExitCode {
    match run().await {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            // The terminal may be closed, which `eprintln!` would not survive.
            let _ = writeln!(io::stderr(), "mote: {error:#}");
            ExitCode::FAILURE
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use mote::providers::ANTHROPIC_CONNECTION_ID;

    fn parse(args: &[&str]) -> anyhow::Result<Cli> {
        let cli = parse_cli_from(args.iter().map(|arg| arg.to_string()))?;
        cli.context("help requested")
    }

    /// A session of a plugin gets this Mote's plugins and tools, whatever the
    /// values contain.
    #[test]
    fn another_program_is_started_with_the_same_plugins_and_tools() {
        let shared = [
            "--init",
            "my init.lua",
            "--home",
            "-home",
            "--mcp",
            r#"docs=["npx","a b","\"c\""]"#,
            "--hide-tool",
            "read",
            "--hide-tool",
            "docs__find",
        ];
        let mine = ["--headless", "--prompt", "hi", "--store", "s", "--new", "n"];
        let cli = parse(&[&mine[..], &shared[..]].concat()).unwrap();
        let program = same_program(&cli).unwrap();
        assert_eq!(program.path, std::env::current_exe().unwrap());
        assert_eq!(program.args, shared);
        assert_eq!(same_program(&parse(&[]).unwrap()).unwrap().args, [""; 0]);
    }

    #[test]
    fn json_needs_headless_and_excludes_invoke() {
        assert_eq!(
            parse(&["--headless", "--json"]).unwrap().frontend,
            Frontend::Json(JsonInput::Requests)
        );
        assert_eq!(
            parse(&["--headless", "--json", "--prompt", "a"])
                .unwrap()
                .frontend,
            Frontend::Json(JsonInput::Prompt("a".to_string()))
        );
        let error = format!("{:#}", parse(&["--json"]).unwrap_err());
        assert!(error.contains("only valid with --headless"), "{error}");
        assert!(parse(&["--headless", "--json", "--invoke", "fork"]).is_err());
    }

    #[test]
    fn headless_options_follow_the_last_frontend_flag() {
        for option in [
            &["--json"][..],
            &["--prompt", "text"],
            &["--invoke", "prompt"],
        ] {
            let args = [&["--headless", "--interactive"][..], option].concat();
            let error = format!("{:#}", parse(&args).unwrap_err());
            assert!(
                error.contains(&format!("{} is only valid with --headless", option[0])),
                "{error}"
            );
            let args = [&["--interactive", "--headless"][..], option].concat();
            assert!(parse(&args).unwrap().frontend.headless());
        }
    }

    #[test]
    fn startup_reports_each_skipped_server_on_one_line() {
        let skipped =
            vec!["skipped: mcp server \"github\" did not list its tools within 10s".to_string()];
        assert_eq!(
            startup_lines(
                &Frontend::Lines(LinesInput::Stdin),
                Ok("provider x"),
                None,
                &[],
                &skipped,
                &[]
            ),
            [
                "mote: provider x",
                "mote: skipped: mcp server \"github\" did not list its tools within 10s",
            ]
        );
    }

    #[test]
    fn interactive_startup_omits_routine_banners_but_keeps_warnings_and_headless_labels() {
        let command_diagnostics = vec!["ambiguous command owner".to_string()];
        let diagnostics = vec![
            mote::extensions::host::Diagnostic::new(None, "ambiguous command owner"),
            mote::extensions::host::Diagnostic::new(
                Some("plugin.example".to_string()),
                "setup warning",
            ),
            mote::extensions::host::Diagnostic::new(None, "host warning"),
        ];

        assert_eq!(
            startup_lines(
                &Frontend::Terminal,
                Ok("provider chatgpt model gpt-a"),
                Some("s1"),
                &command_diagnostics,
                &[],
                &diagnostics,
            ),
            [
                "mote: command diagnostic: ambiguous command owner",
                "mote: diagnostic: plugin.example: setup warning",
                "mote: diagnostic: host warning",
            ]
        );
        assert_eq!(
            startup_lines(
                &Frontend::Lines(LinesInput::Stdin),
                Ok("provider chatgpt model gpt-a"),
                Some("s1"),
                &command_diagnostics,
                &[],
                &diagnostics,
            ),
            [
                "mote: provider chatgpt model gpt-a",
                "mote: session s1 (resume with --session s1)",
                "mote: command diagnostic: ambiguous command owner",
                "mote: diagnostic: plugin.example: setup warning",
                "mote: diagnostic: host warning",
            ]
        );
    }

    #[test]
    fn startup_without_a_model_says_how_to_connect_one() {
        let reason = Err("no model is connected");
        assert_eq!(
            startup_lines(&Frontend::Terminal, reason, Some("s1"), &[], &[], &[]),
            ["mote: no model is connected · type /login to connect one"]
        );
        assert_eq!(
            startup_lines(
                &Frontend::Lines(LinesInput::Stdin),
                reason,
                None,
                &[],
                &[],
                &[]
            ),
            ["mote: no model is connected"]
        );
    }

    #[test]
    fn defaults_choose_no_provider() {
        let cli = parse(&[]).unwrap();
        assert_eq!(cli.connection, None);
        assert_eq!(cli.model, None);
        assert_eq!(cli.login, None);
        assert_eq!(cli.account, None);
        assert_eq!(cli.frontend, Frontend::Terminal);
    }

    #[test]
    fn clap_help_describes_every_option() {
        CliArgs::command().debug_assert();
        let mut command = CliArgs::command();
        let help = command.render_long_help().to_string();
        for arg in command.get_arguments() {
            assert!(
                arg.get_help().is_some(),
                "missing help for {}",
                arg.get_id()
            );
            if let Some(long) = arg.get_long() {
                assert!(help.contains(&format!("--{long}")), "{help}");
            }
        }
        for text in [
            "Usage: mote [OPTIONS]",
            "--prompt <TEXT>",
            "--resume [<NAME>]",
            "--models",
            "mote plugins --help",
            "$XDG_DATA_HOME/mote/sessions",
            "Per-user files:",
        ] {
            assert!(help.contains(text), "missing {text:?}: {help}");
        }
    }

    #[test]
    fn version_is_printed_without_starting_anything() {
        for flag in ["--version", "-V"] {
            assert!(
                parse_cli_from([flag.to_string()].into_iter())
                    .unwrap()
                    .is_none()
            );
            let shown = CliArgs::try_parse_from(["mote", flag]).unwrap_err();
            let expected = format!("mote {}", env!("CARGO_PKG_VERSION"));
            assert!(shown.to_string().starts_with(&expected), "{shown}");
        }
    }

    #[test]
    fn cli_errors_use_clap_diagnostics() {
        for (args, kind) in [
            (
                vec!["--not-a-flag"],
                clap::error::ErrorKind::UnknownArgument,
            ),
            (vec!["--prompt"], clap::error::ErrorKind::InvalidValue),
            (
                vec!["--model", "gpt-x"],
                clap::error::ErrorKind::MissingRequiredArgument,
            ),
            (
                vec!["--connection", "chatgpt"],
                clap::error::ErrorKind::MissingRequiredArgument,
            ),
            (
                vec!["--arg", "one"],
                clap::error::ErrorKind::MissingRequiredArgument,
            ),
            (
                vec!["--session", "s", "--new", "n"],
                clap::error::ErrorKind::ArgumentConflict,
            ),
            (
                vec!["--headless", "--json", "--invoke", "fork"],
                clap::error::ErrorKind::ArgumentConflict,
            ),
            (
                vec!["--headless", "--prompt", "a", "--invoke", "fork"],
                clap::error::ErrorKind::ArgumentConflict,
            ),
            (
                vec!["--effort", "turbo"],
                clap::error::ErrorKind::ValueValidation,
            ),
            (
                vec!["--mcp", "github=[]"],
                clap::error::ErrorKind::ValueValidation,
            ),
        ] {
            let error = parse(&args).unwrap_err();
            let error = error.downcast_ref::<clap::Error>().unwrap();
            assert_eq!(error.kind(), kind, "{error}");
            let message = error.to_string();
            assert!(message.starts_with("error:"), "{message}");
            if kind == clap::error::ErrorKind::ValueValidation {
                assert!(message.contains("Usage:"), "{message}");
            }
            assert!(message.contains("--help"), "{message}");
        }
    }

    #[test]
    fn clap_cli_preserves_help_alias_repeats_and_hyphenated_values() {
        assert!(
            parse_cli_from(["--help".to_string()].into_iter())
                .unwrap()
                .is_none()
        );
        assert!(
            parse_cli_from(["--not-a-flag".to_string()].into_iter())
                .unwrap_err()
                .to_string()
                .contains("unexpected argument '--not-a-flag'")
        );
        assert!(
            parse_cli_from(["--prompt".to_string()].into_iter())
                .unwrap_err()
                .to_string()
                .contains("a value is required for '--prompt <TEXT>'")
        );

        let cli = parse(&["--headless", "--prompt", "-literal"]).unwrap();
        assert_eq!(
            cli.frontend,
            Frontend::Lines(LinesInput::Prompt("-literal".to_string()))
        );
        let cli = parse(&["--headless", "--prompt", "--interactive"]).unwrap();
        assert_eq!(
            cli.frontend,
            Frontend::Lines(LinesInput::Prompt("--interactive".to_string()))
        );
        let cli = parse(&[
            "--headless",
            "--arg",
            "one",
            "--arg",
            "two",
            "--invoke",
            "run",
        ])
        .unwrap();
        assert_eq!(
            cli.frontend,
            Frontend::Lines(LinesInput::Invoke {
                name: "run".to_string(),
                arguments: vec!["one".to_string(), "two".to_string()],
            })
        );
        let cli = parse(&["--models"]).unwrap();
        assert!(cli.list_models);
        let cli = parse(&["--headless", "--interactive", "--headless"]).unwrap();
        assert_eq!(cli.frontend, Frontend::Lines(LinesInput::Stdin));
        let cli = parse(&["--headless", "--interactive"]).unwrap();
        assert_eq!(cli.frontend, Frontend::Terminal);
    }

    #[test]
    fn parses_explicit_production_connections() {
        let cli = parse(&[
            "--connection",
            "chatgpt",
            "--model",
            "gpt-x",
            "--account",
            "acct-1",
        ])
        .unwrap();
        assert_eq!(
            cli.connection,
            Some(ConnectionArg::BuiltIn(BuiltinConnection::ChatGpt))
        );
        assert_eq!(cli.model.as_deref(), Some("gpt-x"));
        assert_eq!(cli.account.as_deref(), Some("acct-1"));

        let cli = parse(&["--connection=api-key", "--model=gpt-y"]).unwrap();
        assert_eq!(
            cli.connection,
            Some(ConnectionArg::BuiltIn(BuiltinConnection::ApiKey))
        );
        assert_eq!(cli.model.as_deref(), Some("gpt-y"));

        let cli = parse(&["--connection", "anthropic", "--model", "claude-x"]).unwrap();
        assert_eq!(
            cli.connection,
            Some(ConnectionArg::BuiltIn(BuiltinConnection::Anthropic))
        );
        assert_eq!(cli.model.as_deref(), Some("claude-x"));
        assert_eq!(
            ConnectionArg::BuiltIn(BuiltinConnection::Anthropic).connection_id(),
            ANTHROPIC_CONNECTION_ID
        );

        let cli = parse(&["--login", "chatgpt"]).unwrap();
        assert_eq!(cli.login.as_deref(), Some("chatgpt"));
        assert_eq!(cli.connection, None);
    }

    #[test]
    fn connection_spellings_are_built_in_only_when_canonical() {
        for (spelling, built_in) in [
            ("chatgpt", BuiltinConnection::ChatGpt),
            ("api-key", BuiltinConnection::ApiKey),
            ("anthropic", BuiltinConnection::Anthropic),
            ("opencode-go", BuiltinConnection::OpenCodeGo),
        ] {
            let cli = parse(&["--connection", spelling, "--model", "m"]).unwrap();
            assert_eq!(
                cli.connection,
                Some(ConnectionArg::BuiltIn(built_in)),
                "{spelling}"
            );
        }
        for spelling in [
            "openai",
            "openai-api-key",
            "openai-chatgpt",
            "claude",
            "opencode",
            "go",
            "offline",
            "api_key",
            "opencode_go",
            "CHATGPT",
            "Claude",
            "box",
        ] {
            let cli = parse(&["--connection", spelling, "--model", "m"]).unwrap();
            assert_eq!(
                cli.connection,
                Some(ConnectionArg::Configured(spelling.to_string())),
                "{spelling}"
            );
        }
    }

    #[test]
    fn rejects_incoherent_provider_options() {
        for args in [
            vec!["--model", "gpt-x"],
            vec!["--connection", "chatgpt"],
            vec!["--connection", "api-key"],
            vec!["--connection", "anthropic"],
            vec!["--login", "api-key"],
            vec![
                "--login",
                "chatgpt",
                "--connection",
                "api-key",
                "--model",
                "gpt-x",
            ],
            vec![
                "--login",
                "chatgpt",
                "--connection",
                "anthropic",
                "--model",
                "claude-x",
            ],
            vec![
                "--connection",
                "anthropic",
                "--model",
                "claude-x",
                "--account",
                "acct-1",
            ],
            vec![
                "--connection",
                "api-key",
                "--model",
                "gpt-x",
                "--account",
                "acct-1",
            ],
            vec!["--account", "acct-1"],
            vec!["--connection", "chatgpt", "--model", ""],
        ] {
            assert!(parse(&args).is_err(), "expected rejection: {args:?}");
        }
    }

    #[test]
    fn an_identity_needs_a_text() {
        let cli = parse(&["--identity", "- You are Kit."]).unwrap();
        assert_eq!(cli.identity.as_deref(), Some("- You are Kit."));
        let error = format!("{:#}", parse(&["--identity", " "]).unwrap_err());
        assert!(error.contains("--identity needs a text"), "{error}");
    }

    #[test]
    fn parses_launch_effort_for_terminal_and_headless() {
        let cli = parse(&["--effort", "high"]).unwrap();
        assert_eq!(
            cli.effort,
            Some(EffortChoice::Level(
                mote::providers::effort::EffortLevel::High
            ))
        );
        let headless = parse(&["--headless", "--effort", "default"]).unwrap();
        assert_eq!(headless.effort, Some(EffortChoice::ProviderDefault));
        assert_eq!(parse(&[]).unwrap().effort, None);
        let error = format!("{:#}", parse(&["--effort", "turbo"]).unwrap_err());
        assert!(error.contains("unknown effort `turbo`"), "{error}");
        assert!(error.contains("Usage:"), "{error}");
    }

    #[test]
    fn parses_mcp_and_hide_tool_options() {
        let cli = parse(&[]).unwrap();
        assert!(cli.mcp_servers.is_empty());
        assert!(cli.hide_tools.is_empty());

        // Separate and inline forms; argv strings are taken
        // exactly (a space inside an argument is not split).
        let cli = parse(&[
            "--mcp",
            "github=[\"srv-bin\",\"--flag\",\"a b\"]",
            "--mcp=db=[\"/bin/true\"]",
            "--hide-tool",
            "read",
            "--hide-tool=edit",
        ])
        .unwrap();
        assert_eq!(cli.mcp_servers.len(), 2);
        assert_eq!(cli.mcp_servers[0].name, "github");
        match &cli.mcp_servers[0].transport {
            McpTransport::Stdio { command, args, .. } => {
                assert_eq!(command, "srv-bin");
                assert_eq!(args, &["--flag".to_string(), "a b".to_string()]);
            }
            _ => panic!("expected stdio transport"),
        }
        assert_eq!(cli.mcp_servers[1].name, "db");
        match &cli.mcp_servers[1].transport {
            McpTransport::Stdio { command, args, .. } => {
                assert_eq!(command, "/bin/true");
                assert!(args.is_empty());
            }
            _ => panic!("expected stdio transport"),
        }
        assert_eq!(cli.hide_tools, ["read".to_string(), "edit".to_string()]);
    }

    #[test]
    fn rejects_invalid_mcp_specs_and_hide_tool_names() {
        for args in [
            vec!["--mcp", "github"],
            vec!["--mcp", "=[\"srv\"]"],
            vec!["--mcp", "git__hub=[\"srv\"]"],
            vec!["--mcp", "github_=[\"srv\"]"],
            vec!["--mcp", "github=[]"],
            vec!["--mcp", "github=[\"\"]"],
            vec!["--mcp", "github=\"srv\""],
            vec!["--mcp", "github=[1,2]"],
            vec!["--mcp", "github=[\"srv\"]trailing"],
            vec!["--mcp", "github=[\"srv\"]", "--mcp", "github=[\"other\"]"],
            vec!["--hide-tool", ""],
            vec!["--hide-tool=  "],
            vec!["--mcp"],
            vec!["--hide-tool"],
        ] {
            assert!(parse(&args).is_err(), "expected rejection: {args:?}");
        }
        // Duplicate and ambiguous names are rejected by name in
        // the message, before any server could be spawned.
        let duplicate = format!(
            "{:#}",
            parse(&["--mcp", "github=[\"a\"]", "--mcp", "github=[\"b\"]"]).unwrap_err()
        );
        assert!(
            duplicate.contains("duplicate mcp server name"),
            "{duplicate}"
        );
        let ambiguous = format!("{:#}", parse(&["--mcp", "git__hub=[\"a\"]"]).unwrap_err());
        assert!(
            ambiguous.contains("ambiguous mcp server name"),
            "{ambiguous}"
        );
    }

    #[test]
    fn fresh_home_parent_is_created_then_private_files_creates_owner_only_store() {
        // A temp "empty home": nothing under it exists yet. No
        // environment is read or changed and no client/login runs —
        // only local directory creation is exercised.
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let root = std::env::temp_dir().join(format!(
            "mote-fresh-home-test-{}-{nanos}",
            std::process::id()
        ));
        let home = root.join("home");
        let paths = AppPaths::resolve_from(None, None, None, Some(home.as_os_str())).unwrap();
        assert!(!paths.data.parent().unwrap().exists());

        paths.ensure_data_parent().unwrap();
        assert!(paths.data.parent().unwrap().is_dir());
        assert!(!paths.data.exists(), "the data dir itself is left to siwc");
        assert!(!paths.config.exists());
        assert!(!paths.cache.exists());

        // PrivateFiles creates the final component and rejects
        // anything less than owner-only, so a successful open here
        // proves the permissions it created are private.
        let backend = SiwcBackend::private_files("mote", &paths.data).unwrap();
        drop(backend);
        assert!(paths.data.is_dir());
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(&paths.data).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode, 0o700, "data directory must be owner-only");
        }
        let _ = std::fs::remove_dir_all(&root);
    }
    mod interactive_chatgpt {
        use super::super::*;
        use mote::providers::catalog::CHATGPT_CONNECTION_ID;
        use std::future::Future;
        use std::sync::Mutex as StdMutex;
        use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
        use std::time::Duration;

        use mote::clients::local::PreparedRoute;
        use mote::clients::port::{Attached, SessionPort};
        use mote::clients::tui::{
            CaptureSink, InputEvent, LoopConfig, ManualClock, SharedQueueInput, TraceEntry,
            WriteKind, run_terminal,
        };
        use mote::contracts::{LiveEvent, ModelAddress, ModelResolver, ResultOf, Stop};
        use mote::providers::auth::{
            AccountRecord, AccountSource, AuthFailure, ChatGptCredentialSource, FakeAccountSource,
            FakeTokenRefresher, ModelDiscovery,
        };
        use mote::providers::{
            ByteStream, CredentialSource, Transport, TransportError, TransportRequest,
            TransportResponse,
        };

        type Trace = Arc<StdMutex<Vec<TraceEntry>>>;

        async fn within<F: Future>(future: F) -> F::Output {
            tokio::time::timeout(Duration::from_secs(20), future)
                .await
                .expect("timed out waiting for terminal progress")
        }

        async fn until<F: FnMut() -> bool>(mut condition: F) {
            within(async {
                while !condition() {
                    tokio::task::yield_now().await;
                }
            })
            .await;
        }

        struct Dropped<'a>(&'a AtomicBool);

        impl Drop for Dropped<'_> {
            fn drop(&mut self) {
                self.0.store(true, Ordering::SeqCst);
            }
        }

        /// Holds account model discovery until the test releases it. The fake
        /// ignores cancellation so tests prove the launcher's own task drops
        /// the future rather than relying on discovery cooperation.
        struct HeldDiscovery {
            result: StdMutex<Option<Result<Vec<String>, AuthFailure>>>,
            started: tokio::sync::watch::Sender<bool>,
            release: tokio::sync::Notify,
            calls: AtomicUsize,
            dropped: AtomicBool,
        }

        impl HeldDiscovery {
            fn new(result: Result<Vec<String>, AuthFailure>) -> Arc<Self> {
                let (started, _) = tokio::sync::watch::channel(false);
                Arc::new(Self {
                    result: StdMutex::new(Some(result)),
                    started,
                    release: tokio::sync::Notify::new(),
                    calls: AtomicUsize::new(0),
                    dropped: AtomicBool::new(false),
                })
            }

            fn success(models: &[&str]) -> Arc<Self> {
                Self::new(Ok(models.iter().map(|model| model.to_string()).collect()))
            }

            fn failure(failure: AuthFailure) -> Arc<Self> {
                Self::new(Err(failure))
            }

            async fn wait_started(&self) {
                until(|| *self.started.borrow()).await;
            }

            fn release(&self) {
                self.release.notify_one();
            }

            fn calls(&self) -> usize {
                self.calls.load(Ordering::SeqCst)
            }

            fn dropped(&self) -> bool {
                self.dropped.load(Ordering::SeqCst)
            }
        }

        impl ModelDiscovery for HeldDiscovery {
            fn models<'a>(
                &'a self,
                _account_id: &'a str,
                _cancel: CancelToken,
            ) -> Pending<'a, Result<Vec<String>, AuthFailure>> {
                Box::pin(async move {
                    self.calls.fetch_add(1, Ordering::SeqCst);
                    self.started.send_replace(true);
                    let _dropped = Dropped(&self.dropped);
                    self.release.notified().await;
                    self.result
                        .lock()
                        .unwrap()
                        .take()
                        .expect("held discovery result is available once")
                })
            }
        }

        struct CountingTransport {
            requests: AtomicUsize,
        }

        impl CountingTransport {
            fn new() -> Arc<Self> {
                Arc::new(Self {
                    requests: AtomicUsize::new(0),
                })
            }

            fn requests(&self) -> usize {
                self.requests.load(Ordering::SeqCst)
            }
        }

        impl Transport for CountingTransport {
            fn send(
                &self,
                _req: TransportRequest,
            ) -> Pending<'_, Result<TransportResponse, TransportError>> {
                Box::pin(async move {
                    self.requests.fetch_add(1, Ordering::SeqCst);
                    let sse = concat!(
                        "event: response.output_text.delta\n",
                        "data: {\"type\":\"response.output_text.delta\",\"item_id\":\"msg_1\",\"output_index\":0,\"content_index\":0,\"delta\":\"validated reply\"}\n\n",
                        "event: response.completed\n",
                        "data: {\"type\":\"response.completed\",\"response\":{\"id\":\"resp_1\",\"status\":\"completed\",\"model\":\"gpt-a\",\"output\":[{\"type\":\"message\",\"id\":\"msg_1\",\"status\":\"completed\",\"role\":\"assistant\",\"content\":[{\"type\":\"output_text\",\"text\":\"validated reply\"}]}]}}\n\n",
                    );
                    let body: ByteStream = Box::pin(futures_util::stream::iter(vec![Ok::<
                        Vec<u8>,
                        TransportError,
                    >(
                        sse.as_bytes().to_vec(),
                    )]));
                    Ok(TransportResponse {
                        status: 200,
                        headers: vec![(
                            "content-type".to_string(),
                            "text/event-stream".to_string(),
                        )],
                        body,
                    })
                })
            }
        }

        struct Harness {
            _tmp: tempfile::TempDir,
            headless: Arc<LocalClient>,
            discovery: Arc<HeldDiscovery>,
            transport: Arc<CountingTransport>,
            refresher: Arc<FakeTokenRefresher>,
            resolver: Arc<dyn ModelResolver>,
            task: launcher::LauncherTask,
        }

        impl Harness {
            async fn shutdown(self) {
                let Harness {
                    _tmp,
                    headless,
                    discovery: _,
                    transport: _,
                    refresher: _,
                    resolver: _,
                    task,
                } = self;
                within(headless.shutdown()).await;
                within(task.shutdown()).await;
            }
        }

        async fn build_harness(discovery: Arc<HeldDiscovery>, pinned: Option<&str>) -> Harness {
            let accounts = Arc::new(FakeAccountSource::new(vec![AccountRecord::signed_in(
                "acct-1",
            )]));
            let account_source: Arc<dyn AccountSource> = accounts.clone();
            let accounts_for_credentials: Arc<dyn AccountSource> = accounts.clone();
            let refresher = Arc::new(FakeTokenRefresher::new().with_token("acct-1", "token"));
            let refresher_for_credentials = refresher.clone();
            let transport = CountingTransport::new();
            let deps = launcher::ClientDeps {
                transport: transport.clone(),
                decoder: Arc::new(OpenAiDecoder::new()),
            };
            let pending = launcher::build_pending_chatgpt_launcher(
                "gpt-a",
                pinned,
                account_source,
                discovery.clone(),
                move |account_id| {
                    Arc::new(
                        ChatGptCredentialSource::new(
                            CHATGPT_CONNECTION_ID,
                            accounts_for_credentials,
                            refresher_for_credentials,
                        )
                        .with_account(account_id),
                    ) as Arc<dyn CredentialSource>
                },
                deps,
                Arc::default(),
            )
            .expect("interactive ChatGPT route builds locally");
            let launcher::BackgroundLauncher { route, task } = pending;
            let model = route.model;
            let resolver = route.resolver;
            let model_alias = Some(route.alias);
            let limits = route.limits;
            let provider_label = "provider chatgpt model gpt-a";
            assert_eq!(model_alias.as_deref(), Some("gpt-a"));
            assert_eq!(provider_label, "provider chatgpt model gpt-a");
            assert_eq!(limits, mote::providers::model_sizes::UNLISTED_LIMITS);
            let expected = ModelAddress {
                model: "gpt-a".to_string(),
                connection: CHATGPT_CONNECTION_ID.to_string(),
            };
            assert_eq!(
                ModelResolver::resolve(&*resolver, None).unwrap(),
                expected,
                "the chosen exact model resolves before validation finishes"
            );
            assert_eq!(
                ModelResolver::resolve(&*resolver, Some("gpt-a")).unwrap(),
                expected
            );
            assert!(
                ModelResolver::resolve(&*resolver, Some("gpt-b")).is_err(),
                "undiscovered aliases stay unknown"
            );
            let task = task;
            let tmp = tempfile::tempdir().unwrap();
            let store_root = tmp.path().join("store");
            let directory = tmp.path().join("work");
            let home = tmp.path().join("home");
            for path in [&store_root, &directory, &home] {
                std::fs::create_dir_all(path).unwrap();
            }
            let headless = Arc::new(LocalClient::new(LocalConfig {
                init: None,
                home: Some(home),
                store_root,
                directory,
                route: Some(PreparedRoute {
                    effort: Default::default(),
                    model,
                    resolver: resolver.clone(),
                    limits,
                }),
                model_alias: model_alias.clone(),
                observe: Arc::new(|_, _| {}),
            }));
            within(headless.create("s1")).await.unwrap();
            Harness {
                _tmp: tmp,
                headless,
                discovery,
                transport,
                refresher,
                resolver,
                task,
            }
        }

        struct Running {
            input: SharedQueueInput,
            trace: Trace,
            handle: tokio::task::JoinHandle<ResultOf<()>>,
        }

        fn spawn_terminal(headless: Arc<LocalClient>) -> Running {
            let clock = Arc::new(ManualClock::new());
            let sink = CaptureSink::new(clock.clone());
            let trace = sink.trace_handle();
            let input = SharedQueueInput::new();
            let loop_input = input.clone();
            let handle = tokio::spawn(async move {
                run_terminal(
                    headless,
                    loop_input,
                    sink,
                    clock,
                    LoopConfig {
                        width: 80,
                        height: 24,
                        tick_interval: Duration::from_secs(3600),
                    },
                )
                .await
            });
            Running {
                input,
                trace,
                handle,
            }
        }

        fn type_text(input: &SharedQueueInput, text: &str) {
            for ch in text.chars() {
                input.push(InputEvent::Char(ch));
            }
        }

        fn trace_has(trace: &Trace, kind: &WriteKind, text: &str) -> bool {
            trace.lock().unwrap().iter().any(|entry| {
                entry.kind == *kind && entry.lines.iter().any(|line| line.contains(text))
            })
        }

        fn is_idle_prompt(line: &str) -> bool {
            line.trim() == "Write a message…"
        }

        fn has_idle_status(trace: &Trace, status: &str) -> bool {
            trace.lock().unwrap().iter().any(|entry| {
                entry.kind == WriteKind::Live
                    && entry.lines.iter().any(|line| line.trim() == status)
                    && entry.lines.iter().any(|line| is_idle_prompt(line))
            })
        }

        /// A notice is committed to the transcript (or drawn by its hook),
        /// so it no longer shows as a live status row.
        fn has_notice(trace: &Trace, text: &str) -> bool {
            trace.lock().unwrap().iter().any(|entry| {
                entry.kind == WriteKind::Committed
                    && entry.lines.iter().any(|line| line.contains(text))
            })
        }

        fn is_idle_live_frame(lines: &[String]) -> bool {
            const SPINNER_GLYPHS: [char; 10] = [
                '\u{280b}', '\u{2819}', '\u{2839}', '\u{2838}', '\u{283c}', '\u{2834}', '\u{2826}',
                '\u{2827}', '\u{2807}', '\u{280f}',
            ];
            lines.iter().any(|line| is_idle_prompt(line))
                && !lines
                    .iter()
                    .flat_map(|line| line.chars())
                    .any(|ch| SPINNER_GLYPHS.contains(&ch))
        }

        fn has_idle_live_after_committed(trace: &Trace, committed: &str) -> bool {
            let trace = trace.lock().unwrap();
            let Some(committed_at) = trace.iter().rposition(|entry| {
                entry.kind == WriteKind::Committed
                    && entry.lines.iter().any(|line| line.contains(committed))
            }) else {
                return false;
            };
            trace[committed_at + 1..]
                .iter()
                .any(|entry| entry.kind == WriteKind::Live && is_idle_live_frame(&entry.lines))
        }

        async fn wait_trace(trace: &Trace, check: impl Fn(&Trace) -> bool) {
            until(|| check(trace)).await;
        }

        async fn wait_live(
            attached: &mut Attached,
            mut accept: impl FnMut(&LiveEvent) -> bool,
        ) -> LiveEvent {
            within(async {
                loop {
                    let event = attached
                        .source
                        .recv()
                        .await
                        .expect("live stream stays open");
                    if accept(&event) {
                        return event;
                    }
                }
            })
            .await
        }

        async fn wait_accepted(attached: &mut Attached) {
            let event = wait_live(attached, |event| {
                matches!(event, LiveEvent::Accepted { .. })
            })
            .await;
            assert!(matches!(event, LiveEvent::Accepted { .. }));
        }

        async fn finish_terminal(running: Running) {
            within(running.handle)
                .await
                .expect("terminal task did not panic")
                .expect("terminal exited cleanly");
        }

        #[tokio::test]
        async fn chatgpt_draft_echoes_and_submits_once_then_dispatches_after_held_validation() {
            let discovery = HeldDiscovery::success(&["gpt-a", "gpt-b"]);
            let h = build_harness(discovery.clone(), None).await;
            let running = spawn_terminal(h.headless.clone());
            h.discovery.wait_started().await;
            assert_eq!(h.discovery.calls(), 1);
            assert_eq!(h.transport.requests(), 0);
            assert_eq!(h.refresher.calls(), 0);
            assert!(
                ModelResolver::resolve(&*h.resolver, Some("gpt-b")).is_err(),
                "discovery has not released its model list yet"
            );
            let mut attached = h.headless.attach().await.unwrap();

            type_text(&running.input, "held draft");
            wait_trace(&running.trace, |trace| {
                trace_has(trace, &WriteKind::Live, "held draft")
            })
            .await;
            assert_eq!(
                h.transport.requests(),
                0,
                "typing must not dispatch a request"
            );

            running.input.push(InputEvent::Enter);
            wait_accepted(&mut attached).await;
            for _ in 0..64 {
                tokio::task::yield_now().await;
            }
            assert!(
                h.headless.is_busy(),
                "the accepted turn waits for readiness"
            );
            assert_eq!(
                h.transport.requests(),
                0,
                "no provider dispatch is authorized while validation is held"
            );
            assert_eq!(h.refresher.calls(), 0);
            assert_eq!(h.discovery.calls(), 1);

            h.discovery.release();
            let event = wait_live(&mut attached, |event| {
                matches!(
                    event,
                    LiveEvent::Completed { .. } | LiveEvent::Failed { .. }
                )
            })
            .await;
            assert!(
                matches!(event, LiveEvent::Completed { .. }),
                "validated turn completed, got {event:?}"
            );
            wait_trace(&running.trace, |trace| {
                has_idle_live_after_committed(trace, "validated reply")
            })
            .await;
            assert_eq!(h.transport.requests(), 1);
            assert_eq!(h.refresher.calls(), 1);
            assert_eq!(h.discovery.calls(), 1);
            assert_eq!(
                ModelResolver::resolve(&*h.resolver, Some("gpt-b")).unwrap(),
                ModelAddress {
                    model: "gpt-b".to_string(),
                    connection: CHATGPT_CONNECTION_ID.to_string(),
                }
            );

            running.input.push(InputEvent::InterruptKey);
            running.input.push(InputEvent::InterruptKey);
            finish_terminal(running).await;
            let transport = h.transport.clone();
            h.shutdown().await;
            assert_eq!(transport.requests(), 1);
        }

        #[tokio::test]
        async fn chatgpt_held_discovery_failure_surfaces_typed_error_without_dispatch() {
            let discovery =
                HeldDiscovery::failure(AuthFailure::denied("discovery_denied", "plan denied"));
            let h = build_harness(discovery, Some("acct-1")).await;
            let running = spawn_terminal(h.headless.clone());
            h.discovery.wait_started().await;
            let mut attached = h.headless.attach().await.unwrap();

            type_text(&running.input, "will fail");
            running.input.push(InputEvent::Enter);
            wait_accepted(&mut attached).await;
            for _ in 0..64 {
                tokio::task::yield_now().await;
            }
            assert_eq!(h.transport.requests(), 0);
            assert_eq!(h.refresher.calls(), 0);

            h.discovery.release();
            let event = wait_live(&mut attached, |event| {
                matches!(
                    event,
                    LiveEvent::Completed { .. } | LiveEvent::Failed { .. }
                )
            })
            .await;
            let LiveEvent::Failed { fault, .. } = event else {
                panic!("expected typed failure, got {event:?}");
            };
            let Fault::Model(error) = fault else {
                panic!("expected model fault, got {fault:?}");
            };
            assert_eq!(error.stop, Stop::AuthDenied);
            assert_eq!(error.code.as_deref(), Some("discovery_denied"));
            assert_eq!(error.provider.as_deref(), Some("openai"));
            assert_eq!(error.connection.as_deref(), Some("chatgpt"));
            assert!(
                error
                    .message
                    .as_deref()
                    .is_some_and(|message| message.contains("plan denied")),
                "failure keeps the sanitized message: {error:?}"
            );
            wait_trace(&running.trace, |trace| {
                has_notice(trace, "No usable credential for chatgpt (discovery_denied)")
                    && has_notice(trace, "/login chatgpt, then /retry")
            })
            .await;
            assert_eq!(
                h.transport.requests(),
                0,
                "failed validation never falls back"
            );
            assert_eq!(h.refresher.calls(), 0);
            assert_eq!(h.discovery.calls(), 1);

            running.input.push(InputEvent::InterruptKey);
            running.input.push(InputEvent::InterruptKey);
            finish_terminal(running).await;
            let transport = h.transport.clone();
            h.shutdown().await;
            assert_eq!(transport.requests(), 0);
        }

        #[tokio::test]
        async fn chatgpt_turn_cancel_and_idle_quit_while_discovery_held_cancel_background() {
            let discovery = HeldDiscovery::success(&["gpt-a"]);
            let h = build_harness(discovery, Some("acct-1")).await;
            let running = spawn_terminal(h.headless.clone());
            h.discovery.wait_started().await;
            let mut attached = h.headless.attach().await.unwrap();

            type_text(&running.input, "cancel me");
            running.input.push(InputEvent::Enter);
            wait_accepted(&mut attached).await;
            assert_eq!(h.transport.requests(), 0);
            assert_eq!(h.refresher.calls(), 0);

            running.input.push(InputEvent::InterruptKey);
            running.input.push(InputEvent::InterruptKey);
            let event = wait_live(&mut attached, |event| {
                matches!(
                    event,
                    LiveEvent::Interrupted { .. } | LiveEvent::Failed { .. }
                )
            })
            .await;
            assert!(
                matches!(event, LiveEvent::Interrupted { .. }),
                "cancelling the pending turn interrupts promptly, got {event:?}"
            );
            assert_eq!(h.transport.requests(), 0);
            assert_eq!(h.refresher.calls(), 0);
            assert_eq!(h.discovery.calls(), 1);
            assert!(
                !h.discovery.dropped(),
                "the launcher's background validation is independent of one turn"
            );
            wait_trace(&running.trace, |trace| {
                has_notice(trace, "interrupted") || has_idle_status(trace, "interrupted")
            })
            .await;

            running.input.push(InputEvent::InterruptKey);
            running.input.push(InputEvent::InterruptKey);
            finish_terminal(running).await;
            assert!(!h.discovery.dropped());
            let transport = h.transport.clone();
            let refresher = h.refresher.clone();
            let discovery = h.discovery.clone();
            h.shutdown().await;
            assert!(discovery.dropped());
            assert_eq!(transport.requests(), 0);
            assert_eq!(refresher.calls(), 0);
            assert_eq!(discovery.calls(), 1);
        }
    }
}
