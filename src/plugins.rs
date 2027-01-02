//! Plugin repositories: where they come from, which commit is checked out
//! and which plugins they offer (decision 0098).
//!
//! `init.lua` names repositories; the extension host turns those entries into
//! [`Repo`] values and reads plugins from their checkouts. This module runs
//! `git`, and only when the user asks: loading never touches the network.
//! Everything here blocks, so async callers use `spawn_blocking`.

use anyhow::Context as _;
use std::collections::BTreeMap;
use std::fs::File;
use std::io::{ErrorKind, Write as _};
use std::path::{Component, Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::Duration;

use serde::{Deserialize, Serialize};

use crate::extensions::settings::lock_file;

/// Version of the Lua API in `types/mote.lua`. A manifest must name exactly
/// this version. It stays 1 during the beta, also when the API breaks.
pub const API_VERSION: u32 = 1;
/// Lists the plugins of a repository, at its root.
pub const MANIFEST: &str = "mote-plugins.json";
/// Records exact commits, beside `init.lua`.
pub const LOCKFILE: &str = "plugins.lock.json";

/// Refs under this name the commits that Mote checked out. They are not the
/// user's work, also after upstream drops them.
const OWN_REFS: &str = "refs/mote";

/// Repositories that git works on at the same time.
const AT_ONCE: usize = 8;

/// Locked, in the checkouts folder, by the command that changes the plugins.
const GUARD: &str = ".mote-lock";

/// How long a command waits for another one to finish.
const GUARD_WAIT: Duration = Duration::from_secs(60);

/// Starts the name of a clone that is not finished.
const CLONING: &str = ".mote-clone-";

/// Keeps `git status` listing untracked files, and with them ignored ones,
/// when the user's config has `status.showUntrackedFiles=no`.
const SHOW_UNTRACKED: &str = "--untracked-files=normal";

/// Ignored files that a report names before it only counts them.
const NAMED_IGNORED: usize = 5;

/// Where checkouts and the lockfile live.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PluginPaths {
    pub checkouts: PathBuf,
    pub lockfile: PathBuf,
}

/// Which commit of a repository the user wants.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum Pin {
    /// The newest release that fits this Mote, or the newest commit of the
    /// default branch while there is no release.
    #[default]
    Default,
    Branch(String),
    /// One tag, or with `*` in it the newest release it matches that fits
    /// this Mote.
    Tag(String),
    Commit(String),
}

impl Pin {
    /// As written in the lockfile, so a changed pin is noticed.
    fn label(&self) -> String {
        match self {
            Pin::Default => "default".into(),
            Pin::Branch(name) => format!("branch {name}"),
            Pin::Tag(name) => format!("tag {name}"),
            Pin::Commit(id) => format!("commit {id}"),
        }
    }

    /// The commit this asks for in the repository at `root`.
    fn wanted(&self, root: &Path) -> anyhow::Result<String> {
        match self {
            Pin::Tag(pattern) if pattern.contains('*') => {
                let tags = releases(root, pattern)?;
                if tags.is_empty() {
                    anyhow::bail!("the repository has no release tag like '{pattern}'");
                }
                newest_that_fits(root, &tags)
            }
            Pin::Default => {
                let mut tags = releases(root, "*")?;
                tags.retain(|tag| is_version(tag));
                if tags.is_empty() {
                    return resolve(root, &self.revision());
                }
                newest_that_fits(root, &tags)
            }
            _ => resolve(root, &self.revision()),
        }
    }

    fn revision(&self) -> String {
        match self {
            Pin::Default => "refs/remotes/origin/HEAD".into(),
            Pin::Branch(name) => format!("refs/remotes/origin/{name}"),
            Pin::Tag(name) => format!("refs/tags/{name}"),
            Pin::Commit(id) => id.clone(),
        }
    }

    /// Refuse values that git could read as an option or a range.
    fn check(&self) -> anyhow::Result<()> {
        let (Pin::Branch(value) | Pin::Tag(value) | Pin::Commit(value)) = self else {
            return Ok(());
        };
        let release = matches!(self, Pin::Tag(_));
        let bad = value.is_empty()
            || value.starts_with('-')
            || value.contains("..")
            || value
                .chars()
                .any(|c| c.is_whitespace() || c.is_control() || "~^:?[\\".contains(c))
            || (value.contains('*') && !release);
        if bad {
            anyhow::bail!("{:?} is not a valid {}", value, self.kind());
        }
        if matches!(self, Pin::Commit(id) if id.len() < 7 || !id.chars().all(|c| c.is_ascii_hexdigit()))
        {
            anyhow::bail!("{value:?} is not a commit ID");
        }
        Ok(())
    }

    fn kind(&self) -> &'static str {
        match self {
            Pin::Default => "pin",
            Pin::Branch(_) => "branch",
            Pin::Tag(_) => "tag",
            Pin::Commit(_) => "commit",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Source {
    Git {
        url: String,
        pin: Pin,
    },
    /// A folder the user manages. Mote only reads it.
    Local,
}

/// One repository named by `init.lua`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Repo {
    /// Short name for people, and the lockfile key: `github.com/owner/repo`,
    /// or the folder as written.
    pub name: String,
    pub root: PathBuf,
    pub source: Source,
}

/// `owner/repo`, which means a GitHub repository. A `.lua` ending is a file.
pub fn is_shorthand(text: &str) -> bool {
    let Some((owner, repo)) = text.split_once('/') else {
        return false;
    };
    let valid = |part: &str| {
        !part.is_empty()
            && !part.starts_with(['.', '-'])
            && part
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || "._-".contains(c))
    };
    valid(owner) && valid(repo) && !repo.ends_with(".lua")
}

impl Repo {
    /// A repository to clone. `location` is `owner/repo` or a git URL.
    pub fn git(location: &str, pin: Pin, checkouts: &Path) -> anyhow::Result<Repo> {
        pin.check()?;
        let url = if is_shorthand(location) {
            format!("https://github.com/{location}")
        } else {
            location.to_string()
        };
        let name = checkout_name(&url)?;
        Ok(Repo {
            root: checkouts.join(&name),
            name,
            source: Source::Git { url, pin },
        })
    }

    pub fn local(written: &str, root: PathBuf) -> Repo {
        Repo {
            name: written.to_string(),
            root,
            source: Source::Local,
        }
    }

    pub fn is_installed(&self) -> bool {
        self.root.is_dir()
    }

    fn state(&self) -> String {
        match (&self.source, self.is_installed()) {
            (Source::Local, true) => "local folder".to_string(),
            (Source::Local, false) => "folder not found".to_string(),
            (_, false) => "not installed".to_string(),
            (_, true) => match self.commit() {
                Some(commit) => match release_at(&self.root, &commit) {
                    Some(tag) => format!("{tag} ({})", short(&commit)),
                    None => short(&commit).to_string(),
                },
                None => "no commit".to_string(),
            },
        }
    }

    /// The commit checked out now, for display.
    pub fn commit(&self) -> Option<String> {
        git(&self.root, &["rev-parse", "HEAD"]).ok()
    }

    pub fn manifest(&self) -> anyhow::Result<Manifest> {
        let path = self.root.join(MANIFEST);
        let text = match std::fs::read_to_string(&path) {
            Ok(text) => text,
            Err(error) if error.kind() == ErrorKind::NotFound => return self.single(),
            Err(error) => anyhow::bail!("cannot read '{}': {error}", path.display()),
        };
        let manifest: Manifest = serde_json::from_str(&text)
            .with_context(|| format!("'{}' is not a valid manifest", path.display()))?;
        if manifest.api != API_VERSION {
            let advice = if manifest.api > API_VERSION {
                "update Mote"
            } else {
                "update the plugins with `mote plugins update`"
            };
            anyhow::bail!(
                "{} needs plugin API {}, and this Mote has {API_VERSION}; {advice}",
                self.name,
                manifest.api
            );
        }
        for (name, plugin) in &manifest.plugins {
            let inside = Path::new(&plugin.path)
                .components()
                .all(|part| matches!(part, Component::Normal(_) | Component::CurDir));
            if !inside {
                anyhow::bail!("{}: the path of '{name}' leaves the repository", self.name);
            }
        }
        Ok(manifest)
    }

    /// Without a manifest, the repository is one plugin named after itself.
    fn single(&self) -> anyhow::Result<Manifest> {
        if !self.root.join("init.lua").is_file() {
            anyhow::bail!(
                "{} has no {MANIFEST} and no init.lua at its root",
                self.name
            );
        }
        let name = self
            .root
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .with_context(|| format!("{} has no folder name", self.name))?;
        Ok(Manifest {
            api: API_VERSION,
            plugins: BTreeMap::from([(
                name,
                ManifestPlugin {
                    path: ".".into(),
                    description: String::new(),
                    needs: Vec::new(),
                },
            )]),
        })
    }
}

/// `https://github.com/owner/repo.git` is kept in `github.com/owner/repo`.
fn checkout_name(url: &str) -> anyhow::Result<String> {
    let bad = |why: &str| {
        Err(anyhow::anyhow!(
            "{url:?} is not a git URL Mote can use: {why}"
        ))
    };
    let rest = if let Some(rest) = url.strip_prefix("https://") {
        rest
    } else if let Some(rest) = url.strip_prefix("ssh://") {
        rest
    } else if let Some(rest) = url.strip_prefix("file://") {
        rest
    } else if let Some(rest) = url.strip_prefix("git@") {
        rest
    } else {
        return bad("use owner/repo, https://, ssh://, file:// or git@host:path");
    };
    if url.chars().any(|c| c.is_whitespace() || c.is_control()) {
        return bad("it contains spaces");
    }
    // Drop a user name, so it never becomes part of a folder name.
    let rest = match rest.split_once('/') {
        Some((host, path)) => {
            let host = host.rsplit_once('@').map_or(host, |(_, host)| host);
            format!("{host}/{path}")
        }
        None => rest.to_string(),
    };
    let rest = rest.replace(':', "/");
    let rest = rest.trim_end_matches('/');
    let rest = rest.strip_suffix(".git").unwrap_or(rest);
    let mut parts = Vec::new();
    for part in rest.split('/').filter(|part| !part.is_empty()) {
        if part.starts_with('-')
            || [".", "..", ".git"].contains(&part)
            || part.starts_with(CLONING)
            || part == GUARD
            || !part
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || "._-~".contains(c))
        {
            return bad("its path has a part Mote cannot use as a folder name");
        }
        parts.push(part);
    }
    if parts.len() < 2 {
        return bad("it names no repository");
    }
    Ok(parts.join("/"))
}

/// The contents of [`MANIFEST`].
#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Manifest {
    pub api: u32,
    pub plugins: BTreeMap<String, ManifestPlugin>,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ManifestPlugin {
    /// Folder that holds the plugin's `init.lua`, from the repository root.
    pub path: String,
    #[serde(default)]
    pub description: String,
    /// Plugins that must be enabled too, and are set up first.
    #[serde(default)]
    pub needs: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
struct Locked {
    url: String,
    pin: String,
    commit: String,
}

type Lock = BTreeMap<String, Locked>;

fn read_lock(path: &Path) -> anyhow::Result<Lock> {
    match std::fs::read_to_string(path) {
        Ok(text) => serde_json::from_str(&text)
            .with_context(|| format!("'{}' is not a valid lockfile", path.display())),
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(Lock::new()),
        Err(error) => Err(anyhow::anyhow!("cannot read '{}': {error}", path.display())),
    }
}

fn write_lock(path: &Path, lock: &Lock) -> anyhow::Result<()> {
    // Dotfiles are often symlinks. Replace the file behind one, not the link.
    let path = std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    let failed = |error: std::io::Error| {
        anyhow::Error::new(error).context(format!("cannot write '{}'", path.display()))
    };
    // The parent of a bare file name is empty, which means this folder.
    let parent = path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    std::fs::create_dir_all(parent).map_err(failed)?;
    let mut text = serde_json::to_string_pretty(lock)?;
    text.push('\n');
    let mut builder = tempfile::Builder::new();
    builder.prefix(".plugins.lock-");
    // Readable as any new file is, not only by its owner.
    #[cfg(unix)]
    builder.permissions(std::os::unix::fs::PermissionsExt::from_mode(0o666));
    // A file of this write's own, which is removed if it does not get through.
    let mut temporary = builder.tempfile_in(parent).map_err(failed)?;
    temporary.write_all(text.as_bytes()).map_err(failed)?;
    temporary
        .persist(&path)
        .map_err(|error| failed(error.error))?;
    Ok(())
}

/// The lockfile, for as long as one command changes the plugins: from reading
/// it until it is written again. Other commands, of this Mote or another, wait,
/// so none works from a checkout or a lockfile that is about to change.
struct Lockfile<'a> {
    path: &'a Path,
    /// As it was read.
    entries: Lock,
    /// Held until this is dropped.
    _guard: File,
}

impl<'a> Lockfile<'a> {
    fn open(paths: &'a PluginPaths) -> anyhow::Result<Self> {
        create_private_dir(&paths.checkouts)?;
        let guard = lock_file(&paths.checkouts.join(GUARD), GUARD_WAIT)?
            .context("another plugins command is still running; try again when it has finished")?;
        Ok(Lockfile {
            path: &paths.lockfile,
            entries: read_lock(&paths.lockfile)?,
            _guard: guard,
        })
    }

    /// Write `entries`, unless they are what was read.
    fn publish(self, entries: &Lock) -> anyhow::Result<()> {
        if *entries == self.entries {
            return Ok(());
        }
        write_lock(self.path, entries)
    }
}

/// Create `path` and the folders above it that are missing. The data folder
/// above the checkouts also holds credentials, and Mote refuses to use it
/// unless it is private.
fn create_private_dir(path: &Path) -> anyhow::Result<()> {
    let mut builder = std::fs::DirBuilder::new();
    builder.recursive(true);
    #[cfg(unix)]
    std::os::unix::fs::DirBuilderExt::mode(&mut builder, 0o700);
    builder
        .create(path)
        .with_context(|| format!("cannot create '{}'", path.display()))
}

/// Run git in `directory` and return its trimmed output.
fn git(directory: &Path, args: &[&str]) -> anyhow::Result<String> {
    let mut command = Command::new("git");
    command
        // Give up on a connection that stalls for 30 seconds.
        .args(["-c", "http.lowSpeedLimit=1", "-c", "http.lowSpeedTime=30"])
        .args(args)
        .current_dir(directory)
        .stdin(Stdio::null())
        // Never ask for a password: the terminal belongs to Mote.
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("GIT_ALLOW_PROTOCOL", "https:ssh:file")
        .env("LC_ALL", "C");
    if std::env::var_os("GIT_SSH_COMMAND").is_none() {
        command.env("GIT_SSH_COMMAND", "ssh -oBatchMode=yes -oConnectTimeout=30");
    }
    // Set when Mote runs from a git hook; they would redirect every command.
    for name in [
        "GIT_DIR",
        "GIT_WORK_TREE",
        "GIT_INDEX_FILE",
        "GIT_OBJECT_DIRECTORY",
        "GIT_COMMON_DIR",
    ] {
        command.env_remove(name);
    }
    let output = command.output().map_err(|error| match error.kind() {
        ErrorKind::NotFound => anyhow::anyhow!("git is not installed, or its folder is missing"),
        _ => anyhow::Error::new(error).context("cannot run git"),
    })?;
    if output.status.success() {
        return Ok(String::from_utf8_lossy(&output.stdout).trim().to_string());
    }
    let stderr = String::from_utf8_lossy(&output.stderr);
    let reason = stderr
        .lines()
        .rev()
        .find(|line| line.starts_with("fatal:") || line.starts_with("error:"))
        .or_else(|| stderr.lines().rev().find(|line| !line.trim().is_empty()))
        .unwrap_or("no error message");
    Err(anyhow::anyhow!(
        "git {} failed: {reason}",
        args.first().copied().unwrap_or_default()
    ))
}

fn resolve(root: &Path, revision: &str) -> anyhow::Result<String> {
    git(
        root,
        &[
            "rev-parse",
            "--verify",
            "--quiet",
            &format!("{revision}^{{commit}}"),
        ],
    )
    .map_err(|_| {
        let name = revision
            .strip_prefix("refs/remotes/origin/")
            .or_else(|| revision.strip_prefix("refs/tags/"))
            .unwrap_or(revision);
        anyhow::anyhow!("the repository has no '{name}'")
    })
}

/// The tags `pattern` matches, highest version first. Pre-releases
/// (`v2.0.0-rc1`) count only when the pattern asks for them.
fn releases(root: &Path, pattern: &str) -> anyhow::Result<Vec<String>> {
    let fixed = pattern.find('*').unwrap_or(pattern.len());
    let wants_pre = pattern[fixed..].contains('-');
    let tags = git(
        root,
        &[
            "-c",
            "versionsort.suffix=-",
            "tag",
            "--list",
            "--sort=-version:refname",
            pattern,
        ],
    )?;
    Ok(tags
        .lines()
        .filter(|tag| wants_pre || !tag.get(fixed..).is_some_and(|rest| rest.contains('-')))
        .map(str::to_string)
        .collect())
}

/// `v1.2.0` or `1.2.0`, unlike a tag such as `nightly`.
fn is_version(tag: &str) -> bool {
    tag.strip_prefix('v')
        .unwrap_or(tag)
        .starts_with(|c: char| c.is_ascii_digit())
}

/// The commit of the first of `tags` whose plugins are written for this Mote's
/// API. One without a manifest does not say, so it counts.
fn newest_that_fits(root: &Path, tags: &[String]) -> anyhow::Result<String> {
    #[derive(Deserialize)]
    struct Api {
        api: u32,
    }
    let mut newest = None;
    for tag in tags {
        let needs = match git(root, &["show", &format!("refs/tags/{tag}:{MANIFEST}")]) {
            Ok(text) => serde_json::from_str(&text).ok().map(|Api { api }| api),
            Err(_) => Some(API_VERSION),
        };
        if needs == Some(API_VERSION) {
            return resolve(root, &format!("refs/tags/{tag}"));
        }
        newest = newest.or(needs.map(|api| (tag, api)));
    }
    match newest {
        Some((tag, api)) if api > API_VERSION => anyhow::bail!(
            "{tag} needs plugin API {api}, and this Mote has {API_VERSION}; update Mote"
        ),
        Some((tag, api)) => anyhow::bail!(
            "no release fits this Mote yet: {tag} is for plugin API {api}, and this Mote has \
             {API_VERSION}; a `branch` pin takes unreleased plugins"
        ),
        None => anyhow::bail!("no release has a valid {MANIFEST}"),
    }
}

/// The highest version tag on `commit`, for display.
fn release_at(root: &Path, commit: &str) -> Option<String> {
    let tags = git(
        root,
        &[
            "-c",
            "versionsort.suffix=-",
            "tag",
            "--points-at",
            commit,
            "--sort=-version:refname",
        ],
    );
    tags.ok()?.lines().next().map(str::to_string)
}

fn checkout(root: &Path, commit: &str) -> anyhow::Result<()> {
    let record = |name: &str| {
        let name = format!("{OWN_REFS}/{name}");
        git(root, &["update-ref", &name, commit])
    };
    // Two refs, so that HEAD is at one of them if Mote is killed in between.
    record("next")?;
    git(root, &["checkout", "--quiet", "--detach", commit])?;
    record("checked-out").map(drop)
}

fn refuse_local_changes(root: &Path) -> anyhow::Result<()> {
    if git(root, &["status", "--porcelain", SHOW_UNTRACKED])?.is_empty() {
        Ok(())
    } else {
        Err(anyhow::anyhow!(
            "'{}' has local changes; it was left as it is",
            root.display()
        ))
    }
}

/// Refuse to move away from commits that only HEAD holds.
fn refuse_stranded_commits(root: &Path) -> anyhow::Result<()> {
    let own = format!("--glob={OWN_REFS}");
    let args = [
        "rev-list",
        "--max-count=1",
        "HEAD",
        "--not",
        "--branches",
        "--remotes",
        "--tags",
        &own,
    ];
    if git(root, &args)?.is_empty() {
        Ok(())
    } else {
        Err(anyhow::anyhow!(
            "'{0}' is at a commit that no branch or tag has, so it was left as it is; put it \
             on a branch with `git -C '{0}' branch NAME` and try again",
            root.display()
        ))
    }
}

/// Refuse a checkout with commits that no remote branch or tag has, which
/// deleting it would lose.
fn refuse_unpublished_commits(root: &Path) -> anyhow::Result<()> {
    // `git clone` makes a local branch that Mote never moves. Upstream can
    // drop what it points at, so while nothing else has moved it, it holds no
    // work of the user's.
    let mut cloned = Vec::new();
    for branch in git(root, &["for-each-ref", "--format=%(refname)", "refs/heads"])?.lines() {
        let history = git(
            root,
            &[
                "log",
                "--walk-reflogs",
                "--no-show-signature",
                "--format=%gs",
                branch,
                "--",
            ],
        )?;
        if history.lines().count() == 1 && history.starts_with("clone: ") {
            cloned.push(format!("--exclude={branch}"));
        }
    }
    let own = format!("--glob={OWN_REFS}");
    let mut args = vec!["rev-list", "--max-count=1", "HEAD"];
    args.extend(cloned.iter().map(String::as_str));
    // `--all` has the local branches and the stash.
    args.extend(["--all", "--not", "--remotes", "--tags", &own]);
    if git(root, &args)?.is_empty() {
        Ok(())
    } else {
        Err(anyhow::anyhow!(
            "'{}' has commits that are not published; it was left as it is",
            root.display()
        ))
    }
}

/// The files and folders git ignores in `root`.
fn ignored_files(root: &Path) -> anyhow::Result<Vec<String>> {
    let status = git(
        root,
        &["status", "--porcelain", "--ignored", SHOW_UNTRACKED],
    )?;
    Ok(status
        .lines()
        .filter_map(|line| line.strip_prefix("!! "))
        .map(str::to_string)
        .collect())
}

/// What a command did to one repository.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Change {
    Installed {
        commit: String,
    },
    /// `log` has one line per new commit, newest first.
    Moved {
        from: String,
        to: String,
        log: Vec<String>,
    },
    /// `check` found commits that `update` would move to.
    Available {
        to: String,
        log: Vec<String>,
    },
    Unchanged,
    /// `ignored` has the ignored files that were deleted with the checkout.
    Removed {
        ignored: Vec<String>,
    },
    Failed(String),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Report {
    pub name: String,
    pub change: Change,
}

/// The subcommands of `mote plugins` and `/plugins`.
pub const ACTIONS: [&str; 6] = ["list", "check", "install", "update", "restore", "clean"];

/// What `mote plugins` or `/plugins` has to say.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Outcome {
    pub text: String,
    /// Repositories that failed, or, for `list`, problems found.
    pub failed: usize,
    /// Checkouts changed, so a running Mote needs `/reload`.
    pub changed: bool,
}

/// What the words after `mote plugins` ask for, read before anything is touched.
#[derive(Debug, PartialEq, Eq)]
enum Action {
    /// Only reads.
    List,
    Run(Operation),
}

/// A command that works on the checkouts.
#[derive(Debug, PartialEq, Eq)]
enum Operation {
    Check,
    Install,
    Update { only: Option<String> },
    Restore,
    Clean,
}

impl Action {
    /// The names are those of [`ACTIONS`]; only `update` takes a repository.
    fn parse(words: &[&str]) -> anyhow::Result<Action> {
        let operation = match words {
            [] | ["list"] => return Ok(Action::List),
            ["check"] => Operation::Check,
            ["install"] => Operation::Install,
            ["update"] => Operation::Update { only: None },
            ["update", repo] => Operation::Update {
                only: Some(repo.to_string()),
            },
            ["restore"] => Operation::Restore,
            ["clean"] => Operation::Clean,
            _ => anyhow::bail!("use list, check, install, update [REPO], restore or clean"),
        };
        Ok(Action::Run(operation))
    }
}

/// Run `mote plugins ARGS` or `/plugins ARGS` for the repositories `init`
/// names. An error means nothing was done.
pub async fn command(args: &[String], init: &Path, paths: PluginPaths) -> anyhow::Result<Outcome> {
    let words: Vec<&str> = args.iter().map(String::as_str).collect();
    let action = Action::parse(&words)?;
    // An unreadable init would look like one that names nothing, and
    // `clean` would then delete every checkout.
    std::fs::read_to_string(init).with_context(|| format!("cannot read {}", init.display()))?;
    let bundled = crate::extensions::assets::BundledSources::default_mode().specs();
    let (repos, problems) = crate::extensions::host::plugin_repos(init, bundled, paths.clone())
        .await
        .map_err(|fault| {
            anyhow::anyhow!("cannot read plugins from {}: {fault:?}", init.display())
        })?;
    let operation = match action {
        Action::List => {
            let mut lines: Vec<String> = repos
                .iter()
                .map(|repo| format!("{}  {}", repo.name, repo.state()))
                .collect();
            if lines.is_empty() {
                lines.push("init.lua names no plugin repositories".to_string());
            }
            lines.extend(problems.iter().map(|p| format!("problem: {}", p.message)));
            return Ok(Outcome {
                text: lines.join("\n"),
                failed: problems.len(),
                changed: false,
            });
        }
        Action::Run(operation) => operation,
    };
    if operation == Operation::Clean && !problems.is_empty() {
        let lines: Vec<&str> = problems.iter().map(|p| p.message.as_str()).collect();
        anyhow::bail!(
            "init.lua has problems, so nothing was deleted:\n{}",
            lines.join("\n")
        );
    }
    let reports = tokio::task::spawn_blocking(move || {
        let manager = Manager {
            paths: &paths,
            repos: &repos,
        };
        match operation {
            Operation::Check => manager.check(),
            Operation::Install => manager.install(),
            Operation::Update { only } => manager.update(only.as_deref()),
            Operation::Restore => manager.restore(),
            Operation::Clean => manager.clean(),
        }
    })
    .await??;
    let failed = |report: &&Report| matches!(report.change, Change::Failed(_));
    let moved = |report: &Report| {
        matches!(
            report.change,
            Change::Installed { .. } | Change::Moved { .. }
        )
    };
    Ok(Outcome {
        text: match reports.as_slice() {
            [] => "nothing to do".to_string(),
            _ => reports
                .iter()
                .map(Report::describe)
                .collect::<Vec<_>>()
                .join("\n"),
        },
        failed: reports.iter().filter(failed).count(),
        changed: reports.iter().any(moved),
    })
}

fn short(commit: &str) -> &str {
    commit.get(..9).unwrap_or(commit)
}

fn with_log(mut text: String, log: &[String]) -> String {
    for line in log {
        text.push_str(&format!("\n    {line}"));
    }
    text
}

impl Report {
    fn describe(&self) -> String {
        let name = &self.name;
        match &self.change {
            Change::Installed { commit } => format!("{name}  installed {}", short(commit)),
            Change::Moved { from, to, log } => {
                with_log(format!("{name}  {} -> {}", short(from), short(to)), log)
            }
            Change::Available { to, log } => {
                with_log(format!("{name}  can move to {}", short(to)), log)
            }
            Change::Unchanged => format!("{name}  unchanged"),
            Change::Removed { ignored } if ignored.is_empty() => format!("{name}  removed"),
            Change::Removed { ignored } => {
                let named = &ignored[..ignored.len().min(NAMED_IGNORED)];
                let mut text = format!("{name}  removed, with ignored files: {}", named.join(", "));
                if ignored.len() > named.len() {
                    text.push_str(&format!(" and {} more", ignored.len() - named.len()));
                }
                text
            }
            Change::Failed(why) => format!("{name}  failed: {why}"),
        }
    }
}

/// Which lockfile entries a command writes for the repositories it succeeds on.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Record {
    /// Those of checkouts that moved, and missing ones.
    New,
    /// All, because the URL or pin can change while the commit stays.
    Every,
}

/// Runs the plugin commands for the repositories `init.lua` names.
pub struct Manager<'a> {
    pub paths: &'a PluginPaths,
    pub repos: &'a [Repo],
}

impl Manager<'_> {
    /// The one git repository that `name` means.
    fn named(&self, name: &str) -> anyhow::Result<&Repo> {
        let git = || {
            self.repos
                .iter()
                .filter(|repo| matches!(repo.source, Source::Git { .. }))
        };
        if let Some(repo) = git().find(|repo| repo.name == name) {
            return Ok(repo);
        }
        let end = format!("/{name}");
        let matches: Vec<&Repo> = git().filter(|repo| repo.name.ends_with(&end)).collect();
        match matches.as_slice() {
            [] => anyhow::bail!("init.lua names no git plugin repository '{name}'"),
            [repo] => Ok(repo),
            several => {
                let names: Vec<&str> = several.iter().map(|repo| repo.name.as_str()).collect();
                anyhow::bail!(
                    "'{name}' is short for several repositories, so nothing was updated; use \
                     the full name of one: {}",
                    names.join(", ")
                )
            }
        }
    }

    /// Clone what is missing, at the locked commit when there is one.
    pub fn install(&self) -> anyhow::Result<Vec<Report>> {
        self.each(self.repos, Record::New, |repo, url, pin, lock| {
            if repo.is_installed() {
                return Ok(Change::Unchanged);
            }
            let locked = locked_commit(lock, repo, url, pin);
            let commit = clone(repo, url, pin, locked)?;
            Ok(Change::Installed { commit })
        })
    }

    /// Fetch, and say what `update` would do. No plugin file changes.
    pub fn check(&self) -> anyhow::Result<Vec<Report>> {
        self.each(self.repos, Record::New, |repo, url, pin, _| {
            if !repo.is_installed() {
                anyhow::bail!("not installed");
            }
            fetch(&repo.root, url)?;
            let from = resolve(&repo.root, "HEAD")?;
            let to = pin.wanted(&repo.root)?;
            if from == to {
                return Ok(Change::Unchanged);
            }
            let log = log_between(&repo.root, &from, &to)?;
            Ok(Change::Available { to, log })
        })
    }

    /// Move to the newest version each pin allows. `only` limits it to one
    /// repository, by its name or an end of it that no other one has.
    pub fn update(&self, only: Option<&str>) -> anyhow::Result<Vec<Report>> {
        let repos = match only {
            Some(name) => std::slice::from_ref(self.named(name)?),
            None => self.repos,
        };
        self.each(repos, Record::Every, |repo, url, pin, _| {
            if !repo.is_installed() {
                let commit = clone(repo, url, pin, None)?;
                return Ok(Change::Installed { commit });
            }
            refuse_local_changes(&repo.root)?;
            fetch(&repo.root, url)?;
            move_to(&repo.root, &pin.wanted(&repo.root)?)
        })
    }

    /// Put every checkout at its locked commit.
    pub fn restore(&self) -> anyhow::Result<Vec<Report>> {
        self.each(self.repos, Record::New, |repo, url, pin, lock| {
            let locked = locked_commit(lock, repo, url, pin)
                .context("the lockfile has no commit for this repository and pin")?;
            if !repo.is_installed() {
                let commit = clone(repo, url, pin, Some(locked))?;
                return Ok(Change::Installed { commit });
            }
            refuse_local_changes(&repo.root)?;
            if resolve(&repo.root, locked).is_err() {
                fetch(&repo.root, url)?;
            }
            move_to(&repo.root, locked)
        })
    }

    /// Delete checkouts that `init.lua` no longer names. One with local
    /// changes or unpublished commits stays, with its lockfile entry.
    pub fn clean(&self) -> anyhow::Result<Vec<Report>> {
        let lockfile = Lockfile::open(self.paths)?;
        let mut lock = lockfile.entries.clone();
        let mut reports = Vec::new();
        for (name, root) in checkouts(&self.paths.checkouts) {
            if self.repos.iter().any(|repo| repo.root == root) {
                continue;
            }
            let removed = (|| {
                refuse_local_changes(&root)?;
                refuse_unpublished_commits(&root)?;
                let ignored = ignored_files(&root)?;
                std::fs::remove_dir_all(&root)
                    .with_context(|| format!("cannot delete '{}'", root.display()))?;
                anyhow::Ok(Change::Removed { ignored })
            })();
            let change = removed.unwrap_or_else(|error| Change::Failed(format!("{error:#}")));
            reports.push(Report { name, change });
        }
        // A checkout that stayed is still what its entry describes.
        lock.retain(|name, _| {
            self.repos.iter().any(|repo| &repo.name == name)
                || reports.iter().any(|report| {
                    &report.name == name && matches!(report.change, Change::Failed(_))
                })
        });
        lockfile.publish(&lock)?;
        Ok(reports)
    }

    /// Run `action` on every git repository of `repos`, a few at a time, then
    /// record where they are. One failure does not stop the others.
    fn each(
        &self,
        repos: &[Repo],
        record: Record,
        action: impl Fn(&Repo, &str, &Pin, &Lock) -> anyhow::Result<Change> + Sync,
    ) -> anyhow::Result<Vec<Report>> {
        let lockfile = Lockfile::open(self.paths)?;
        let mut lock = lockfile.entries.clone();
        let mut reports = Vec::new();
        let git: Vec<(&Repo, &str, &Pin)> = repos
            .iter()
            .filter_map(|repo| match &repo.source {
                Source::Git { url, pin } => Some((repo, url.as_str(), pin)),
                Source::Local => None,
            })
            .collect();
        let mut changes = Vec::new();
        for group in git.chunks(AT_ONCE) {
            let (action, lock) = (&action, &lock);
            std::thread::scope(|scope| {
                let running: Vec<_> = group
                    .iter()
                    .map(|(repo, url, pin)| scope.spawn(move || action(repo, url, pin, lock)))
                    .collect();
                changes.extend(running.into_iter().map(|thread| {
                    thread
                        .join()
                        .unwrap_or_else(|_| Err(anyhow::anyhow!("Mote failed while running git")))
                }));
            });
        }
        for ((repo, url, pin), change) in git.into_iter().zip(changes) {
            let change = change.unwrap_or_else(|error| Change::Failed(format!("{error:#}")));
            let moved = matches!(change, Change::Installed { .. } | Change::Moved { .. });
            if (record == Record::Every || moved || !lock.contains_key(&repo.name))
                && !matches!(change, Change::Failed(_))
                && let Some(commit) = repo.commit()
            {
                lock.insert(
                    repo.name.clone(),
                    Locked {
                        url: url.to_string(),
                        pin: pin.label(),
                        commit,
                    },
                );
            }
            reports.push(Report {
                name: repo.name.clone(),
                change,
            });
        }
        lockfile.publish(&lock)?;
        Ok(reports)
    }
}

/// The locked commit, unless the entry is for another URL or pin.
fn locked_commit<'a>(lock: &'a Lock, repo: &Repo, url: &str, pin: &Pin) -> Option<&'a str> {
    lock.get(&repo.name)
        .filter(|entry| entry.url == url && entry.pin == pin.label())
        .map(|entry| entry.commit.as_str())
}

/// Clone beside the final folder and rename, so a failure or a second Mote
/// never leaves a half-made checkout under the real name.
fn clone(repo: &Repo, url: &str, pin: &Pin, locked: Option<&str>) -> anyhow::Result<String> {
    let parent = repo.root.parent().context("the checkout has no parent")?;
    create_private_dir(parent)?;
    let folder = repo.root.file_name().unwrap_or_default().to_string_lossy();
    // A folder of this clone's own, which is removed if anything fails.
    let staging = tempfile::Builder::new()
        .prefix(&format!("{CLONING}{folder}-"))
        .tempdir_in(parent)
        .with_context(|| format!("cannot create a folder in '{}'", parent.display()))?;
    let target = staging.path().to_string_lossy();
    git(
        parent,
        &["clone", "--quiet", "--no-checkout", "--", url, &target],
    )?;
    let commit = match locked {
        Some(commit) => resolve(staging.path(), commit)?,
        None => pin.wanted(staging.path())?,
    };
    checkout(staging.path(), &commit)?;
    std::fs::rename(staging.path(), &repo.root)
        .with_context(|| format!("cannot create '{}'", repo.root.display()))?;
    // It is the checkout now, so there is nothing left to remove.
    let _ = staging.keep();
    Ok(commit)
}

fn fetch(root: &Path, url: &str) -> anyhow::Result<()> {
    git(root, &["remote", "set-url", "origin", url])?;
    git(
        root,
        &["fetch", "--quiet", "--prune", "--tags", "--force", "origin"],
    )?;
    git(root, &["remote", "set-head", "origin", "--auto"]).map(drop)
}

/// One line per commit in `to` that `from` lacks, newest first.
fn log_between(root: &Path, from: &str, to: &str) -> anyhow::Result<Vec<String>> {
    let log = git(root, &["log", "--format=%h %s", &format!("{from}..{to}")])?;
    Ok(log.lines().map(str::to_string).collect())
}

fn move_to(root: &Path, revision: &str) -> anyhow::Result<Change> {
    let from = resolve(root, "HEAD")?;
    let to = resolve(root, revision)?;
    if from == to {
        return Ok(Change::Unchanged);
    }
    refuse_stranded_commits(root)?;
    let log = log_between(root, &from, &to)?;
    checkout(root, &to)?;
    Ok(Change::Moved { from, to, log })
}

/// Every checkout under `root`, with its name. Folders without `.git` are
/// levels of the name, such as `github.com`; links are never followed.
fn checkouts(root: &Path) -> Vec<(String, PathBuf)> {
    fn walk(folder: &Path, name: &str, out: &mut Vec<(String, PathBuf)>) {
        let Ok(entries) = std::fs::read_dir(folder) else {
            return;
        };
        for entry in entries.flatten() {
            let part = entry.file_name().to_string_lossy().into_owned();
            if part.starts_with(CLONING) || !entry.file_type().is_ok_and(|kind| kind.is_dir()) {
                continue;
            }
            let name = if name.is_empty() {
                part
            } else {
                format!("{name}/{part}")
            };
            if entry.path().join(".git").exists() {
                out.push((name, entry.path()));
            } else {
                walk(&entry.path(), &name, out);
            }
        }
    }
    let mut found = Vec::new();
    walk(root, "", &mut found);
    found.sort();
    found
}

#[cfg(test)]
mod tests {
    use std::sync::{Mutex, mpsc};
    use std::time::Duration;

    use super::*;

    struct Fixture {
        dir: tempfile::TempDir,
        paths: PluginPaths,
    }

    impl Fixture {
        fn new() -> Fixture {
            let dir = tempfile::tempdir().unwrap();
            let paths = PluginPaths {
                checkouts: dir.path().join("data/plugins"),
                lockfile: dir.path().join("config").join(LOCKFILE),
            };
            let fixture = Fixture { dir, paths };
            std::fs::create_dir_all(fixture.remote()).unwrap();
            fixture.remote_git(&["init", "--quiet", "--initial-branch=main"]);
            fixture.commit("one");
            fixture
        }

        fn remote(&self) -> PathBuf {
            self.dir.path().join("remote")
        }

        fn remote_git(&self, args: &[&str]) -> String {
            own_git(&self.remote(), args)
        }

        fn commit(&self, text: &str) -> String {
            std::fs::write(self.remote().join("init.lua"), format!("-- {text}\n")).unwrap();
            self.remote_git(&["add", "."]);
            self.remote_git(&["commit", "--quiet", "-m", text]);
            self.remote_git(&["rev-parse", "HEAD"])
        }

        fn repo(&self, pin: Pin) -> Repo {
            let url = format!("file://{}", self.remote().display());
            Repo {
                name: "local/remote".into(),
                root: self.paths.checkouts.join("local/remote"),
                source: Source::Git { url, pin },
            }
        }

        fn repo_named(&self, name: &str) -> Repo {
            Repo {
                name: name.into(),
                root: self.paths.checkouts.join(name),
                ..self.repo(Pin::Default)
            }
        }

        fn source(&self) -> String {
            std::fs::read_to_string(self.repo(Pin::Default).root.join("init.lua")).unwrap()
        }
    }

    /// Git that does not ask the user's config who commits, or run its hooks.
    fn own_git(directory: &Path, args: &[&str]) -> String {
        let mut all = vec![
            "-c",
            "user.name=Test",
            "-c",
            "user.email=test@example.invalid",
            "-c",
            "commit.gpgsign=false",
            "-c",
            "tag.gpgsign=false",
            "-c",
            "core.hooksPath=/dev/null",
        ];
        all.extend(args);
        git(directory, &all).unwrap()
    }

    fn manager<'a>(fixture: &'a Fixture, repos: &'a [Repo]) -> Manager<'a> {
        Manager {
            paths: &fixture.paths,
            repos,
        }
    }

    #[test]
    fn install_uses_the_lock_and_update_moves_it() {
        let fixture = Fixture::new();
        let repos = [fixture.repo(Pin::Default)];
        let manager = manager(&fixture, &repos);
        let first = fixture.remote_git(&["rev-parse", "HEAD"]);
        assert_eq!(
            manager.install().unwrap()[0].change,
            Change::Installed {
                commit: first.clone()
            }
        );
        let data = std::fs::metadata(fixture.dir.path().join("data")).unwrap();
        let mode = std::os::unix::fs::PermissionsExt::mode(&data.permissions());
        assert_eq!(mode & 0o777, 0o700, "credentials live beside the checkouts");
        let second = fixture.commit("two");

        // A new machine gets the locked commit, not the newest one.
        std::fs::remove_dir_all(&repos[0].root).unwrap();
        manager.install().unwrap();
        assert_eq!(repos[0].commit(), Some(first.clone()));
        assert_eq!(manager.install().unwrap()[0].change, Change::Unchanged);

        let Change::Moved { from, to, log } = manager.update(None).unwrap().remove(0).change else {
            panic!("the update must move the checkout");
        };
        assert_eq!((from, to), (first.clone(), second.clone()));
        assert_eq!(log.len(), 1);
        assert!(log[0].ends_with(" two"), "{log:?}");
        assert_eq!(fixture.source(), "-- two\n");
        let lock = read_lock(&fixture.paths.lockfile).unwrap();
        assert_eq!(lock["local/remote"].commit, second);
    }

    #[test]
    fn restore_returns_to_the_lock_and_pins_are_respected() {
        let fixture = Fixture::new();
        fixture.remote_git(&["tag", "v1"]);
        let tagged = fixture.remote_git(&["rev-parse", "HEAD"]);
        let second = fixture.commit("two");
        let repos = [fixture.repo(Pin::Tag("v1".into()))];
        let pinned = manager(&fixture, &repos);
        pinned.install().unwrap();
        assert_eq!(repos[0].commit(), Some(tagged.clone()));
        assert_eq!(pinned.update(None).unwrap()[0].change, Change::Unchanged);

        checkout(&repos[0].root, &second).unwrap();
        pinned.restore().unwrap();
        assert_eq!(repos[0].commit(), Some(tagged));

        // The lock entry was made for the tag, so another pin ignores it.
        let repos = [fixture.repo(Pin::Commit(second.clone()))];
        let changed = manager(&fixture, &repos);
        assert!(matches!(
            changed.restore().unwrap()[0].change,
            Change::Failed(_)
        ));
        changed.update(None).unwrap();
        assert_eq!(repos[0].commit(), Some(second));
    }

    #[test]
    fn a_tag_pattern_follows_releases() {
        let fixture = Fixture::new();
        let mut commits = Vec::new();
        for tag in ["v1.9.0", "v1.10.0", "v1.11.0-rc1", "v2.0.0"] {
            commits.push(fixture.commit(tag));
            fixture.remote_git(&["tag", tag]);
        }
        fixture.commit("unreleased");
        let repos = [fixture.repo(Pin::Tag("v1.*".into()))];
        let manager = manager(&fixture, &repos);
        manager.install().unwrap();
        assert_eq!(repos[0].commit(), Some(commits[1].clone()));
        assert!(repos[0].state().starts_with("v1.10.0 ("));

        let fixed = fixture.commit("fix");
        fixture.remote_git(&["tag", "v1.10.1"]);
        let found = manager.check().unwrap().remove(0).change;
        assert!(matches!(found, Change::Available { to, log } if to == fixed && !log.is_empty()));
        assert_eq!(
            repos[0].commit(),
            Some(commits[1].clone()),
            "check moves nothing"
        );
        assert_eq!(manager.install().unwrap()[0].change, Change::Unchanged);
        manager.update(None).unwrap();
        assert_eq!(repos[0].commit(), Some(fixed));

        let newest = |pattern: &str| Pin::Tag(pattern.into()).wanted(&repos[0].root);
        assert_eq!(newest("*").unwrap(), commits[3].clone());
        assert_eq!(newest("v1.11.*-*").unwrap(), commits[2].clone());
        assert!(newest("v3.*").unwrap_err().to_string().contains("'v3.*'"));
    }

    #[test]
    fn releases_for_another_api_are_passed_over() {
        let fixture = Fixture::new();
        let release = |tag: &str, manifest: &str| {
            std::fs::write(fixture.remote().join(MANIFEST), manifest).unwrap();
            let commit = fixture.commit(tag);
            fixture.remote_git(&["tag", tag]);
            commit
        };
        let needs = |api: u32| format!(r#"{{ "api": {api}, "plugins": {{}} }}"#);
        let repos = [fixture.repo(Pin::Default)];
        let manager = manager(&fixture, &repos);
        let update = || manager.update(None).unwrap().remove(0).change;

        // Without a release, the default branch counts. `nightly` is none.
        fixture.remote_git(&["tag", "nightly"]);
        let unreleased = fixture.commit("two");
        manager.install().unwrap();
        assert_eq!(repos[0].commit(), Some(unreleased));

        release("v0.1.0", &needs(API_VERSION - 1));
        let Change::Failed(why) = update() else {
            panic!("only a release for an older API");
        };
        assert!(why.contains("no release fits this Mote yet"), "{why}");

        let fits = release("v0.2.0", &needs(API_VERSION));
        release("v0.3.0", &needs(API_VERSION + 1));
        release("v0.4.0", "not JSON");
        release("v0.5.0-rc1", &needs(API_VERSION));
        fixture.commit("unreleased");
        assert!(matches!(update(), Change::Moved { to, .. } if to == fits));
        assert_eq!(update(), Change::Unchanged);
        let wanted = |pin: Pin| pin.wanted(&repos[0].root);
        assert_eq!(wanted(Pin::Tag("v0.*".into())).unwrap(), fits);
        let newer = wanted(Pin::Tag("v0.3.*".into())).unwrap_err().to_string();
        assert!(newer.contains("update Mote"), "{newer}");
        // One tag or a branch is what the user asked for, whether it fits or not.
        assert!(wanted(Pin::Tag("v0.3.0".into())).is_ok());
        assert!(wanted(Pin::Branch("main".into())).is_ok());

        // The full version counts before its release candidate.
        fixture.remote_git(&["tag", "v0.2.0-rc1", &fits]);
        update();
        assert!(repos[0].state().starts_with("v0.2.0 ("));
    }

    #[test]
    fn local_changes_and_failures_leave_everything_in_place() {
        let fixture = Fixture::new();
        let repos = [fixture.repo(Pin::Default)];
        manager(&fixture, &repos).install().unwrap();
        fixture.commit("two");
        std::fs::write(repos[0].root.join("init.lua"), "-- mine\n").unwrap();
        let blocked = manager(&fixture, &repos).update(None).unwrap();
        assert!(matches!(&blocked[0].change, Change::Failed(why) if why.contains("local changes")));
        let kept = manager(&fixture, &[]).clean().unwrap();
        assert!(matches!(&kept[0].change, Change::Failed(_)));
        assert_eq!(fixture.source(), "-- mine\n");

        let mut missing = fixture.repo(Pin::Branch("nope".into()));
        missing.name = "local/other".into();
        missing.root = fixture.paths.checkouts.join("local/other");
        let repos = [missing];
        let failed = manager(&fixture, &repos).install().unwrap();
        assert!(matches!(&failed[0].change, Change::Failed(why) if why.contains("'nope'")));
        let left: Vec<_> = std::fs::read_dir(fixture.paths.checkouts.join("local"))
            .unwrap()
            .map(|entry| entry.unwrap().file_name())
            .collect();
        assert_eq!(left, ["remote"], "a failed clone leaves nothing behind");
    }

    #[test]
    fn clean_removes_only_unused_checkouts() {
        let fixture = Fixture::new();
        let repos = [fixture.repo(Pin::Default)];
        manager(&fixture, &repos).install().unwrap();
        assert!(
            manager(&fixture, &repos).clean().unwrap().is_empty(),
            "a used checkout stays"
        );
        let removed = manager(&fixture, &[]).clean().unwrap();
        assert_eq!(
            removed[0].change,
            Change::Removed {
                ignored: Vec::new()
            }
        );
        assert!(!repos[0].root.exists());
        assert!(read_lock(&fixture.paths.lockfile).unwrap().is_empty());
    }

    /// `clean`, with a repository that is no longer named, must leave it.
    fn assert_kept_for_its_commits(fixture: &Fixture) {
        let repo = fixture.repo(Pin::Default);
        let kept = manager(fixture, &[]).clean().unwrap().remove(0).change;
        assert!(
            matches!(&kept, Change::Failed(why) if why.contains("not published")),
            "{kept:?}"
        );
        assert!(repo.root.exists());
        let lock = read_lock(&fixture.paths.lockfile).unwrap();
        assert!(
            lock.contains_key(&repo.name),
            "a kept checkout stays locked"
        );
    }

    fn installed() -> (Fixture, PathBuf) {
        let fixture = Fixture::new();
        let repo = fixture.repo(Pin::Default);
        manager(&fixture, std::slice::from_ref(&repo))
            .install()
            .unwrap();
        (fixture, repo.root)
    }

    fn commit_in(root: &Path, text: &str) {
        std::fs::write(root.join("init.lua"), format!("-- {text}\n")).unwrap();
        own_git(root, &["commit", "--quiet", "--all", "-m", text]);
    }

    /// Replace the newest commit of the remote, and let the checkout see it.
    fn rewrite_upstream(fixture: &Fixture) {
        fixture.remote_git(&["commit", "--quiet", "--amend", "-m", "rewritten"]);
        let repos = [fixture.repo(Pin::Default)];
        let checked = manager(fixture, &repos).check().unwrap().remove(0).change;
        assert!(matches!(checked, Change::Available { .. }), "{checked:?}");
    }

    #[test]
    fn clean_keeps_a_detached_commit() {
        let (fixture, root) = installed();
        commit_in(&root, "mine");
        assert_kept_for_its_commits(&fixture);
        // Asking again changes nothing.
        assert_kept_for_its_commits(&fixture);
    }

    #[test]
    fn clean_keeps_an_unpublished_branch() {
        let (fixture, root) = installed();
        let published = resolve(&root, "HEAD").unwrap();
        own_git(&root, &["checkout", "--quiet", "-b", "mine"]);
        commit_in(&root, "mine");
        checkout(&root, &published).unwrap();
        assert_kept_for_its_commits(&fixture);
    }

    #[test]
    fn clean_keeps_commits_on_the_cloned_branch() {
        let (fixture, root) = installed();
        let published = resolve(&root, "HEAD").unwrap();
        own_git(&root, &["checkout", "--quiet", "main"]);
        commit_in(&root, "mine");
        checkout(&root, &published).unwrap();
        assert_kept_for_its_commits(&fixture);
    }

    #[test]
    fn clean_keeps_untracked_files_that_git_is_set_to_hide() {
        let (fixture, root) = installed();
        own_git(&root, &["config", "status.showUntrackedFiles", "no"]);
        std::fs::write(root.join("mine.lua"), "-- mine\n").unwrap();
        let kept = manager(&fixture, &[]).clean().unwrap().remove(0).change;
        assert!(
            matches!(&kept, Change::Failed(why) if why.contains("local changes")),
            "{kept:?}"
        );
        assert!(root.join("mine.lua").exists());
    }

    #[test]
    fn clean_keeps_a_stash() {
        let (fixture, root) = installed();
        std::fs::write(root.join("init.lua"), "-- mine\n").unwrap();
        own_git(&root, &["stash", "push", "--quiet"]);
        assert_kept_for_its_commits(&fixture);
    }

    #[test]
    fn clean_keeps_a_commit_made_on_a_rewritten_one() {
        let (fixture, root) = installed();
        rewrite_upstream(&fixture);
        commit_in(&root, "mine");
        assert_kept_for_its_commits(&fixture);
    }

    #[test]
    fn clean_removes_a_checkout_that_upstream_rewrote() {
        let (fixture, root) = installed();
        rewrite_upstream(&fixture);
        let removed = manager(&fixture, &[]).clean().unwrap().remove(0).change;
        assert!(!root.exists(), "{removed:?}");

        // Installed at an older locked commit, so the branch that the clone
        // made is ahead of it, at a commit that upstream then drops.
        let (fixture, root) = installed();
        fixture.commit("two");
        std::fs::remove_dir_all(&root).unwrap();
        let repos = [fixture.repo(Pin::Default)];
        manager(&fixture, &repos).install().unwrap();
        rewrite_upstream(&fixture);
        let removed = manager(&fixture, &[]).clean().unwrap().remove(0).change;
        assert!(!root.exists(), "{removed:?}");
    }

    #[test]
    fn a_kept_checkout_can_be_cleaned_once_its_work_is_gone() {
        let (fixture, root) = installed();
        rewrite_upstream(&fixture);
        std::fs::write(root.join("init.lua"), "-- mine\n").unwrap();
        own_git(&root, &["stash", "push", "--quiet"]);
        assert_kept_for_its_commits(&fixture);
        own_git(&root, &["stash", "drop", "--quiet"]);
        let removed = manager(&fixture, &[]).clean().unwrap().remove(0).change;
        assert!(!root.exists(), "{removed:?}");
    }

    #[test]
    fn clean_names_the_ignored_files_it_deletes() {
        let fixture = Fixture::new();
        std::fs::write(fixture.remote().join(".gitignore"), "out/\n*.tmp\n").unwrap();
        fixture.commit("two");
        let repos = [fixture.repo(Pin::Default)];
        manager(&fixture, &repos).install().unwrap();
        std::fs::create_dir(repos[0].root.join("out")).unwrap();
        for name in [
            "out/a", "out/b", "1.tmp", "2.tmp", "3.tmp", "4.tmp", "5.tmp",
        ] {
            std::fs::write(repos[0].root.join(name), "").unwrap();
        }
        let removed = manager(&fixture, &[]).clean().unwrap();
        assert_eq!(
            removed[0].describe(),
            "local/remote  removed, with ignored files: 1.tmp, 2.tmp, 3.tmp, 4.tmp, 5.tmp and 1 more"
        );
        assert!(!repos[0].root.exists());
    }

    /// What `update` or `restore` did to the only repository.
    fn only_change(reports: anyhow::Result<Vec<Report>>) -> Change {
        let mut reports = reports.unwrap();
        assert_eq!(reports.len(), 1, "{reports:?}");
        reports.remove(0).change
    }

    #[test]
    fn a_move_keeps_a_detached_commit() {
        let (fixture, root) = installed();
        let published = resolve(&root, "HEAD").unwrap();
        commit_in(&root, "mine");
        let mine = resolve(&root, "HEAD").unwrap();
        let newest = fixture.commit("two");
        let repos = [fixture.repo(Pin::Default)];
        let manager = manager(&fixture, &repos);

        for change in [
            only_change(manager.update(None)),
            only_change(manager.restore()),
        ] {
            assert!(
                matches!(&change, Change::Failed(why) if why.contains("put it on a branch")),
                "{change:?}"
            );
            assert_eq!(resolve(&root, "HEAD").unwrap(), mine);
        }

        own_git(&root, &["branch", "mine"]);
        let restored = only_change(manager.restore());
        assert!(
            matches!(&restored, Change::Moved { to, .. } if *to == published),
            "{restored:?}"
        );
        own_git(&root, &["checkout", "--quiet", "--detach", "mine"]);
        let updated = only_change(manager.update(None));
        assert!(
            matches!(&updated, Change::Moved { to, .. } if *to == newest),
            "{updated:?}"
        );
        assert_eq!(resolve(&root, "refs/heads/mine").unwrap(), mine);
    }

    #[test]
    fn a_move_leaves_a_commit_that_upstream_dropped() {
        let (fixture, root) = installed();
        let repos = [fixture.repo(Pin::Default)];
        let manager = manager(&fixture, &repos);
        // Past the commit that the clone's branch keeps.
        fixture.commit("two");
        manager.update(None).unwrap();

        rewrite_upstream(&fixture);
        let change = only_change(manager.update(None));
        assert!(matches!(change, Change::Moved { .. }), "{change:?}");

        // Another machine wrote the lockfile, so it does not name HEAD.
        fixture.remote_git(&["commit", "--quiet", "--amend", "-m", "rewritten again"]);
        let newest = fixture.commit("three");
        let mut lock = read_lock(&fixture.paths.lockfile).unwrap();
        lock.get_mut("local/remote").unwrap().commit = newest.clone();
        write_lock(&fixture.paths.lockfile, &lock).unwrap();
        let change = only_change(manager.restore());
        assert!(matches!(change, Change::Moved { .. }), "{change:?}");
        assert_eq!(resolve(&root, "HEAD").unwrap(), newest);
    }

    #[test]
    fn a_checkout_without_the_refs_of_mote_still_moves() {
        let (fixture, root) = installed();
        for name in ["refs/mote/next", "refs/mote/checked-out"] {
            own_git(&root, &["update-ref", "-d", name]);
        }
        fixture.commit("two");
        let repos = [fixture.repo(Pin::Default)];
        let change = only_change(manager(&fixture, &repos).update(None));
        assert!(matches!(change, Change::Moved { .. }), "{change:?}");
    }

    #[test]
    fn a_stash_does_not_stop_a_move() {
        let (fixture, root) = installed();
        std::fs::write(root.join("init.lua"), "-- mine\n").unwrap();
        own_git(&root, &["stash", "push", "--quiet"]);
        fixture.commit("two");
        let repos = [fixture.repo(Pin::Default)];
        let change = only_change(manager(&fixture, &repos).update(None));
        assert!(matches!(change, Change::Moved { .. }), "{change:?}");
        assert!(!own_git(&root, &["stash", "list"]).is_empty());
    }

    #[test]
    fn a_short_name_updates_one_repository() {
        let fixture = Fixture::new();
        let repos = [
            fixture.repo_named("host/a/tools"),
            fixture.repo_named("host/b/tools"),
        ];
        let manager = manager(&fixture, &repos);
        manager.install().unwrap();
        let first = fixture.remote_git(&["rev-parse", "HEAD"]);
        let second = fixture.commit("two");
        let at = || [repos[0].commit().unwrap(), repos[1].commit().unwrap()];

        let error = manager.update(Some("tools")).unwrap_err().to_string();
        assert!(
            error.contains("host/a/tools") && error.contains("host/b/tools"),
            "{error}"
        );
        assert_eq!(at(), [first.clone(), first.clone()]);
        let root = &repos[0].root;
        assert_eq!(
            resolve(root, "refs/remotes/origin/HEAD").unwrap(),
            first,
            "nothing was fetched"
        );

        let reports = manager.update(Some("host/b/tools")).unwrap();
        assert_eq!(reports.len(), 1, "{reports:?}");
        assert_eq!(at(), [first, second.clone()]);
        manager.update(Some("a/tools")).unwrap();
        assert_eq!(at(), [second.clone(), second]);
    }

    #[test]
    fn a_full_name_wins_over_a_longer_one() {
        let fixture = Fixture::new();
        let repos = [
            fixture.repo_named("a/tools"),
            fixture.repo_named("host/a/tools"),
        ];
        let reports = manager(&fixture, &repos).update(Some("a/tools")).unwrap();
        assert_eq!(reports.len(), 1, "{reports:?}");
        assert_eq!(reports[0].name, "a/tools");
    }

    #[test]
    fn update_records_a_pin_that_moves_nothing() {
        let fixture = Fixture::new();
        fixture.remote_git(&["tag", "v1"]);
        let tagged = fixture.remote_git(&["rev-parse", "HEAD"]);
        let repos = [fixture.repo(Pin::Tag("v1".into()))];
        manager(&fixture, &repos).install().unwrap();
        let entry = || read_lock(&fixture.paths.lockfile).unwrap()["local/remote"].clone();
        let installed = entry();

        let pin = Pin::Commit(tagged.clone());
        let repos = [fixture.repo(pin.clone())];
        let manager = manager(&fixture, &repos);
        manager.check().unwrap();
        manager.install().unwrap();
        assert_eq!(entry(), installed, "only update takes a new pin");

        assert_eq!(only_change(manager.update(None)), Change::Unchanged);
        assert_eq!(entry().pin, pin.label());
        assert_eq!(entry().commit, tagged);
        assert_eq!(only_change(manager.restore()), Change::Unchanged);
    }

    #[test]
    fn updating_one_repository_leaves_the_other_entries() {
        let fixture = Fixture::new();
        let mut repos = [
            fixture.repo_named("host/a/one"),
            fixture.repo_named("host/a/two"),
        ];
        manager(&fixture, &repos).install().unwrap();
        let before = read_lock(&fixture.paths.lockfile).unwrap();
        repos[1] = Repo {
            source: fixture.repo(Pin::Branch("main".into())).source,
            ..repos[1].clone()
        };
        manager(&fixture, &repos).update(Some("one")).unwrap();
        assert_eq!(read_lock(&fixture.paths.lockfile).unwrap(), before);
    }

    /// Runs `other` while a command on `busy` is in the middle of its work, lets
    /// that command finish, and says whether `other` had to wait for it.
    fn waits_for(fixture: &Fixture, busy: &[Repo], other: impl FnOnce() + Send) -> bool {
        let (entered, inside) = mpsc::channel();
        let (release, released) = mpsc::channel::<()>();
        let released = Mutex::new(released);
        let (done, finished) = mpsc::channel();
        std::thread::scope(|scope| {
            scope.spawn(move || {
                let work = |_: &Repo, _: &str, _: &Pin, _: &Lock| {
                    entered.send(()).unwrap();
                    released.lock().unwrap().recv().unwrap();
                    Ok(Change::Unchanged)
                };
                manager(fixture, busy)
                    .each(busy, Record::Every, work)
                    .unwrap();
            });
            inside.recv().unwrap();
            scope.spawn(move || {
                other();
                done.send(()).unwrap();
            });
            // Long enough for `other` to finish if nothing holds it back.
            let waited = finished.recv_timeout(Duration::from_millis(500)).is_err();
            release.send(()).unwrap();
            waited
        })
    }

    #[test]
    fn a_command_waits_for_the_one_that_is_changing_the_plugins() {
        let fixture = Fixture::new();
        let first = [fixture.repo_named("local/first")];
        let second = [fixture.repo_named("local/second")];
        manager(&fixture, &first).install().unwrap();
        manager(&fixture, &second).install().unwrap();
        std::fs::remove_file(&fixture.paths.lockfile).unwrap();

        let waited = waits_for(&fixture, &first, || {
            manager(&fixture, &second).update(None).unwrap();
        });
        let lock = read_lock(&fixture.paths.lockfile).unwrap();
        let names: Vec<&str> = lock.keys().map(String::as_str).collect();
        assert_eq!(names, ["local/first", "local/second"], "both are recorded");
        assert!(waited);

        // `clean` deletes what its own `init.lua` does not name.
        let waited = waits_for(&fixture, &first, || {
            manager(&fixture, &second).clean().unwrap();
        });
        assert!(waited);
    }

    #[test]
    fn a_symlinked_lockfile_stays_a_link() {
        let fixture = Fixture::new();
        let dotfiles = fixture.dir.path().join("dotfiles.json");
        std::fs::write(&dotfiles, "{}").unwrap();
        std::fs::create_dir_all(fixture.paths.lockfile.parent().unwrap()).unwrap();
        std::os::unix::fs::symlink(&dotfiles, &fixture.paths.lockfile).unwrap();
        let repos = [fixture.repo(Pin::Default)];
        manager(&fixture, &repos).install().unwrap();
        assert!(fixture.paths.lockfile.is_symlink());
        assert_eq!(read_lock(&dotfiles).unwrap().len(), 1);
    }

    #[test]
    fn manifests_check_the_api_and_paths() {
        let dir = tempfile::tempdir().unwrap();
        let repo = Repo::local("~/demo", dir.path().join("demo"));
        std::fs::create_dir_all(&repo.root).unwrap();
        assert!(
            repo.manifest()
                .unwrap_err()
                .to_string()
                .contains("no init.lua")
        );
        std::fs::write(repo.root.join("init.lua"), "").unwrap();
        assert!(repo.manifest().unwrap().plugins.contains_key("demo"));

        let write = |api: u32, path: &str| {
            let text =
                format!(r#"{{ "api": {api}, "plugins": {{ "a": {{ "path": "{path}" }} }} }}"#);
            std::fs::write(repo.root.join(MANIFEST), text).unwrap();
            repo.manifest()
        };
        assert!(write(API_VERSION, "plugins/a").is_ok());
        assert!(
            write(API_VERSION + 1, "a")
                .unwrap_err()
                .to_string()
                .contains("update Mote")
        );
        assert!(
            write(0, "a")
                .unwrap_err()
                .to_string()
                .contains("mote plugins update")
        );
        for outside in ["../a", "/a", "a/../../b"] {
            assert!(
                write(API_VERSION, outside)
                    .unwrap_err()
                    .to_string()
                    .contains("leaves the repository")
            );
        }
    }

    #[test]
    fn locations_become_safe_names() {
        let name = |location: &str| {
            Repo::git(location, Pin::Default, Path::new("/data")).map(|repo| repo.name)
        };
        for location in [
            "owner/repo",
            "https://github.com/owner/repo.git",
            "https://user@github.com/owner/repo/",
            "git@github.com:owner/repo.git",
            "ssh://git@github.com/owner/repo",
        ] {
            assert_eq!(name(location).unwrap(), "github.com/owner/repo");
        }
        for bad in [
            "ext::sh -c id",
            "--upload-pack=id",
            "http://github.com/owner/repo",
            "https://github.com/../../etc",
            "https://github.com",
            "https://.mote-lock/owner/repo",
        ] {
            assert!(name(bad).is_err(), "{bad}");
        }
        assert!(!is_shorthand("./plugin.lua") && !is_shorthand("looks/calm.lua"));
        assert_eq!(
            name("file:///home/me/.dotfiles/plugin").unwrap(),
            "home/me/.dotfiles/plugin"
        );
        assert!(name("file:///a/.git").is_err());
        for pin in ["--force", "a..b", "a b", "a*", ""] {
            assert!(Repo::git("a/b", Pin::Branch(pin.into()), Path::new("/data")).is_err());
        }
        assert!(Repo::git("a/b", Pin::Commit("main".into()), Path::new("/data")).is_err());
    }

    #[test]
    fn every_listed_action_parses_and_the_usage_names_them() {
        for name in ACTIONS {
            assert!(Action::parse(&[name]).is_ok(), "{name}");
        }
        let usage = Action::parse(&["bogus"]).unwrap_err().to_string();
        for name in ACTIONS {
            assert!(usage.contains(name), "{name} is missing from {usage}");
        }
        assert_eq!(
            Action::parse(&["update", "owner/repo"]).unwrap(),
            Action::Run(Operation::Update {
                only: Some("owner/repo".into())
            })
        );
        assert_eq!(Action::parse(&[]).unwrap(), Action::List);
        for words in [
            &["bogus"][..],
            &["update", "a", "b"],
            &["clean", "extra-word"],
            &["install", "extra-word"],
            &["list", "extra-word"],
        ] {
            assert!(Action::parse(words).is_err(), "{words:?}");
        }
    }

    #[tokio::test]
    async fn refused_words_leave_an_unused_checkout_in_place() {
        let fixture = Fixture::new();
        let repos = [fixture.repo(Pin::Default)];
        manager(&fixture, &repos).install().unwrap();
        let root = repos[0].root.clone();
        // The init names no repository, so the installed checkout is unused.
        let init = fixture.dir.path().join("init.lua");
        std::fs::write(&init, "return {}").unwrap();
        for words in [
            &["bogus"][..],
            &["clean", "extra-word"],
            &["install", "extra-word"],
        ] {
            let args: Vec<String> = words.iter().map(ToString::to_string).collect();
            assert!(
                command(&args, &init, fixture.paths.clone()).await.is_err(),
                "{words:?}"
            );
            assert!(root.exists(), "{words:?} deleted the checkout");
        }
        // The same checkout is deleted by the plain word, so the refusals
        // above are what kept it.
        let clean = ["clean".to_string()];
        command(&clean, &init, fixture.paths.clone()).await.unwrap();
        assert!(!root.exists());
    }
}
