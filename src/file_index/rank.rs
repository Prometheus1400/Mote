//! Orders indexed paths against a query. Matching ignores case. Matches in the
//! file name come before matches across the path, and an unbroken run before
//! letters spread out.

use std::{cmp::Ordering, collections::BinaryHeap, sync::Arc};

/// Fewer entries than this are matched on the calling thread.
const PARALLEL_FROM: usize = 20_000;
const MAX_THREADS: usize = 4;

pub(super) struct Entry {
    path: Box<str>,
    lower: Box<str>,
    /// Byte offset of the file name in `lower`.
    name: usize,
    depth: usize,
    hidden: bool,
    is_dir: bool,
}

impl Entry {
    /// `path` is relative, with `/` separators and no trailing one.
    pub(super) fn new(path: String, is_dir: bool) -> Entry {
        let lower = path.to_lowercase();
        Entry {
            name: lower.rfind('/').map_or(0, |slash| slash + 1),
            depth: path.matches('/').count(),
            hidden: path.split('/').any(|part| part.starts_with('.')),
            lower: lower.into(),
            path: path.into(),
            is_dir,
        }
    }
}

/// Smallest is best.
#[derive(PartialEq, Eq, PartialOrd, Ord)]
struct Key<'a> {
    tier: u8,
    spread: usize,
    hidden: bool,
    name: usize,
    depth: usize,
    file: bool,
    length: usize,
    path: &'a str,
}

struct Ranked<'a>(Key<'a>);

impl PartialEq for Ranked<'_> {
    fn eq(&self, other: &Self) -> bool {
        self.0 == other.0
    }
}
impl Eq for Ranked<'_> {}
impl PartialOrd for Ranked<'_> {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}
impl Ord for Ranked<'_> {
    fn cmp(&self, other: &Self) -> Ordering {
        self.0.cmp(&other.0)
    }
}

/// Reused between entries, so matching does not allocate for each one.
#[derive(Default)]
struct Scratch {
    haystack: Vec<char>,
    latest: Vec<usize>,
}

/// The best `limit` paths as `(path, is_dir)`. An empty query lists what is
/// nearest the root, directories first.
pub(super) fn top(chunks: &[Arc<[Entry]>], query: &str, limit: usize) -> Vec<(String, bool)> {
    let query = query.to_lowercase();
    let needle: Vec<char> = query.chars().collect();
    let total: usize = chunks.iter().map(|chunk| chunk.len()).sum();
    let threads = if total < PARALLEL_FROM {
        1
    } else {
        std::thread::available_parallelism()
            .map_or(1, usize::from)
            .min(MAX_THREADS)
    };
    let part = |first: usize| {
        let mut best: BinaryHeap<Ranked<'_>> = BinaryHeap::with_capacity(limit + 1);
        let mut scratch = Scratch::default();
        for chunk in chunks.iter().skip(first).step_by(threads) {
            for entry in chunk.iter() {
                let Some(key) = key(entry, &query, &needle, &mut scratch) else {
                    continue;
                };
                if best.len() < limit {
                    best.push(Ranked(key));
                } else if let Some(mut worst) = best.peek_mut()
                    && key < worst.0
                {
                    *worst = Ranked(key);
                }
            }
        }
        best.into_vec()
    };
    let mut all = if threads == 1 {
        part(0)
    } else {
        std::thread::scope(|scope| {
            let part = &part;
            let workers: Vec<_> = (0..threads)
                .map(|first| scope.spawn(move || part(first)))
                .collect();
            workers
                .into_iter()
                .flat_map(|worker| worker.join().unwrap_or_default())
                .collect()
        })
    };
    all.sort_unstable();
    all.truncate(limit);
    all.into_iter()
        .map(|Ranked(key)| (key.path.to_string(), !key.file))
        .collect()
}

fn key<'a>(
    entry: &'a Entry,
    query: &str,
    needle: &[char],
    scratch: &mut Scratch,
) -> Option<Key<'a>> {
    let (tier, spread) = if query.is_empty() {
        (0, 0)
    } else {
        tier(entry, query, needle, scratch)?
    };
    // An empty query or one ending in `/` asks for a listing, which reads
    // alphabetically. Otherwise, unless the query names directories, the
    // shorter file name is the closer match.
    let listing = query.is_empty() || query.ends_with('/');
    Some(Key {
        tier,
        spread,
        hidden: entry.hidden,
        name: if listing || tier == 0 || query.contains('/') {
            0
        } else {
            entry.lower.len() - entry.name
        },
        depth: entry.depth,
        file: !entry.is_dir,
        length: if listing { 0 } else { entry.path.len() },
        path: &entry.path,
    })
}

fn tier(entry: &Entry, query: &str, needle: &[char], scratch: &mut Scratch) -> Option<(u8, usize)> {
    let path: &str = &entry.lower;
    let name = &path[entry.name..];
    let stem = name.rfind('.').filter(|dot| *dot > 0);
    if name == query || path == query || stem.is_some_and(|dot| &name[..dot] == query) {
        return Some((0, 0));
    }
    if name.starts_with(query) {
        return Some((1, 0));
    }
    if let Some(at) = name.find(query) {
        let starts_word = name[..at].ends_with(['_', '-', '.', ' ']);
        return Some((if starts_word { 2 } else { 3 }, 0));
    }
    if path.starts_with(query) {
        return Some((4, 0));
    }
    if path.contains(query) {
        return Some((5, 0));
    }
    // Cheap rejection before anything is decoded.
    if !is_subsequence(query.as_bytes(), path.as_bytes()) {
        return None;
    }
    // Letters spread over the whole path, such as initials of its directories,
    // count nearly as much as letters spread over the name.
    let in_path = spread(path, needle, scratch)? + 2;
    let in_name = spread(name, needle, scratch);
    Some((6, in_name.map_or(in_path, |in_name| in_name.min(in_path))))
}

fn is_subsequence(needle: &[u8], haystack: &[u8]) -> bool {
    let mut rest = haystack.iter();
    needle
        .iter()
        .all(|wanted| rest.any(|found| found == wanted))
}

/// How loosely `needle` fits `text`, or `None` when it does not. Each letter
/// is placed right after the one before it, else at the start of a word, else
/// at its next occurrence, without ever stranding a later letter.
fn spread(text: &str, needle: &[char], scratch: &mut Scratch) -> Option<usize> {
    let Scratch { haystack, latest } = scratch;
    haystack.clear();
    haystack.extend(text.chars());
    // The last position each letter can take with the rest still to follow.
    latest.clear();
    latest.resize(needle.len(), 0);
    let mut end = haystack.len();
    for (index, wanted) in needle.iter().enumerate().rev() {
        end = haystack[..end].iter().rposition(|found| found == wanted)?;
        latest[index] = end;
    }
    let starts_word =
        |at: usize| at == 0 || matches!(haystack[at - 1], '/' | '_' | '-' | '.' | ' ');
    let mut from = 0;
    let mut spread = 0;
    for (index, wanted) in needle.iter().enumerate() {
        let room = from..latest[index] + 1;
        let follows = index > 0 && haystack[from] == *wanted;
        let at = if follows {
            from
        } else {
            room.clone()
                .find(|&at| haystack[at] == *wanted && starts_word(at))
                .or_else(|| room.clone().find(|&at| haystack[at] == *wanted))?
        };
        if !follows {
            // Skipping to the start of a word costs far less than to the
            // middle of one.
            let gap = if index > 0 { (at - from).min(20) } else { 0 };
            spread += if starts_word(at) {
                1 + gap / 4
            } else {
                4 + gap
            };
        }
        from = at + 1;
    }
    Some(spread)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ranked(paths: &[&str], query: &str) -> Vec<String> {
        let chunk: Arc<[Entry]> = paths
            .iter()
            .map(|path| Entry::new(path.trim_end_matches('/').to_string(), path.ends_with('/')))
            .collect();
        top(&[chunk], query, 20)
            .into_iter()
            .map(|(path, _)| path)
            .collect()
    }

    const TREE: &[&str] = &[
        "docs/",
        "docs/research/composer.md",
        "src/",
        "src/frontend/",
        "src/frontend/composer.rs",
        "src/frontend/core.rs",
        "src/frontend/core/",
        "src/frontend/core/sessions.rs",
        "src/core_tools.rs",
        "tests/composer_appearance.rs",
        "node/deep/down/core",
        ".github/composer.yml",
        "README.md",
    ];

    #[test]
    fn ranking_prefers_file_name_then_depth() {
        // Names that start with the query: shorter names, then shallower and
        // shorter paths, and hidden ones last.
        assert_eq!(
            ranked(TREE, "comp"),
            [
                "src/frontend/composer.rs",
                "docs/research/composer.md",
                "tests/composer_appearance.rs",
                ".github/composer.yml",
            ]
        );
        // A whole name, with or without its extension, beats a prefix.
        assert_eq!(
            ranked(TREE, "core")[..4],
            [
                "src/frontend/core",
                "src/frontend/core.rs",
                "node/deep/down/core",
                "src/core_tools.rs",
            ]
        );
        assert_eq!(ranked(TREE, "README")[0], "README.md");
    }

    #[test]
    fn spread_letters_match_word_starts_and_paths() {
        assert_eq!(ranked(TREE, "ct")[0], "src/core_tools.rs");
        assert_eq!(ranked(TREE, "sfc.rs")[0], "src/frontend/core.rs");
        assert_eq!(
            ranked(TREE, "frontend/co")[..2],
            ["src/frontend/core", "src/frontend/core.rs"]
        );
        assert!(ranked(TREE, "zzz").is_empty());
    }

    #[test]
    fn a_directory_query_lists_its_nearest_entries_first() {
        assert_eq!(
            ranked(TREE, "src/frontend/"),
            [
                "src/frontend/core",
                "src/frontend/composer.rs",
                "src/frontend/core.rs",
                "src/frontend/core/sessions.rs",
            ]
        );
    }

    #[test]
    fn empty_query_lists_the_top_level_first() {
        assert_eq!(ranked(TREE, "")[..3], ["docs", "src", "README.md"]);
    }
}
