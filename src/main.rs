//! `mote` binary: interactive terminal and headless entry points
//! over the persistent headless client.
//!
//! Both entry points share one session and the selected command
//! registry (`src/headless.rs`): the interactive client drives the
//! terminal frontend through the production `SessionPort`, the
//! headless client submits literal lines as turns. Until Phase 4
//! there are no model providers: an explicit offline scripted
//! model answers deterministically (echoing the last user entry),
//! so the binary is runnable end to end without credentials or a
//! network. Run `--help` for flags.

use std::io::{self, BufRead, Write};
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

use mote::contracts::{
    CancelToken, DirectModel, DirectRequest, Entry, Event, Fault, InvokeOutcome, Limits, Message,
    Model, ModelAddress, ModelResolver, Observe, Pending, Preview, Reply, Request, ResultOf, Stop,
    TurnId,
};
use mote::headless::{PersistentConfig, PersistentHeadless};
use mote::terminal::{LoopConfig, run_real};

const USAGE: &str = "\
mote — persistent session client (offline scripted model)

Usage:
  mote [options]
  mote --headless [--prompt TEXT]
  mote --headless --invoke NAME [--arg ARG ...]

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
  -h, --help           Print this usage and exit.
";

#[derive(Debug, Default)]
struct Cli {
    store: PathBuf,
    dir: PathBuf,
    init: Option<PathBuf>,
    home: Option<PathBuf>,
    session: Option<String>,
    new: Option<String>,
    headless: bool,
    prompt: Option<String>,
    invoke: Option<String>,
    invoke_args: Vec<String>,
}

fn parse_cli() -> Result<Option<Cli>, String> {
    let mut cli = Cli {
        store: PathBuf::from(".mote/store"),
        dir: PathBuf::from("."),
        ..Default::default()
    };
    let mut args = std::env::args().skip(1).peekable();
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
    if cli.session.is_some() && cli.new.is_some() {
        return Err(format!("--session and --new cannot be combined\n\n{USAGE}"));
    }
    Ok(Some(cli))
}

// ---------------------------------------------------------------------------
// Explicit offline scripted model (Phase 4 replaces this with providers).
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
        text,
        calls: Vec::new(),
    }
}

struct ScriptedModel;

impl Model for ScriptedModel {
    fn attempt(
        &self,
        req: Arc<Request>,
        emit: Arc<dyn Fn(Preview) + Send + Sync>,
    ) -> Pending<'_, Result<Reply, Stop>> {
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

async fn run() -> Result<(), String> {
    let cli = match parse_cli()? {
        Some(cli) => cli,
        None => {
            print!("{USAGE}");
            return Ok(());
        }
    };
    std::fs::create_dir_all(&cli.store)
        .map_err(|error| format!("cannot create store {}: {error}", cli.store.display()))?;
    let directory = absolute_dir(&cli.dir)?;
    let observe: Observe = if cli.headless {
        headless_observe()
    } else {
        Arc::new(|_, _| {})
    };
    let model: Arc<ScriptedModel> = Arc::new(ScriptedModel);
    let headless = Arc::new(PersistentHeadless::new(PersistentConfig {
        init: cli.init.clone(),
        home: cli.home.clone(),
        store_root: cli.store.clone(),
        directory,
        model: model as Arc<dyn Model>,
        resolver: Arc::new(ScriptedResolver) as Arc<dyn ModelResolver>,
        model_alias: None,
        limits: Limits {
            window: 100_000,
            reserve: 1_000,
            framing: 100,
        },
        observe,
    }));
    // Shutdown runs on every path once the headless exists —
    // including open failures and terminal/headless errors —
    // so a failed save or a fatal terminal fault still tears
    // the session/VM down cleanly instead of abandoning it.
    // `shutdown` itself cancels any active turn and starts no
    // new one, so EOF after a prompted turn cannot block here
    // on work the user already left.
    let outcome = open_and_run(&headless, &cli).await;
    headless.shutdown().await;
    outcome
}

async fn open_and_run(headless: &Arc<PersistentHeadless>, cli: &Cli) -> Result<(), String> {
    let format = |fault: Fault| format!("{fault:?}");
    match (&cli.session, &cli.new) {
        (Some(id), _) => headless.resume(id).await.map_err(format)?,
        (None, Some(id)) => headless.create(id).await.map_err(format)?,
        (None, None) => headless
            .create(&generated_session_id())
            .await
            .map_err(format)?,
    };
    eprintln!(
        "mote: offline scripted model - replies are labeled (scripted) echoes; \
         no provider is configured"
    );
    if let Some(id) = headless.session_id() {
        eprintln!("mote: session {id} (resume with --session {id})");
    }
    for diagnostic in headless.command_diagnostics() {
        eprintln!("mote: command diagnostic: {diagnostic}");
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
