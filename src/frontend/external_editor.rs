//! Edit the draft in the user's own editor.
//!
//! The draft goes through a private temporary Markdown file. The caller
//! gives up the terminal first (see `OutputSink::suspend`) and takes it back
//! when the returned future resolves.

use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::process::ExitStatus;
use std::sync::atomic::{AtomicU64, Ordering};

use crate::contracts::Pending;

const DEFAULT_EDITOR: &str = if cfg!(windows) { "notepad" } else { "vi" };

/// Which editor to run. The environment is read on each use.
#[derive(Clone, Debug, Default)]
pub struct ExternalEditor {
    command: Option<String>,
}

impl ExternalEditor {
    /// `$VISUAL`, then `$EDITOR`, then the platform default.
    pub fn from_env() -> ExternalEditor {
        ExternalEditor::default()
    }

    /// A fixed command line, quoted like a shell word list.
    pub fn command(command: impl Into<String>) -> ExternalEditor {
        ExternalEditor {
            command: Some(command.into()),
        }
    }

    fn argv(&self) -> Result<Vec<String>, String> {
        let command = match &self.command {
            Some(command) => command.clone(),
            None => resolve_command(|name| std::env::var(name).ok()),
        };
        split_command(&command).ok_or_else(|| format!("unbalanced quotes in `{command}`"))
    }

    /// Run the editor on `draft` and resolve to the edited text, or to why
    /// the draft must stay as it is. The temporary file is always removed.
    pub fn edit(&self, draft: &str) -> Pending<'static, Result<String, String>> {
        let argv = self.argv();
        let draft = draft.to_string();
        Box::pin(async move {
            let argv = argv?;
            let (program, arguments) = argv.split_first().ok_or("no editor command")?;
            let file = DraftFile::create(&draft)
                .map_err(|error| format!("cannot write the draft file: {error}"))?;
            let status = {
                let _signals = IgnoredSignals::install();
                tokio::process::Command::new(program)
                    .args(arguments)
                    .arg(file.path())
                    .status()
                    .await
                    .map_err(|error| format!("cannot run {program}: {error}"))?
            };
            if !status.success() {
                let name = Path::new(program).file_name().unwrap_or_default();
                return Err(format!("{} {}", name.display(), describe(status)));
            }
            file.read()
                .map_err(|error| format!("cannot read the edited draft: {error}"))
        })
    }
}

/// An unset or blank variable falls through to the next choice.
fn resolve_command(variable: impl Fn(&str) -> Option<String>) -> String {
    ["VISUAL", "EDITOR"]
        .into_iter()
        .filter_map(variable)
        .find(|value| !value.trim().is_empty())
        .unwrap_or_else(|| DEFAULT_EDITOR.to_string())
}

fn describe(status: ExitStatus) -> String {
    match status.code() {
        Some(code) => format!("exited with status {code}"),
        None => "was stopped by a signal".to_string(),
    }
}

/// Split a command line into words with POSIX shell quoting: single quotes,
/// double quotes and backslashes. Nothing is expanded. `None` means a quote
/// or escape is left open.
pub(crate) fn split_command(command: &str) -> Option<Vec<String>> {
    let mut words = Vec::new();
    let mut word: Option<String> = None;
    let mut chars = command.chars();
    while let Some(c) = chars.next() {
        match c {
            '\'' => {
                let word = word.get_or_insert_default();
                loop {
                    match chars.next()? {
                        '\'' => break,
                        c => word.push(c),
                    }
                }
            }
            '"' => {
                let word = word.get_or_insert_default();
                loop {
                    match chars.next()? {
                        '"' => break,
                        '\\' => match chars.next()? {
                            c @ ('"' | '\\' | '$' | '`') => word.push(c),
                            c => word.extend(['\\', c]),
                        },
                        c => word.push(c),
                    }
                }
            }
            // A Windows path keeps its separators.
            '\\' if !cfg!(windows) => word.get_or_insert_default().push(chars.next()?),
            c if c.is_whitespace() => words.extend(word.take()),
            c => word.get_or_insert_default().push(c),
        }
    }
    words.extend(word);
    Some(words)
}

/// `draft.md` alone in a new directory only this user can enter, so editor
/// swap and backup files are private and removed with it.
struct DraftFile {
    directory: PathBuf,
}

impl DraftFile {
    fn create(draft: &str) -> io::Result<DraftFile> {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let mut builder = fs::DirBuilder::new();
        #[cfg(unix)]
        std::os::unix::fs::DirBuilderExt::mode(&mut builder, 0o700);
        let file = loop {
            let nanos = std::time::UNIX_EPOCH
                .elapsed()
                .map_or(0, |elapsed| elapsed.as_nanos());
            let serial = NEXT.fetch_add(1, Ordering::Relaxed);
            let name = format!("mote-draft-{}-{nanos:x}-{serial}", std::process::id());
            let directory = std::env::temp_dir().join(name);
            // Fails, rather than reusing it, when the path already exists.
            match builder.create(&directory) {
                Ok(()) => break DraftFile { directory },
                Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
                Err(error) => return Err(error),
            }
        };
        let mut options = fs::OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
        let mut output = options.open(file.path())?;
        output.write_all(draft.as_bytes())?;
        // Text files end in a newline. `read` removes exactly one, so an
        // unchanged file gives back the same draft.
        if !draft.is_empty() {
            output.write_all(b"\n")?;
        }
        Ok(file)
    }

    fn path(&self) -> PathBuf {
        Path::join(&self.directory, "draft.md")
    }

    fn read(&self) -> io::Result<String> {
        // Reports invalid UTF-8 as an error instead of replacing it.
        let mut text = fs::read_to_string(self.path())?;
        if text.ends_with('\n') {
            text.pop();
            if text.ends_with('\r') {
                text.pop();
            }
        }
        Ok(text)
    }
}

impl Drop for DraftFile {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.directory);
    }
}

/// The editor shares Mote's process group, so its Ctrl-C and Ctrl-\ reach
/// Mote too. A handler that does nothing survives them here and, unlike
/// `SIG_IGN`, goes back to the default in the editor.
struct IgnoredSignals {
    #[cfg(unix)]
    previous: [(libc::c_int, libc::sighandler_t); 2],
}

impl IgnoredSignals {
    #[cfg(unix)]
    fn install() -> IgnoredSignals {
        extern "C" fn ignore(_signal: libc::c_int) {}
        let handler = ignore as extern "C" fn(libc::c_int) as libc::sighandler_t;
        // SAFETY: the handler touches nothing, so it is async-signal-safe.
        let previous = [libc::SIGINT, libc::SIGQUIT]
            .map(|signal| (signal, unsafe { libc::signal(signal, handler) }));
        IgnoredSignals { previous }
    }

    #[cfg(not(unix))]
    fn install() -> IgnoredSignals {
        IgnoredSignals {}
    }
}

#[cfg(unix)]
impl Drop for IgnoredSignals {
    fn drop(&mut self) {
        for (signal, previous) in self.previous {
            // SAFETY: restores the disposition `install` replaced.
            unsafe { libc::signal(signal, previous) };
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn command_prefers_visual_then_editor_then_default() {
        let resolve = |visual: Option<&str>, editor: Option<&str>| {
            resolve_command(|name| match name {
                "VISUAL" => visual.map(str::to_string),
                _ => editor.map(str::to_string),
            })
        };
        assert_eq!(resolve(Some("code --wait"), Some("ed")), "code --wait");
        assert_eq!(resolve(None, Some("ed")), "ed");
        assert_eq!(resolve(Some(" "), Some("ed")), "ed");
        assert_eq!(resolve(None, Some("")), DEFAULT_EDITOR);
    }

    #[cfg(unix)]
    #[test]
    fn split_command_follows_shell_quoting() {
        let split = |command| split_command(command).map(|words| words.join("|"));
        assert_eq!(split("code --wait").as_deref(), Some("code|--wait"));
        assert_eq!(
            split(r#"  '/My Apps/ed' -c "set \"x\" \n"  a\ b "#).as_deref(),
            Some(r#"/My Apps/ed|-c|set "x" \n|a b"#)
        );
        assert_eq!(split(r#"ed '' """#).as_deref(), Some("ed||"));
        assert_eq!(split("a'b'\"c\"d").as_deref(), Some("abcd"));
        assert_eq!(split("").as_deref(), Some(""));
        for open in ["ed 'x", "ed \"x", "ed x\\"] {
            assert_eq!(split(open), None, "{open}");
        }
    }

    #[test]
    fn draft_file_round_trips_and_is_removed() {
        for draft in ["", "one", "one\n", "a\n\nb\n\n", "héllo 👍🏽"] {
            let file = DraftFile::create(draft).unwrap();
            assert_eq!(file.read().unwrap(), draft);
            let directory = file.directory.clone();
            // Editors leave files of their own next to the draft.
            fs::write(directory.join("draft.md~"), "backup").unwrap();
            drop(file);
            assert!(!directory.exists());
        }
        let file = DraftFile::create("").unwrap();
        fs::write(file.path(), "one\r\ntwo\r\n").unwrap();
        assert_eq!(file.read().unwrap(), "one\r\ntwo");
    }

    #[cfg(unix)]
    #[test]
    fn draft_file_is_private() {
        use std::os::unix::fs::PermissionsExt;
        let file = DraftFile::create("secret").unwrap();
        let mode = |path: &Path| fs::metadata(path).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode(&file.path()), 0o600);
        assert_eq!(mode(&file.directory), 0o700);
    }
}
