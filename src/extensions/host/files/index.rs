//! The paths under one directory, for `mote.fs.search`. The directory is
//! walked on background threads, so a search never waits for a large tree: it
//! answers with what has been found so far and reports when there is more.
//!
//! `.git` and anything Git ignores are left out, hidden files are kept, and
//! symbolic links are listed but never walked into, so a walk cannot leave the
//! directory or loop. Names with control characters are left out.

mod rank;

use std::{
    path::{Component, Path, PathBuf},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    },
    time::{Duration, Instant},
};

use ignore::{DirEntry, WalkBuilder, WalkState};
use tokio::sync::watch;

use self::rank::Entry;

/// Entries indexed in one directory. A larger tree is searched in part.
pub const MAX_ENTRIES: usize = 200_000;

/// Entries a walking thread collects before the search can see them.
const BATCH: usize = 2_048;
const WALK_THREADS: usize = 4;
/// The shortest pause between two reports of a first walk in progress.
const PROGRESS_EVERY: Duration = Duration::from_millis(150);

#[derive(Clone, Debug)]
pub struct Options {
    pub max_entries: usize,
    /// How long a finished walk is trusted. A search after that starts
    /// another, and answers from the old one meanwhile.
    pub stale_after: Duration,
    /// How long a search waits for a walk it started, so that a small tree is
    /// whole in its first answer.
    pub wait: Duration,
}

impl Default for Options {
    fn default() -> Options {
        Options {
            max_entries: MAX_ENTRIES,
            stale_after: Duration::from_secs(5),
            wait: Duration::from_millis(30),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FileMatch {
    /// Relative to the directory, with `/` separators.
    pub path: String,
    pub is_dir: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SearchResult {
    /// Best first.
    pub matches: Vec<FileMatch>,
    /// The first walk has not finished, so searching again may find more.
    pub indexing: bool,
    /// The directory holds more entries than are indexed.
    pub truncated: bool,
}

/// Called from a walking thread when a search that was answered early would
/// now find more.
pub type OnChange = Box<dyn Fn() + Send + Sync>;

pub struct FileIndex {
    shared: Arc<Shared>,
    /// The directory is the home or a filesystem root: too much to walk, so
    /// each search lists the one directory its query names.
    shallow: bool,
}

struct Shared {
    root: PathBuf,
    options: Options,
    on_change: OnChange,
    cancelled: AtomicBool,
    state: Mutex<State>,
    /// The number of finished walks.
    finished: watch::Sender<u64>,
}

#[derive(Default)]
struct State {
    chunks: Vec<Arc<[Entry]>>,
    truncated: bool,
    walking: bool,
    walks: u64,
    finished_at: Option<Instant>,
    took: Duration,
    /// A search was answered while the walk ran.
    awaited: bool,
}

impl FileIndex {
    /// Starts no work: the first search does.
    pub fn new(
        root: PathBuf,
        home: Option<&Path>,
        options: Options,
        on_change: OnChange,
    ) -> FileIndex {
        let real = |path: &Path| std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
        let resolved = real(&root);
        let shallow =
            resolved.parent().is_none() || home.is_some_and(|home| real(home) == resolved);
        FileIndex {
            shared: Arc::new(Shared {
                root,
                options,
                on_change,
                cancelled: AtomicBool::new(false),
                state: Mutex::new(State::default()),
                finished: watch::channel(0).0,
            }),
            shallow,
        }
    }

    pub async fn search(&self, query: &str, limit: usize) -> SearchResult {
        let query = query.strip_prefix("./").unwrap_or(query).to_string();
        if self.shallow {
            let shared = Arc::clone(&self.shared);
            return tokio::task::spawn_blocking(move || shared.list(&query, limit))
                .await
                .unwrap_or_default();
        }
        if let Some(walk) = self.start_if_due() {
            let mut finished = self.shared.finished.subscribe();
            let _ = tokio::time::timeout(
                self.shared.options.wait,
                finished.wait_for(|walks| *walks >= walk),
            )
            .await;
        }
        let (chunks, indexing, truncated) = {
            let mut state = self.shared.state.lock().unwrap();
            state.awaited |= state.walking;
            (state.chunks.clone(), state.walks == 0, state.truncated)
        };
        let matches = tokio::task::spawn_blocking(move || found(&chunks, &query, limit))
            .await
            .unwrap_or_default();
        SearchResult {
            matches,
            indexing,
            truncated,
        }
    }

    /// Start a walk when there is none yet or the last is old. Returns the
    /// walk this search should wait a moment for.
    fn start_if_due(&self) -> Option<u64> {
        let mut state = self.shared.state.lock().unwrap();
        // Only the search that starts a walk waits for it, so typing while a
        // large tree is walked is not slowed.
        if state.walking {
            return None;
        }
        // A slow tree is walked again less often.
        let trusted = self.shared.options.stale_after.max(state.took * 10);
        if state.finished_at.is_some_and(|at| at.elapsed() < trusted) {
            return None;
        }
        state.walking = true;
        let walk = state.walks + 1;
        drop(state);
        let shared = Arc::clone(&self.shared);
        std::thread::spawn(move || shared.walk(walk == 1));
        Some(walk)
    }
}

impl Drop for FileIndex {
    fn drop(&mut self) {
        self.shared.cancelled.store(true, Ordering::Relaxed);
    }
}

fn found(chunks: &[Arc<[Entry]>], query: &str, limit: usize) -> Vec<FileMatch> {
    rank::top(chunks, query, limit)
        .into_iter()
        .map(|(path, is_dir)| FileMatch { path, is_dir })
        .collect()
}

/// One walking thread's entries, handed over in batches and when it ends.
struct Batch<'a> {
    entries: Vec<Entry>,
    deliver: &'a (dyn Fn(Vec<Entry>) + Sync),
}

impl Batch<'_> {
    fn push(&mut self, entry: Entry) {
        self.entries.push(entry);
        if self.entries.len() >= BATCH {
            (self.deliver)(std::mem::take(&mut self.entries));
        }
    }
}

impl Drop for Batch<'_> {
    fn drop(&mut self) {
        if !self.entries.is_empty() {
            (self.deliver)(std::mem::take(&mut self.entries));
        }
    }
}

impl Shared {
    fn walker(&self, from: &Path) -> WalkBuilder {
        // Inside a repository, follow Git: `.gitignore` files up to its top
        // apply. Elsewhere only those inside the directory do, so that a
        // stray one higher up cannot hide everything.
        let in_repository = self.root.ancestors().any(|dir| dir.join(".git").exists());
        let mut walker = WalkBuilder::new(from);
        walker
            .hidden(false)
            .follow_links(false)
            .require_git(in_repository)
            .parents(in_repository)
            .filter_entry(|entry| entry.depth() == 0 || entry.file_name() != ".git");
        walker
    }

    /// The entry for a walked path, unless it has no name worth offering.
    fn entry(&self, found: &DirEntry) -> Option<Entry> {
        let kind = found.file_type()?;
        let is_dir = if kind.is_symlink() {
            // What the link names. A broken one names nothing.
            std::fs::metadata(found.path()).ok()?.is_dir()
        } else if kind.is_dir() || kind.is_file() {
            kind.is_dir()
        } else {
            return None;
        };
        let relative = found.path().strip_prefix(&self.root).ok()?;
        let mut path = String::new();
        for part in relative.components() {
            let Component::Normal(part) = part else {
                return None;
            };
            if !path.is_empty() {
                path.push('/');
            }
            path.push_str(part.to_str()?);
        }
        let unfit = |ch: char| {
            ch.is_control() || matches!(ch, '\u{202A}'..='\u{202E}' | '\u{2066}'..='\u{2069}')
        };
        (!path.is_empty() && !path.contains(unfit)).then(|| Entry::new(path, is_dir))
    }

    fn walk(&self, first: bool) {
        let started = Instant::now();
        let count = AtomicUsize::new(0);
        let truncated = AtomicBool::new(false);
        // The first walk is searchable as it goes. A later one replaces the
        // old entries only when it is whole.
        let rebuilt = Mutex::new(Vec::new());
        let reported = Mutex::new(started);
        let deliver = |entries: Vec<Entry>| {
            if !first {
                rebuilt.lock().unwrap().push(Arc::from(entries));
                return;
            }
            let report = {
                let mut state = self.state.lock().unwrap();
                state.chunks.push(Arc::from(entries));
                let mut reported = reported.lock().unwrap();
                let due = state.awaited && reported.elapsed() >= PROGRESS_EVERY;
                if due {
                    *reported = Instant::now();
                }
                due
            };
            if report {
                (self.on_change)();
            }
        };
        let threads = std::thread::available_parallelism()
            .map_or(1, usize::from)
            .min(WALK_THREADS);
        self.walker(&self.root)
            .threads(threads)
            .build_parallel()
            .run(|| {
                let mut batch = Batch {
                    entries: Vec::new(),
                    deliver: &deliver,
                };
                let (count, truncated) = (&count, &truncated);
                Box::new(move |found| {
                    if self.cancelled.load(Ordering::Relaxed) {
                        return WalkState::Quit;
                    }
                    let Some(entry) = found.ok().and_then(|found| self.entry(&found)) else {
                        return WalkState::Continue;
                    };
                    if count.fetch_add(1, Ordering::Relaxed) >= self.options.max_entries {
                        truncated.store(true, Ordering::Relaxed);
                        return WalkState::Quit;
                    }
                    batch.push(entry);
                    WalkState::Continue
                })
            });
        let (walks, awaited) = {
            let mut state = self.state.lock().unwrap();
            if !first {
                state.chunks = std::mem::take(&mut rebuilt.lock().unwrap());
            }
            state.truncated = truncated.load(Ordering::Relaxed);
            state.walking = false;
            state.walks += 1;
            state.took = started.elapsed();
            state.finished_at = Some(Instant::now());
            (state.walks, std::mem::take(&mut state.awaited))
        };
        self.finished.send_replace(walks);
        if awaited && !self.cancelled.load(Ordering::Relaxed) {
            (self.on_change)();
        }
    }

    /// One level of the directory named by the query, for a root too large to
    /// walk. A query that steps outside the root finds nothing.
    fn list(&self, query: &str, limit: usize) -> SearchResult {
        let directory = query.rfind('/').map_or("", |slash| &query[..slash]);
        let inside = Path::new(directory)
            .components()
            .all(|part| matches!(part, Component::Normal(_)));
        if !inside {
            return SearchResult::default();
        }
        let mut entries = Vec::new();
        let mut truncated = false;
        for found in self
            .walker(&self.root.join(directory))
            .max_depth(Some(1))
            .build()
            .filter_map(Result::ok)
            .filter(|found| found.depth() > 0)
        {
            if entries.len() >= self.options.max_entries {
                truncated = true;
                break;
            }
            entries.extend(self.entry(&found));
        }
        SearchResult {
            matches: found(&[entries.into()], query, limit),
            indexing: false,
            truncated,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicUsize;

    fn write(root: &Path, path: &str, text: &str) {
        let path = root.join(path);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    }

    fn index(root: &Path, options: Options) -> FileIndex {
        FileIndex::new(root.to_path_buf(), None, options, Box::new(|| {}))
    }

    /// Long enough that a small tree is always whole, even on a busy machine.
    fn patient() -> Options {
        Options {
            wait: Duration::from_secs(30),
            ..Options::default()
        }
    }

    async fn paths(index: &FileIndex, query: &str) -> Vec<String> {
        let mut paths: Vec<String> = index
            .search(query, 100)
            .await
            .matches
            .into_iter()
            .map(|found| found.path)
            .collect();
        paths.sort();
        paths
    }

    #[tokio::test]
    async fn index_respects_gitignore_and_skips_git_dir() {
        for repository in [true, false] {
            let dir = tempfile::tempdir().unwrap();
            let root = dir.path();
            if repository {
                write(root, ".git/config", "");
            }
            write(root, ".gitignore", "target/\n*.log\n");
            write(root, "target/out.txt", "");
            write(root, "trace.log", "");
            write(root, ".github/ci.yml", "");
            write(root, "src/main.rs", "");
            assert_eq!(
                paths(&index(root, patient()), "").await,
                [
                    ".github",
                    ".github/ci.yml",
                    ".gitignore",
                    "src",
                    "src/main.rs"
                ],
                "repository: {repository}"
            );
        }
    }

    #[tokio::test]
    async fn gitignore_above_the_directory_applies_only_inside_a_repository() {
        for repository in [true, false] {
            let dir = tempfile::tempdir().unwrap();
            write(dir.path(), ".gitignore", "*.txt\n");
            write(dir.path(), "work/notes.txt", "");
            if repository {
                write(dir.path(), ".git/config", "");
            }
            let found = paths(&index(&dir.path().join("work"), patient()), "").await;
            assert_eq!(found.is_empty(), repository, "{found:?}");
        }
    }

    #[tokio::test]
    async fn names_with_spaces_stay_and_control_characters_are_left_out() {
        let dir = tempfile::tempdir().unwrap();
        write(dir.path(), "my notes/a \"b\".md", "");
        write(dir.path(), "bad\u{1b}[31m.txt", "");
        write(dir.path(), "new\nline", "");
        write(dir.path(), "flip\u{202e}txt", "");
        write(dir.path(), "héllo.md", "");
        assert_eq!(
            paths(&index(dir.path(), patient()), "").await,
            ["héllo.md", "my notes", "my notes/a \"b\".md"]
        );
        assert_eq!(
            paths(&index(dir.path(), patient()), "HÉL").await,
            ["héllo.md"]
        );
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn links_are_listed_and_never_walked() {
        use std::os::unix::fs::symlink;
        let dir = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir().unwrap();
        write(outside.path(), "secret.txt", "");
        write(dir.path(), "real/file.txt", "");
        symlink(dir.path(), dir.path().join("real/loop")).unwrap();
        symlink(outside.path(), dir.path().join("away")).unwrap();
        symlink("real/file.txt", dir.path().join("shortcut")).unwrap();
        symlink("nowhere", dir.path().join("broken")).unwrap();
        let found = index(dir.path(), patient()).search("", 100).await;
        assert_eq!(
            found
                .matches
                .iter()
                .map(|found| (found.path.as_str(), found.is_dir))
                .collect::<Vec<_>>(),
            [
                ("away", true),
                ("real", true),
                ("shortcut", false),
                ("real/loop", true),
                ("real/file.txt", false),
            ]
        );
    }

    #[tokio::test]
    async fn walk_stops_at_entry_limit() {
        let dir = tempfile::tempdir().unwrap();
        for index in 0..50 {
            write(dir.path(), &format!("file{index:02}"), "");
        }
        let limited = index(
            dir.path(),
            Options {
                max_entries: 10,
                ..patient()
            },
        );
        let found = limited.search("file", 100).await;
        assert_eq!(found.matches.len(), 10);
        assert!(found.truncated && !found.indexing);
    }

    #[tokio::test]
    async fn an_early_answer_is_followed_by_a_change_report() {
        let dir = tempfile::tempdir().unwrap();
        write(dir.path(), "file", "");
        let reports = Arc::new(AtomicUsize::new(0));
        let seen = Arc::clone(&reports);
        let index = FileIndex::new(
            dir.path().to_path_buf(),
            None,
            Options {
                wait: Duration::ZERO,
                ..Options::default()
            },
            Box::new(move || {
                seen.fetch_add(1, Ordering::SeqCst);
            }),
        );
        let first = index.search("fi", 10).await;
        let deadline = Instant::now() + Duration::from_secs(30);
        while index.search("fi", 10).await.indexing {
            assert!(Instant::now() < deadline);
            tokio::task::yield_now().await;
        }
        // A walk quicker than the first answer has nothing to report. The
        // report follows the end of the walk, so it may not be here yet.
        while first.indexing && reports.load(Ordering::SeqCst) == 0 {
            assert!(Instant::now() < deadline);
            tokio::task::yield_now().await;
        }
    }

    #[tokio::test]
    async fn an_old_index_is_walked_again() {
        let dir = tempfile::tempdir().unwrap();
        write(dir.path(), "old", "");
        let index = index(
            dir.path(),
            Options {
                stale_after: Duration::ZERO,
                ..patient()
            },
        );
        assert_eq!(paths(&index, "").await, ["old"]);
        write(dir.path(), "new", "");
        // A walk is trusted for ten times as long as it took.
        std::thread::sleep(Duration::from_millis(500));
        assert_eq!(paths(&index, "").await, ["new", "old"]);
    }

    #[tokio::test]
    async fn the_home_directory_is_listed_one_level_at_a_time() {
        let dir = tempfile::tempdir().unwrap();
        write(dir.path(), "projects/app/main.rs", "");
        write(dir.path(), "notes.md", "");
        let index = FileIndex::new(
            dir.path().to_path_buf(),
            Some(dir.path()),
            Options::default(),
            Box::new(|| {}),
        );
        assert_eq!(paths(&index, "").await, ["notes.md", "projects"]);
        assert_eq!(paths(&index, "main").await, Vec::<String>::new());
        assert_eq!(paths(&index, "projects/").await, ["projects/app"]);
        assert_eq!(
            paths(&index, "projects/app/ma").await,
            ["projects/app/main.rs"]
        );
        assert!(paths(&index, "../").await.is_empty());
    }
}
