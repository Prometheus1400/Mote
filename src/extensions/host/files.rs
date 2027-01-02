//! `mote.fs.search`: the host's index of the session directory.

use std::{
    path::PathBuf,
    sync::{Arc, Mutex, Weak},
};

use mlua::{Lua, Table};
use serde_json::json;

use self::index::{FileIndex, Options};
use super::{Loaded, PluginCtx, Shared, json_to_lua};

mod index;

const DEFAULT_LIMIT: usize = 20;
const MAX_LIMIT: usize = 1_000;

#[derive(Default)]
pub(super) struct SessionFiles(Mutex<State>);

#[derive(Default)]
struct State {
    /// Where to search. The process's directory until a session names one.
    directory: Option<PathBuf>,
    home: Option<PathBuf>,
    /// Built by the first search of a directory.
    index: Option<Arc<FileIndex>>,
}

impl SessionFiles {
    fn index(&self, shared: Weak<Shared>) -> Arc<FileIndex> {
        let mut state = self.0.lock().unwrap();
        if let Some(index) = &state.index {
            return Arc::clone(index);
        }
        let directory = state
            .directory
            .clone()
            .or_else(|| std::env::current_dir().ok())
            .unwrap_or_else(|| PathBuf::from("."));
        let index = Arc::new(FileIndex::new(
            directory,
            state.home.as_deref(),
            Options::default(),
            Box::new(move || {
                if let Some(shared) = shared.upgrade() {
                    shared.suggested_files_changed();
                }
            }),
        ));
        state.index = Some(Arc::clone(&index));
        index
    }
}

impl Loaded {
    /// The directory of the open session, which `mote.fs.search` searches.
    pub fn set_session_directory(&self, directory: PathBuf) {
        let mut state = self.shared.files.0.lock().unwrap();
        if state.directory.as_ref() != Some(&directory) {
            state.directory = Some(directory);
            state.index = None;
        }
    }
}

/// Add `search` to the `mote.fs` table.
pub(super) fn install(
    lua: &Lua,
    mote: &Table,
    ctx: &PluginCtx,
    home: Option<PathBuf>,
) -> mlua::Result<()> {
    ctx.shared.files.0.lock().unwrap().home = home;
    let shared = Arc::downgrade(&ctx.shared);
    let owner = ctx.owner.clone();
    let search =
        lua.create_async_function(move |lua: Lua, (query, opts): (String, Option<Table>)| {
            let (shared, owner) = (shared.clone(), owner.clone());
            async move {
                let (limit, refresh) = match &opts {
                    Some(opts) => (opts.get("limit")?, opts.get("refresh")?),
                    None => (None, None),
                };
                let limit = limit.unwrap_or(DEFAULT_LIMIT).clamp(1, MAX_LIMIT);
                let Some(files) = shared.upgrade() else {
                    return Err(mlua::Error::RuntimeError(
                        "mote.fs.search: the extension host has closed".to_string(),
                    ));
                };
                if let Some(token) = refresh {
                    files.suggestions.watch_files(&owner, token);
                }
                let index = files.files.index(shared.clone());
                drop(files);
                let found = index.search(&query, limit).await;
                let matches: Vec<_> = found
                    .matches
                    .iter()
                    .map(|found| {
                        let kind = if found.is_dir { "directory" } else { "file" };
                        json!({ "path": found.path, "kind": kind })
                    })
                    .collect();
                json_to_lua(
                    &lua,
                    &json!({
                        "matches": matches,
                        "indexing": found.indexing,
                        "truncated": found.truncated,
                    }),
                )
            }
        })?;
    mote.get::<Table>("fs")?.raw_set("search", search)
}
