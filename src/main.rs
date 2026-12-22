//! `mote` binary: interactive terminal and headless entry points
//! over the persistent headless client.
//!
//! Both entry points share one session and the selected command
//! registry (`src/headless.rs`): the interactive client drives the
//! terminal frontend through the production `SessionPort`, the
//! headless client submits literal lines as turns. With no provider
//! options an explicit offline scripted model answers
//! deterministically (echoing the last user entry), runnable end to
//! end without credentials or a network and reading no ambient
//! credentials. `--connection api-key|chatgpt|anthropic --model ID` selects a
//! production provider route exactly (see `src/launcher.rs`); there
//! is no fallback between routes. Run `--help` for flags.

use std::io::{self, BufRead, Write};
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

use mote::contracts::{
    CancelToken, DirectModel, DirectRequest, Entry, Event, Fault, InvokeOutcome, Limits, Message,
    Model, ModelAddress, ModelError, ModelResolver, Observe, Pending, Preview, Reply, Request,
    ResultOf, TurnId,
};
use mote::headless::{PersistentConfig, PersistentHeadless};
use mote::providers::auth::{AccountSource, ModelDiscovery, SiwcBackend, SiwcCredentialSource};
use mote::providers::catalog::{API_KEY_CONNECTION_ID, CHATGPT_CONNECTION_ID};
use mote::providers::openai::OpenAiDecoder;
use mote::providers::transport::ReqwestTransport;
use mote::providers::{ANTHROPIC_CONNECTION_ID, CredentialSource, ProviderDecoder, Transport};
use mote::terminal::{LoopConfig, run_real};
use mote::tools::mcp::{McpClient, McpServerConfig, McpTransport, NativeMcpClient};
use mote::tools::{McpServerEntry, ToolOptions};

mod launcher;

const USAGE: &str = "\
mote — persistent session client (offline scripted model)

Usage:
  mote [options]
  mote --headless [--prompt TEXT]
  mote --headless --invoke NAME [--arg ARG ...]
  mote --connection api-key --model ID [options]
  mote --connection chatgpt --model ID [--account ID] [options]
  mote --connection anthropic --model ID [options]
  mote --login chatgpt [--account ID]

Options:
  --interactive        Run the interactive terminal (default).
  --headless           Read literal prompts from stdin, one turn per
                       non-empty line; '/quit' exits. With --prompt,
                       run a single turn and exit.
  --prompt TEXT        Headless only: run TEXT as one turn, then exit.
  --invoke NAME        Headless only: invoke command NAME through the
                       registry (separate from literal --prompt turns)
                       and exit. NAME may be given with or without
                       the leading '/'.
  --arg ARG            One argument for --invoke; repeatable.
  --session ID         Resume session ID from the store.
  --new ID             Create a new session with this ID.
                       (Default: create a generated `s-<pid>-<time>` ID.)
  --store DIR          Session store root (default: .mote/store).
  --dir DIR            Working directory recorded for new sessions,
                       resolved to an absolute path (created if
                       needed; default: current directory).
  --init PATH          Plugin init file (Luau { \"./plugin.luau\", ... }).
  --home DIR           Plugin home directory.
  --mcp NAME=[\"program\",\"arg\",...]
                       Configure an MCP server over stdio;
                       repeatable. The JSON array is the command
                       argv (no shell parsing). NAME must be
                       non-empty, unique, contain no \"__\", and
                       not end in '_'.
  --hide-tool NAME     Hide the named tool from the model;
                       repeatable.
  --connection NAME    Production provider route: api-key, chatgpt
                       or anthropic. Requires --model ID; there is
                       no fallback to another route. Without
                       --connection the offline scripted model runs
                       and no ambient credentials are read. api-key
                       reads OPENAI_API_KEY and anthropic reads
                       ANTHROPIC_API_KEY (only for the explicit
                       route named); chatgpt never reads either.
  --model ID           Provider model id for --connection. For
                       chatgpt the id must be discovered for the
                       signed-in account.
  --login chatgpt      Browser sign-in for ChatGPT (siwc). The
                       credential is stored in the per-user
                       application store (XDG_DATA_HOME/mote or
                       ~/.local/share/mote), independent of this
                       project. Exits after sign-in unless
                       --connection/--model are also given.
  --account ID         Pin this run/login to the stored ChatGPT
                       account ID (chatgpt routes only).
  -h, --help           Print this usage and exit.
";

/// An explicit production provider route ([`Cli::connection`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ConnectionArg {
    ApiKey,
    ChatGpt,
    Anthropic,
}

impl ConnectionArg {
    fn parse(value: &str) -> Result<ConnectionArg, String> {
        match value {
            "api-key" => Ok(ConnectionArg::ApiKey),
            "chatgpt" => Ok(ConnectionArg::ChatGpt),
            "anthropic" => Ok(ConnectionArg::Anthropic),
            other => Err(format!("unknown connection {other}\n\n{USAGE}")),
        }
    }
    fn connection_id(self) -> &'static str {
        match self {
            ConnectionArg::ApiKey => API_KEY_CONNECTION_ID,
            ConnectionArg::ChatGpt => CHATGPT_CONNECTION_ID,
            ConnectionArg::Anthropic => ANTHROPIC_CONNECTION_ID,
        }
    }
}

#[derive(Debug, Default)]
struct Cli {
    store: PathBuf,
    dir: PathBuf,
    init: Option<PathBuf>,
    home: Option<PathBuf>,
    session: Option<String>,
    new: Option<String>,
    headless: bool,
    connection: Option<ConnectionArg>,
    model: Option<String>,
    login: Option<String>,
    account: Option<String>,
    prompt: Option<String>,
    invoke: Option<String>,
    invoke_args: Vec<String>,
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
fn parse_mcp_spec(value: &str, existing: &[McpServerConfig]) -> Result<McpServerConfig, String> {
    let (name, argv_json) = value.split_once('=').ok_or_else(|| {
        format!("--mcp needs NAME=[\"program\",\"arg\",...], got {value:?}\n\n{USAGE}")
    })?;
    if name.is_empty() || name.contains("__") || name.ends_with('_') {
        return Err(format!(
            "ambiguous mcp server name {name:?}: must be non-empty, \
             contain no \"__\", and not end with '_'\n\n{USAGE}"
        ));
    }
    if existing.iter().any(|config| config.name == name) {
        return Err(format!("duplicate mcp server name {name:?}\n\n{USAGE}"));
    }
    let argv: Vec<String> = serde_json::from_str(argv_json).map_err(|error| {
        format!(
            "--mcp for server {name:?} needs a JSON array of strings \
             ([\"program\",\"arg\",...]): {error}\n\n{USAGE}"
        )
    })?;
    let (command, args) = argv
        .split_first()
        .ok_or_else(|| format!("--mcp for server {name:?} needs a non-empty command\n\n{USAGE}"))?;
    if command.is_empty() {
        return Err(format!(
            "--mcp for server {name:?} needs a non-empty command\n\n{USAGE}"
        ));
    }
    Ok(McpServerConfig {
        name: name.to_string(),
        transport: McpTransport::Stdio {
            command: command.clone(),
            args: args.to_vec(),
        },
    })
}

fn parse_cli() -> Result<Option<Cli>, String> {
    parse_cli_from(std::env::args().skip(1))
}

fn parse_cli_from(args: impl Iterator<Item = String>) -> Result<Option<Cli>, String> {
    let mut cli = Cli {
        store: PathBuf::from(".mote/store"),
        dir: PathBuf::from("."),
        ..Default::default()
    };
    let mut args = args.peekable();
    while let Some(arg) = args.next() {
        let (flag, inline_value) = match arg.split_once('=') {
            Some((flag, value)) if flag.starts_with("--") => {
                (flag.to_string(), Some(value.to_string()))
            }
            _ => (arg, None),
        };
        let mut take_value = |name: &str| -> Result<String, String> {
            if let Some(value) = inline_value.clone() {
                return Ok(value);
            }
            args.next()
                .ok_or_else(|| format!("{name} needs a value\n\n{USAGE}"))
        };
        match flag.as_str() {
            "-h" | "--help" => return Ok(None),
            "--interactive" => cli.headless = false,
            "--headless" => cli.headless = true,
            "--store" => cli.store = PathBuf::from(take_value("--store")?),
            "--dir" => cli.dir = PathBuf::from(take_value("--dir")?),
            "--init" => cli.init = Some(PathBuf::from(take_value("--init")?)),
            "--home" => cli.home = Some(PathBuf::from(take_value("--home")?)),
            "--session" => cli.session = Some(take_value("--session")?),
            "--new" => cli.new = Some(take_value("--new")?),
            "--prompt" => cli.prompt = Some(take_value("--prompt")?),
            "--invoke" => cli.invoke = Some(take_value("--invoke")?),
            "--arg" => cli.invoke_args.push(take_value("--arg")?),
            "--mcp" => {
                let value = take_value("--mcp")?;
                let config = parse_mcp_spec(&value, &cli.mcp_servers)?;
                cli.mcp_servers.push(config);
            }
            "--hide-tool" => {
                let value = take_value("--hide-tool")?;
                if value.trim().is_empty() {
                    return Err(format!("--hide-tool needs a tool name\n\n{USAGE}"));
                }
                cli.hide_tools.push(value);
            }
            "--connection" => {
                cli.connection = Some(ConnectionArg::parse(&take_value("--connection")?)?)
            }
            "--model" => cli.model = Some(take_value("--model")?),
            "--login" => cli.login = Some(take_value("--login")?),
            "--account" => cli.account = Some(take_value("--account")?),
            other => return Err(format!("unknown option {other}\n\n{USAGE}")),
        }
    }
    if cli.prompt.is_some() && !cli.headless {
        return Err(format!("--prompt is only valid with --headless\n\n{USAGE}"));
    }
    if cli.invoke.is_some() && !cli.headless {
        return Err(format!("--invoke is only valid with --headless\n\n{USAGE}"));
    }
    if cli.invoke.is_none() && !cli.invoke_args.is_empty() {
        return Err(format!("--arg requires --invoke\n\n{USAGE}"));
    }
    if cli.prompt.is_some() && cli.invoke.is_some() {
        return Err(format!(
            "--prompt and --invoke cannot be combined\n\n{USAGE}"
        ));
    }
    match (cli.connection, cli.model.is_some()) {
        (Some(_), false) => {
            return Err(format!("--model is required with --connection\n\n{USAGE}"));
        }
        (None, true) => {
            return Err(format!("--model requires --connection\n\n{USAGE}"));
        }
        _ => {}
    }
    if cli.model.as_deref() == Some("") {
        return Err(format!("--model needs a non-empty model id\n\n{USAGE}"));
    }
    if let Some(login) = &cli.login {
        if login != "chatgpt" {
            return Err(format!("--login only supports chatgpt\n\n{USAGE}"));
        }
        if cli.connection == Some(ConnectionArg::ApiKey) {
            return Err(format!(
                "--login chatgpt cannot be combined with --connection api-key\n\n{USAGE}"
            ));
        }
        if cli.connection == Some(ConnectionArg::Anthropic) {
            return Err(format!(
                "--login chatgpt cannot be combined with --connection anthropic\n\n{USAGE}"
            ));
        }
    }
    if cli.account.as_deref() == Some("") {
        return Err(format!("--account needs a non-empty account id\n\n{USAGE}"));
    }
    if cli.account.is_some()
        && cli.connection != Some(ConnectionArg::ChatGpt)
        && cli.login.is_none()
    {
        return Err(format!(
            "--account is only valid with --connection chatgpt\n\n{USAGE}"
        ));
    }
    if cli.session.is_some() && cli.new.is_some() {
        return Err(format!("--session and --new cannot be combined\n\n{USAGE}"));
    }
    Ok(Some(cli))
}

// ---------------------------------------------------------------------------
// Explicit offline scripted model for runs without a provider route.
// ---------------------------------------------------------------------------

fn scripted_reply(input: &[Message]) -> Reply {
    let mut last_user: Option<String> = None;
    let mut summarize = false;
    for message in input {
        match message {
            Message::Instruction(text) if text.contains("Summarize") => summarize = true,
            Message::Conversation(Entry::User(text)) => last_user = Some(text.clone()),
            _ => {}
        }
    }
    let text = if summarize {
        "(scripted) summary of the earlier conversation".to_string()
    } else {
        match last_user {
            Some(text) => format!("(scripted) {text}"),
            None => "(scripted) ready".to_string(),
        }
    };
    Reply {
        usage: None,
        metadata: None,
        text,
        calls: Vec::new(),
    }
}

struct ScriptedModel;

impl Model for ScriptedModel {
    fn attempt(
        &self,
        req: Arc<Request>,
        _cancel: CancelToken,
        emit: Arc<dyn Fn(Preview) + Send + Sync>,
    ) -> Pending<'_, Result<Reply, ModelError>> {
        let reply = scripted_reply(&req.input);
        emit(Preview::Text(reply.text.clone()));
        Box::pin(async move { Ok(reply) })
    }
}

impl DirectModel for ScriptedModel {
    fn request(&self, req: DirectRequest, cancel: CancelToken) -> Pending<'_, ResultOf<Reply>> {
        let reply = scripted_reply(&req.input);
        Box::pin(async move {
            cancel.check()?;
            Ok(reply)
        })
    }
}

struct ScriptedResolver;

impl ModelResolver for ScriptedResolver {
    fn resolve(&self, alias: Option<&str>) -> ResultOf<ModelAddress> {
        Ok(ModelAddress {
            model: alias.unwrap_or("scripted").to_string(),
            connection: "offline".to_string(),
        })
    }
}

// ---------------------------------------------------------------------------
// Provider route selection and production construction.
// ---------------------------------------------------------------------------

/// The route a run will take. `env_key` is supplied by the caller,
/// which reads `OPENAI_API_KEY` *only* when the api-key connection
/// was explicitly chosen and `ANTHROPIC_API_KEY` *only* when the
/// anthropic connection was — the chatgpt and offline routes never
/// see either, so ambient credentials cannot leak into those runs.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Route {
    Offline,
    ApiKey { key: String },
    Anthropic { key: String },
    ChatGpt { account: Option<String> },
}

fn select_route(cli: &Cli, env_key: Option<String>) -> Result<Route, String> {
    match cli.connection {
        None => Ok(Route::Offline),
        Some(ConnectionArg::ApiKey) => {
            let key = env_key
                .filter(|key| !key.trim().is_empty())
                .ok_or_else(|| {
                    "OPENAI_API_KEY is not set; export it for --connection api-key, \
                     or choose another connection"
                        .to_string()
                })?;
            Ok(Route::ApiKey { key })
        }
        Some(ConnectionArg::Anthropic) => {
            let key = env_key
                .filter(|key| !key.trim().is_empty())
                .ok_or_else(|| {
                    "ANTHROPIC_API_KEY is not set; export it for --connection anthropic, \
                     or choose another connection"
                        .to_string()
                })?;
            Ok(Route::Anthropic { key })
        }
        Some(ConnectionArg::ChatGpt) => Ok(Route::ChatGpt {
            account: cli.account.clone(),
        }),
    }
}

/// Per-user application store for production credentials, independent
/// of any project directory: `$XDG_DATA_HOME/mote`, else
/// `~/.local/share/mote`.
fn usable_store_base(value: Option<&std::ffi::OsStr>) -> Option<PathBuf> {
    let path = PathBuf::from(value.filter(|value| !value.is_empty())?);
    if path.is_absolute()
        && !path
            .components()
            .any(|component| matches!(component, std::path::Component::ParentDir))
    {
        Some(path)
    } else {
        None
    }
}

/// Resolve the per-user application store under an absolute
/// `XDG_DATA_HOME` or `HOME`. Relative or `..`-containing values are
/// never used, and there is no relative fallback: without an absolute
/// base this is an error rather than a project-local store.
fn application_store_dir_from(
    xdg: Option<&std::ffi::OsStr>,
    home: Option<&std::ffi::OsStr>,
) -> Result<PathBuf, String> {
    if let Some(base) = usable_store_base(xdg) {
        return Ok(base.join("mote"));
    }
    if let Some(home) = usable_store_base(home) {
        return Ok(home.join(".local").join("share").join("mote"));
    }
    Err(
        "cannot determine a private per-user application store directory; \
         set XDG_DATA_HOME or HOME to an absolute path"
            .to_string(),
    )
}

fn application_store_dir() -> Result<PathBuf, String> {
    application_store_dir_from(
        std::env::var_os("XDG_DATA_HOME").as_deref(),
        std::env::var_os("HOME").as_deref(),
    )
}

/// Create only the *parent* of the resolved private store directory
/// (the user's data directory, e.g. `~/.local/share` or
/// `XDG_DATA_HOME`) when it is missing, so a fresh home works. The
/// final `mote` component is never created here: siwc
/// `PrivateFiles::open` creates it owner-only (0700 on Unix), and a
/// directory we created with umask permissions would fail its
/// privacy check.
fn ensure_store_parent(dir: &Path) -> Result<(), String> {
    let parent = dir
        .parent()
        .ok_or_else(|| "application store directory has no parent".to_string())?;
    std::fs::create_dir_all(parent).map_err(|error| {
        format!(
            "cannot create application store parent {}: {error}",
            parent.display()
        )
    })
}

fn siwc_backend() -> Result<Arc<SiwcBackend>, String> {
    let dir = application_store_dir()?;
    ensure_store_parent(&dir)?;
    SiwcBackend::private_files("mote", &dir)
        .map(Arc::new)
        .map_err(|failure| launcher::auth_message(&failure))
}

fn production_deps() -> Result<launcher::ClientDeps, String> {
    let transport: Arc<dyn Transport> = Arc::new(ReqwestTransport::new().map_err(|error| {
        let code = error
            .into_model_error()
            .code
            .as_deref()
            .unwrap_or("http_client_failed")
            .to_string();
        format!("failed to build the HTTP client ({code})")
    })?);
    let decoder: Arc<dyn ProviderDecoder> = Arc::new(OpenAiDecoder::new());
    Ok(launcher::ClientDeps { transport, decoder })
}

/// HTTP client for the Anthropic route, mirroring the production
/// transport's policy (redirects refused, no protocol retry, bounded
/// connect/read): the Anthropic adapter owns its send, so the same
/// no-double-submit guarantees are built into its client here.
fn anthropic_http_client() -> Result<reqwest::Client, String> {
    reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .retry(reqwest::retry::never())
        .connect_timeout(std::time::Duration::from_secs(10))
        .read_timeout(std::time::Duration::from_secs(60))
        .build()
        .map_err(|_| "failed to build the HTTP client (http_client_failed)".to_string())
}

/// Browser sign-in (`--login chatgpt`): start the siwc flow (returning
/// sign-in for `--account`/the selected account, else a new
/// registration), open the browser, wait for completion, and persist
/// the selection. The secret-bearing start link is never printed.
/// Returns the signed-in account id for pinning a same-process run;
/// the id (a local identifier, never a credential) is printed on
/// success so the user can pass it back via `--account`.
async fn run_login(account: Option<&str>) -> Result<String, String> {
    let backend = siwc_backend()?;
    let cancel = CancelToken::new();
    let begin_id: Option<String> = match account {
        Some(id) => Some(id.to_string()),
        None => backend
            .selected_account(cancel.clone())
            .await
            .map_err(|failure| launcher::auth_message(&failure))?
            .map(|record| record.account_id),
    };
    let attempt = backend
        .begin_login(begin_id.as_deref())
        .map_err(|failure| launcher::auth_message(&failure))?;
    attempt
        .open_browser()
        .map_err(|failure| launcher::auth_message(&failure))?;
    let record = attempt
        .finish(cancel.clone(), std::time::Duration::from_secs(300))
        .await
        .map_err(|failure| launcher::auth_message(&failure))?;
    backend
        .select_account(Some(&record.account_id), cancel)
        .await
        .map_err(|failure| launcher::auth_message(&failure))?;
    eprintln!(
        "mote: signed in to ChatGPT (account {}); pass --account {} to pin this account",
        record.account_id, record.account_id
    );
    Ok(record.account_id)
}

type BuiltRoute = (
    Arc<dyn Model>,
    Arc<dyn ModelResolver>,
    Option<String>,
    Limits,
    String,
);

/// Build the model/resolver/limits for the selected route.
/// `login_account` is the account just signed in via `--login` in
/// this process, used only when `--account` did not pin another.
async fn build_route(cli: &Cli, login_account: Option<String>) -> Result<BuiltRoute, String> {
    // The environment is read only for the explicitly chosen
    // api-key/anthropic route named by --connection; every other
    // route receives no key at all.
    let env_key = match cli.connection {
        Some(ConnectionArg::ApiKey) => std::env::var("OPENAI_API_KEY").ok(),
        Some(ConnectionArg::Anthropic) => std::env::var("ANTHROPIC_API_KEY").ok(),
        _ => None,
    };
    let model_id = cli.model.clone().unwrap_or_default();
    match select_route(cli, env_key)? {
        Route::Offline => Ok((
            Arc::new(ScriptedModel) as Arc<dyn Model>,
            Arc::new(ScriptedResolver) as Arc<dyn ModelResolver>,
            None,
            Limits {
                window: 100_000,
                reserve: 1_000,
                framing: 100,
            },
            "offline scripted model - replies are labeled (scripted) echoes; \
             no provider is configured"
                .to_string(),
        )),
        Route::ApiKey { key } => {
            let label = format!(
                "provider {} model {model_id}",
                ConnectionArg::ApiKey.connection_id()
            );
            let built = launcher::build_api_key_launcher(&model_id, key, production_deps()?)?;
            Ok((
                built.model,
                built.resolver,
                Some(built.alias),
                built.limits,
                label,
            ))
        }
        Route::Anthropic { key } => {
            let label = format!(
                "provider {} model {model_id}",
                ConnectionArg::Anthropic.connection_id()
            );
            let built =
                launcher::build_anthropic_launcher(&model_id, key, anthropic_http_client()?)?;
            Ok((
                built.model,
                built.resolver,
                Some(built.alias),
                built.limits,
                label,
            ))
        }
        Route::ChatGpt { account } => {
            let label = format!(
                "provider {} model {model_id}",
                ConnectionArg::ChatGpt.connection_id()
            );
            let backend = siwc_backend()?;
            let accounts: Arc<dyn AccountSource> = backend.clone();
            let discovery: Arc<dyn ModelDiscovery> = backend.clone();
            let factory_backend = backend.clone();
            let pinned = account.or(login_account);
            let built = launcher::build_chatgpt_launcher(
                &model_id,
                pinned.as_deref(),
                &*accounts,
                &*discovery,
                move |account_id| {
                    let source = SiwcCredentialSource::new(factory_backend, CHATGPT_CONNECTION_ID)
                        .with_account(account_id);
                    Arc::new(source) as Arc<dyn CredentialSource>
                },
                production_deps()?,
                CancelToken::new(),
            )
            .await?;
            Ok((
                built.model,
                built.resolver,
                Some(built.alias),
                built.limits,
                label,
            ))
        }
    }
}

// ---------------------------------------------------------------------------
// Entry points.
// ---------------------------------------------------------------------------

fn generated_session_id() -> String {
    let secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_secs())
        .unwrap_or(0);
    format!("s-{}-{secs}", std::process::id())
}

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
            Event::Failed(fault) => {
                let _ = writeln!(stdout, " [failed: {fault:?}]");
            }
            _ => {}
        }
    })
}

/// Resolve `--dir` to an absolute, canonical path (creating it if
/// needed) so the directory recorded for new sessions stays valid
/// regardless of the process working directory later.
fn absolute_dir(dir: &Path) -> Result<PathBuf, String> {
    std::fs::create_dir_all(dir)
        .map_err(|error| format!("cannot create directory {}: {error}", dir.display()))?;
    let absolute = if dir.is_absolute() {
        dir.to_path_buf()
    } else {
        std::env::current_dir()
            .map_err(|error| format!("cannot read current directory: {error}"))?
            .join(dir)
    };
    absolute
        .canonicalize()
        .map_err(|error| format!("cannot resolve directory {}: {error}", dir.display()))
}

async fn run_headless(
    headless: &PersistentHeadless,
    prompt: Option<String>,
    invoke: Option<(String, Vec<String>)>,
) -> Result<(), String> {
    let format = |fault: Fault| format!("{fault:?}");
    if let Some((name, arguments)) = invoke {
        let display = name.trim_start_matches('/');
        // Commands route through the registry, never as literal
        // prompt text, so scripts can drive /fork, /compact,
        // /reload and plugin commands without a model turn.
        match headless
            .invoke_command(&name, arguments)
            .await
            .map_err(format)?
        {
            InvokeOutcome::Handled => {
                println!("/{display}: handled");
                return Ok(());
            }
            InvokeOutcome::MissingArgs => {
                return Err(format!("/{display} needs arguments"));
            }
            InvokeOutcome::Unavailable => {
                return Err(format!("/{display} unavailable"));
            }
        }
    }
    if let Some(text) = prompt {
        headless.turn(text).await.map_err(format)?;
        return Ok(());
    }
    let stdin = io::stdin();
    for line in stdin.lock().lines() {
        let line = line.map_err(|error| error.to_string())?;
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        if line == "/quit" {
            break;
        }
        // A fault (in particular a failed save) exits the headless
        // client, matching the interactive client's fatal path.
        headless.turn(line.to_string()).await.map_err(format)?;
    }
    Ok(())
}

/// Discover tools from exactly the MCP servers configured with
/// `--mcp`, in order, over one shared native client. Called only
/// on the run path — never for `--help` (which returns during
/// parsing) or a login-only run (which returns before this).
async fn discover_mcp_servers(configs: &[McpServerConfig]) -> Result<Vec<McpServerEntry>, String> {
    let client: Arc<dyn McpClient> = Arc::new(NativeMcpClient::new());
    let mut entries = Vec::with_capacity(configs.len());
    for config in configs {
        let tools = client
            .discover(config)
            .await
            .map_err(|fault| format!("mcp server {:?} discovery failed: {fault:?}", config.name))?;
        entries.push(McpServerEntry {
            config: config.clone(),
            client: Arc::clone(&client),
            tools,
        });
    }
    Ok(entries)
}

async fn run() -> Result<(), String> {
    let cli = match parse_cli()? {
        Some(cli) => cli,
        None => {
            print!("{USAGE}");
            return Ok(());
        }
    };
    // `--login chatgpt` runs (and by default ends) before any session
    // work; with a chatgpt connection it also pins this run.
    let login_account = if cli.login.is_some() {
        let signed_in = run_login(cli.account.as_deref()).await?;
        if cli.connection.is_none() {
            return Ok(());
        }
        Some(signed_in)
    } else {
        None
    };
    std::fs::create_dir_all(&cli.store)
        .map_err(|error| format!("cannot create store {}: {error}", cli.store.display()))?;
    let directory = absolute_dir(&cli.dir)?;
    let observe: Observe = if cli.headless {
        headless_observe()
    } else {
        Arc::new(|_, _| {})
    };
    let (model, resolver, model_alias, limits, provider_label) =
        build_route(&cli, login_account).await?;
    let mut options = ToolOptions::default();
    options.hidden = cli.hide_tools.iter().cloned().collect();
    options.mcp_servers = discover_mcp_servers(&cli.mcp_servers).await?;
    let headless = Arc::new(PersistentHeadless::new_with_tools(
        PersistentConfig {
            init: cli.init.clone(),
            home: cli.home.clone(),
            store_root: cli.store.clone(),
            directory,
            model,
            resolver,
            model_alias,
            limits,
            observe,
        },
        options,
    ));
    // Shutdown runs on every path once the headless exists —
    // including open failures and terminal/headless errors —
    // so a failed save or a fatal terminal fault still tears
    // the session/VM down cleanly instead of abandoning it.
    // `shutdown` itself cancels any active turn and starts no
    // new one, so EOF after a prompted turn cannot block here
    // on work the user already left.
    let outcome = open_and_run(&headless, &cli, &provider_label).await;
    headless.shutdown().await;
    outcome
}

async fn open_and_run(
    headless: &Arc<PersistentHeadless>,
    cli: &Cli,
    provider_label: &str,
) -> Result<(), String> {
    let format = |fault: Fault| format!("{fault:?}");
    match (&cli.session, &cli.new) {
        (Some(id), _) => headless.resume(id).await.map_err(format)?,
        (None, Some(id)) => headless.create(id).await.map_err(format)?,
        (None, None) => headless
            .create(&generated_session_id())
            .await
            .map_err(format)?,
    };
    eprintln!("mote: {provider_label}");
    if let Some(id) = headless.session_id() {
        eprintln!("mote: session {id} (resume with --session {id})");
    }
    let command_diagnostics = headless.command_diagnostics();
    for diagnostic in &command_diagnostics {
        eprintln!("mote: command diagnostic: {diagnostic}");
    }
    // Plugin setup/load warnings collected at VM open are not part
    // of the registry diagnostics above; surface them here, before
    // the terminal takes over, so interactive startup shows them
    // too. Registry messages routed into diagnostics() at VM open
    // were already printed above and are not repeated.
    for diagnostic in headless.diagnostics() {
        if command_diagnostics.contains(&diagnostic.message) {
            continue;
        }
        match &diagnostic.owner {
            Some(owner) => eprintln!("mote: diagnostic: {owner}: {}", diagnostic.message),
            None => eprintln!("mote: diagnostic: {}", diagnostic.message),
        }
    }
    if cli.headless {
        let invoke = cli.invoke.clone().zip(Some(cli.invoke_args.clone()));
        run_headless(headless, cli.prompt.clone(), invoke).await?;
    } else {
        run_real(Arc::clone(headless), LoopConfig::default())
            .await
            .map_err(format)?;
    }
    Ok(())
}

#[tokio::main]
async fn main() -> ExitCode {
    match run().await {
        Ok(()) => ExitCode::SUCCESS,
        Err(message) => {
            eprintln!("mote: {message}");
            ExitCode::FAILURE
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(args: &[&str]) -> Result<Cli, String> {
        let cli = parse_cli_from(args.iter().map(|arg| arg.to_string()))?;
        cli.ok_or_else(|| "help requested".to_string())
    }

    #[test]
    fn defaults_are_offline_with_no_provider_options() {
        let cli = parse(&[]).unwrap();
        assert_eq!(cli.connection, None);
        assert_eq!(cli.model, None);
        assert_eq!(cli.login, None);
        assert_eq!(cli.account, None);
        assert!(!cli.headless);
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
        assert_eq!(cli.connection, Some(ConnectionArg::ChatGpt));
        assert_eq!(cli.model.as_deref(), Some("gpt-x"));
        assert_eq!(cli.account.as_deref(), Some("acct-1"));

        let cli = parse(&["--connection=api-key", "--model=gpt-y"]).unwrap();
        assert_eq!(cli.connection, Some(ConnectionArg::ApiKey));
        assert_eq!(cli.model.as_deref(), Some("gpt-y"));

        let cli = parse(&["--connection", "anthropic", "--model", "claude-x"]).unwrap();
        assert_eq!(cli.connection, Some(ConnectionArg::Anthropic));
        assert_eq!(cli.model.as_deref(), Some("claude-x"));
        assert_eq!(
            ConnectionArg::Anthropic.connection_id(),
            ANTHROPIC_CONNECTION_ID
        );

        let cli = parse(&["--login", "chatgpt"]).unwrap();
        assert_eq!(cli.login.as_deref(), Some("chatgpt"));
        assert_eq!(cli.connection, None);
    }

    #[test]
    fn rejects_incoherent_provider_options() {
        for args in [
            vec!["--connection", "bogus", "--model", "gpt-x"],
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
    fn parses_mcp_and_hide_tool_options() {
        assert!(USAGE.contains("--mcp"));
        assert!(USAGE.contains("--hide-tool"));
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
            McpTransport::Stdio { command, args } => {
                assert_eq!(command, "srv-bin");
                assert_eq!(args, &["--flag".to_string(), "a b".to_string()]);
            }
            McpTransport::LocalDuplex => panic!("expected stdio transport"),
        }
        assert_eq!(cli.mcp_servers[1].name, "db");
        match &cli.mcp_servers[1].transport {
            McpTransport::Stdio { command, args } => {
                assert_eq!(command, "/bin/true");
                assert!(args.is_empty());
            }
            McpTransport::LocalDuplex => panic!("expected stdio transport"),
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
        let duplicate = parse(&["--mcp", "github=[\"a\"]", "--mcp", "github=[\"b\"]"]).unwrap_err();
        assert!(
            duplicate.contains("duplicate mcp server name"),
            "{duplicate}"
        );
        let ambiguous = parse(&["--mcp", "git__hub=[\"a\"]"]).unwrap_err();
        assert!(
            ambiguous.contains("ambiguous mcp server name"),
            "{ambiguous}"
        );
    }

    fn cli_with(connection: Option<ConnectionArg>) -> Cli {
        Cli {
            connection,
            ..Cli::default()
        }
    }

    #[test]
    fn route_selection_never_leaks_env_key_to_other_routes() {
        // No connection: offline even with an ambient key present.
        let route = select_route(&cli_with(None), Some("ambient-secret".to_string())).unwrap();
        assert_eq!(route, Route::Offline);
        assert!(!format!("{route:?}").contains("ambient-secret"));

        // ChatGPT: the environment key is ignored entirely.
        let route = select_route(
            &cli_with(Some(ConnectionArg::ChatGpt)),
            Some("ambient-secret".into()),
        )
        .unwrap();
        assert_eq!(route, Route::ChatGpt { account: None });
        assert!(!format!("{route:?}").contains("ambient-secret"));

        let mut cli = cli_with(Some(ConnectionArg::ChatGpt));
        cli.account = Some("acct-9".to_string());
        assert_eq!(
            select_route(&cli, None).unwrap(),
            Route::ChatGpt {
                account: Some("acct-9".to_string())
            }
        );
    }

    #[test]
    fn route_selection_api_key_requires_the_explicit_env_key() {
        let cli = cli_with(Some(ConnectionArg::ApiKey));
        let missing = select_route(&cli, None).unwrap_err();
        assert!(missing.contains("OPENAI_API_KEY is not set"), "{missing}");
        let blank = select_route(&cli, Some("  ".to_string())).unwrap_err();
        assert!(blank.contains("OPENAI_API_KEY is not set"), "{blank}");
        let route = select_route(&cli, Some("test-key-not-real".to_string())).unwrap();
        assert_eq!(
            route,
            Route::ApiKey {
                key: "test-key-not-real".to_string()
            }
        );
    }

    #[test]
    fn route_selection_anthropic_requires_the_explicit_env_key() {
        let cli = cli_with(Some(ConnectionArg::Anthropic));
        let missing = select_route(&cli, None).unwrap_err();
        assert!(
            missing.contains("ANTHROPIC_API_KEY is not set"),
            "{missing}"
        );
        let blank = select_route(&cli, Some("  ".to_string())).unwrap_err();
        assert!(blank.contains("ANTHROPIC_API_KEY is not set"), "{blank}");
        let route = select_route(&cli, Some("test-key-not-real".to_string())).unwrap();
        assert_eq!(
            route,
            Route::Anthropic {
                key: "test-key-not-real".to_string()
            }
        );
        // The OpenAI key is never accepted for this route: selection
        // only ever sees the value build_route read from
        // ANTHROPIC_API_KEY, and a missing one fails above.
        assert_eq!(cli.connection, Some(ConnectionArg::Anthropic));
    }

    #[test]
    fn application_store_dir_requires_absolute_bases_without_parent_components() {
        let xdg = std::ffi::OsString::from("/data");
        let home = std::ffi::OsString::from("/home/user");
        assert_eq!(
            application_store_dir_from(Some(&xdg), Some(&home)).unwrap(),
            PathBuf::from("/data/mote")
        );
        // A relative XDG value is never used; an absolute HOME wins.
        let relative = std::ffi::OsString::from("relative/data");
        assert_eq!(
            application_store_dir_from(Some(&relative), Some(&home)).unwrap(),
            PathBuf::from("/home/user/.local/share/mote")
        );
        // No absolute base anywhere: an error, never a relative path.
        assert!(application_store_dir_from(Some(&relative), None).is_err());
        let relative_home = std::ffi::OsString::from("relative/home");
        assert!(application_store_dir_from(None, Some(&relative_home)).is_err());
        let parent = std::ffi::OsString::from("/data/../etc");
        assert!(application_store_dir_from(Some(&parent), None).is_err());
        let empty = std::ffi::OsString::from("");
        assert!(application_store_dir_from(Some(&empty), Some(&empty)).is_err());
        assert!(application_store_dir_from(None, None).is_err());
    }

    #[test]
    fn fresh_home_parent_is_created_then_private_files_creates_owner_only_store() {
        // A temp "empty home": nothing under it exists yet. No
        // environment is read or changed and no client/login runs —
        // only local directory creation is exercised.
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let root = std::env::temp_dir().join(format!(
            "mote-fresh-home-test-{}-{nanos}",
            std::process::id()
        ));
        let home = root.join("home");
        let dir = application_store_dir_from(None, Some(home.as_os_str())).unwrap();
        assert!(!dir.parent().unwrap().exists());

        ensure_store_parent(&dir).unwrap();
        assert!(dir.parent().unwrap().is_dir());
        assert!(!dir.exists(), "the store dir itself is left to siwc");

        // PrivateFiles creates the final component and rejects
        // anything less than owner-only, so a successful open here
        // proves the permissions it created are private.
        let backend = SiwcBackend::private_files("mote", &dir).unwrap();
        drop(backend);
        assert!(dir.is_dir());
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(&dir).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode, 0o700, "store directory must be owner-only");
        }
        let _ = std::fs::remove_dir_all(&root);
    }
}
