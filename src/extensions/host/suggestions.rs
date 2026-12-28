//! `mote.autocomplete`: who suggests, sorts and leaves out completions, and
//! which answers may still change. Each contributor call gets a
//! token of its own, `ctx.refresh`. While its request is the newest one,
//! `mote.autocomplete.refresh` and a file search given the token can ask for
//! the suggestions again.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, Mutex};

use mlua::{Function, Lua, Table, Value};
use serde_json::{Value as JsonValue, json};

use super::{Loaded, PluginCtx, ROLE_AUTOCOMPLETE_RANKER, Shared, domain};

#[derive(Default)]
pub(super) struct Suggestions(Mutex<State>);

#[derive(Default)]
struct State {
    /// The owner of each token of the newest request.
    active: BTreeMap<u64, String>,
    /// Those that wait for the file index to find more.
    files: BTreeSet<u64>,
    stale: bool,
}

impl Suggestions {
    pub(super) fn stale(&self) -> bool {
        self.0.lock().unwrap().stale
    }

    /// Let `token` of `owner` hear when the file index finds more.
    pub(super) fn watch_files(&self, owner: &str, token: u64) {
        let mut state = self.0.lock().unwrap();
        if state.active.get(&token).is_some_and(|by| by == owner) {
            state.files.insert(token);
        }
    }
}

impl Shared {
    /// The file index has found more. A request made again watches again.
    pub(super) fn suggested_files_changed(&self) {
        let mut state = self.suggestions.0.lock().unwrap();
        if std::mem::take(&mut state.files).is_empty() {
            return;
        }
        state.stale = true;
        drop(state);
        self.refresh_notify.notify_waiters();
    }
}

impl Loaded {
    /// Start a request for suggestions, or with none to follow, end the last
    /// one. Nothing can refresh an earlier request after this.
    pub fn supersede_suggestions(&self) {
        *self.shared.suggestions.0.lock().unwrap() = State::default();
    }

    /// Whether the suggestions given last are now out of date. Asking clears it.
    pub fn take_suggestion_refresh(&self) -> bool {
        std::mem::take(&mut self.shared.suggestions.0.lock().unwrap().stale)
    }

    /// Add the token of a new contributor call to its context.
    pub(super) fn add_refresh_token(&self, owner: &str, args: &mut [JsonValue]) {
        if let Some(JsonValue::Object(context)) = args.first_mut() {
            let token = self.shared.next_id();
            let mut state = self.shared.suggestions.0.lock().unwrap();
            state.active.insert(token, owner.to_string());
            context.insert("refresh".to_string(), json!(token));
        }
    }
}

pub(super) fn install(lua: &Lua, mote: &Table, ctx: &Arc<PluginCtx>) -> mlua::Result<()> {
    let table = domain(lua, mote, "autocomplete")?;
    let c = ctx.clone();
    table.raw_set(
        "refresh",
        lua.create_function(move |_, token: u64| {
            let mut state = c.shared.suggestions.0.lock().unwrap();
            if state.active.get(&token) == Some(&c.owner) {
                state.stale = true;
                drop(state);
                c.shared.refresh_notify.notify_waiters();
            }
            Ok(())
        })?,
    )?;
    {
        let c = ctx.clone();
        let make_contributor = |c: Arc<PluginCtx>| {
            move |_lua: &Lua, (source, func, opts): (String, Function, Option<Table>)| {
                let trigger = match opts {
                    Some(opts) => opts.get::<Option<String>>("trigger")?,
                    None => None,
                };
                let contributor = (source, Value::Function(func), trigger);
                c.register(|regs| regs.autocomplete_contributors.push(contributor));
                Ok(())
            }
        };
        table.raw_set(
            "register_contributor",
            lua.create_function(make_contributor(c.clone()))?,
        )?;
    }
    {
        let c = ctx.clone();
        let make_filter = |c: Arc<PluginCtx>| {
            move |_lua: &Lua, func: Function| {
                c.register(|regs| regs.autocomplete_filters.push(Value::Function(func)));
                Ok(())
            }
        };
        table.raw_set(
            "register_filter",
            lua.create_function(make_filter(c.clone()))?,
        )?;
    }
    {
        let c = ctx.clone();
        let make_ranker = |c: Arc<PluginCtx>| {
            move |_lua: &Lua, func: Function| {
                c.add_candidate(ROLE_AUTOCOMPLETE_RANKER.to_string());
                c.register(|regs| regs.autocomplete_rankers.push(Value::Function(func)));
                Ok(())
            }
        };
        table.raw_set(
            "register_ranker",
            lua.create_function(make_ranker(c.clone()))?,
        )?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use serde_json::{Value, json};

    use super::super::{Loaded, load};
    use crate::runtime::{CallbackKind, InvokeRequest};

    const CONTRIBUTOR: &str = r#"
local tokens = {}
mote.autocomplete.register_contributor("words", function(ctx)
    tokens[#tokens + 1] = ctx.refresh
    if ctx.search == "watched" then mote.fs.search("", { refresh = ctx.refresh }) end
    if ctx.search == "plain" then mote.fs.search("") end
    return {}
end)
mote.extensions.export("changed", function(number) mote.autocomplete.refresh(tokens[number]) end)
mote.extensions.export("token", function(number) return tokens[number] end)
"#;
    const OTHER: &str = r#"
mote.extensions.export("steal", function(token)
    mote.autocomplete.refresh(token)
    mote.fs.search("", { refresh = token })
end)
"#;

    async fn open() -> (Loaded, tempfile::TempDir) {
        let plugins = [("words", CONTRIBUTOR), ("other", OTHER)];
        let plugins = plugins.map(|(name, source)| (name.to_string(), source.to_string()));
        let loaded = load(None, plugins.to_vec()).await.unwrap();
        let dir = tempfile::tempdir().unwrap();
        loaded.set_session_directory(dir.path().to_path_buf());
        (loaded, dir)
    }

    async fn request(loaded: &Loaded, search: &str) {
        loaded.supersede_suggestions();
        let contributor = loaded.autocomplete_contributors()[0].clone();
        let context = vec![json!({ "search": search })];
        loaded
            .invoke_autocomplete_contributor(&contributor, context, None)
            .await
            .unwrap();
    }

    async fn call(loaded: &Loaded, owner: &str, export: &str, arg: Value) -> Value {
        let host = &loaded.host;
        let (generation, cancel) = (host.generation(), host.cancel_token());
        let kind = CallbackKind::Export;
        let request = InvokeRequest::new(generation, cancel, owner, export, kind, vec![arg]);
        host.invoke(request).await.unwrap()
    }

    #[tokio::test]
    async fn only_the_newest_request_of_the_owner_can_be_refreshed() {
        let (loaded, _dir) = open().await;
        request(&loaded, "").await;
        assert!(!loaded.take_suggestion_refresh());
        call(&loaded, "words", "changed", json!(1)).await;
        call(&loaded, "words", "changed", json!(1)).await;
        assert!(loaded.take_suggestion_refresh());
        assert!(!loaded.take_suggestion_refresh(), "asked for once");

        let token = call(&loaded, "words", "token", json!(1)).await;
        call(&loaded, "other", "steal", token).await;
        loaded.shared.suggested_files_changed();
        assert!(!loaded.take_suggestion_refresh(), "not the other plugin's");

        request(&loaded, "").await;
        call(&loaded, "words", "changed", json!(1)).await;
        assert!(!loaded.take_suggestion_refresh(), "superseded");
        call(&loaded, "words", "changed", json!(2)).await;
        assert!(loaded.take_suggestion_refresh());

        loaded.supersede_suggestions();
        call(&loaded, "words", "changed", json!(2)).await;
        assert!(!loaded.take_suggestion_refresh(), "ended");
    }

    #[tokio::test]
    async fn a_file_search_refreshes_only_the_request_it_was_made_for() {
        let (loaded, _dir) = open().await;
        request(&loaded, "plain").await;
        loaded.shared.suggested_files_changed();
        assert!(!loaded.take_suggestion_refresh());

        request(&loaded, "watched").await;
        loaded.shared.suggested_files_changed();
        assert!(loaded.take_suggestion_refresh());
        loaded.shared.suggested_files_changed();
        assert!(
            !loaded.take_suggestion_refresh(),
            "it has not searched again"
        );

        request(&loaded, "watched").await;
        request(&loaded, "").await;
        loaded.shared.suggested_files_changed();
        assert!(!loaded.take_suggestion_refresh(), "superseded");
    }
}
