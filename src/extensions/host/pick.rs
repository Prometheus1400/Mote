//! `mote.ui.pick`: a list the user filters and chooses from, for plugins. The
//! terminal draws it and has the keys
//! ([`crate::terminal::frontend::list_picker`]). Lua gives the rows, at once or
//! from a function that runs beside the terminal, and hears the choice.

use anyhow::Context as _;
use std::collections::BTreeMap;
use std::sync::Arc;

use mlua::{Lua, Table, Value};
use serde_json::{Value as JsonValue, json};

use super::{Loaded, PluginCtx, lua_to_json, runtime_err};
use crate::contracts::{Fault, Generation, ResultOf};
use crate::runtime::CallbackKind;

const DEFAULT_PREVIEW_ROWS: usize = 8;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PickRow {
    pub title: String,
    pub detail: String,
    pub preview: String,
    pub disabled: Option<String>,
    /// All the plugin gave, for its callback.
    pub given: JsonValue,
}

#[derive(Clone, Debug)]
pub struct PickTab {
    pub title: String,
    /// `None`: a function gives them.
    pub rows: Option<Vec<PickRow>>,
}

/// A list to open.
#[derive(Clone, Debug)]
pub struct PickRequest {
    pub owner: String,
    pub id: u64,
    pub generation: Generation,
    pub title: String,
    pub query: String,
    pub query_prefix: Option<String>,
    pub empty: Option<String>,
    pub empty_filtered: Option<String>,
    pub hint: Option<String>,
    pub preview_rows: usize,
    /// At least one.
    pub tabs: Vec<PickTab>,
    /// Index into `tabs`.
    pub tab: usize,
    /// Changes to the look's picker.
    pub style: Option<JsonValue>,
}

/// What a function gave for one tab of list `id`.
#[derive(Clone, Debug)]
pub struct PickRows {
    pub id: u64,
    pub tab: usize,
    pub rows: Result<Vec<PickRow>, String>,
}

#[derive(Default)]
pub(super) struct Picks {
    request: Option<PickRequest>,
    loaded: Vec<PickRows>,
    /// The functions of the newest list, by its id.
    functions: Option<(u64, BTreeMap<String, Value>)>,
}

impl Picks {
    pub(super) fn waiting(&self) -> bool {
        self.request.is_some() || !self.loaded.is_empty()
    }

    pub(super) fn function(&self, id: &str, name: &str) -> Option<Value> {
        let (current, functions) = self.functions.as_ref()?;
        (current.to_string() == id).then(|| functions.get(name).cloned())?
    }
}

fn parse_rows(value: JsonValue) -> anyhow::Result<Vec<PickRow>> {
    let rows = match value {
        JsonValue::Array(rows) => rows,
        JsonValue::Null => Vec::new(),
        // An empty Lua table.
        JsonValue::Object(fields) if fields.is_empty() => Vec::new(),
        _ => anyhow::bail!("rows must be a list"),
    };
    rows.into_iter()
        .map(|given| {
            let field = |name: &str| match given.get(name) {
                None | Some(JsonValue::Null) => Ok(None),
                Some(JsonValue::String(text)) => Ok(Some(text.clone())),
                Some(_) => Err(anyhow::anyhow!("`{name}` of a row must be a text")),
            };
            Ok(PickRow {
                title: field("title")?.context("a row needs a `title`")?,
                detail: field("detail")?.unwrap_or_default(),
                preview: field("preview")?.unwrap_or_default(),
                disabled: field("disabled")?,
                given,
            })
        })
        .collect()
}

/// The load of one tab's rows. Dropping it stops a function that still runs.
#[derive(Debug)]
pub struct PickLoad(tokio::task::AbortHandle);

impl Drop for PickLoad {
    fn drop(&mut self) {
        self.0.abort();
    }
}

fn rows_name(tab: usize) -> String {
    format!("rows:{tab}")
}

impl Loaded {
    /// Take the list to open, if `mote.ui.pick` was called since the last time.
    pub fn take_pick(&self) -> Option<PickRequest> {
        let request = self.shared.picks.lock().unwrap().request.take()?;
        (request.generation == self.host.generation()).then_some(request)
    }

    /// Take the rows that functions gave since the last time.
    pub fn take_pick_rows(&self) -> Vec<PickRows> {
        std::mem::take(&mut self.shared.picks.lock().unwrap().loaded)
    }

    /// Ask for the rows of a tab. They arrive in [`Self::take_pick_rows`],
    /// for as long as the caller keeps the load.
    #[must_use]
    pub fn load_pick_rows(self: &Arc<Self>, owner: String, id: u64, tab: usize) -> PickLoad {
        let loaded = Arc::clone(self);
        let task = tokio::spawn(async move {
            let given = loaded
                .call_pick(&owner, id, rows_name(tab), Vec::new())
                .await;
            let rows = match given {
                Ok(rows) => parse_rows(rows).map_err(|error| format!("{error:#}")),
                Err(Fault::Cancelled) => return,
                Err(fault) => Err(crate::terminal::frontend::render::fault_label(&fault)),
            };
            if let Err(message) = &rows {
                loaded.report_diagnostic(Some(&owner), format!("mote.ui.pick: {message}"));
            }
            let mut picks = loaded.shared.picks.lock().unwrap();
            picks.loaded.push(PickRows { id, tab, rows });
            drop(picks);
            loaded.shared.refresh_notify.notify_waiters();
        });
        PickLoad(task.abort_handle())
    }

    /// Tell the plugin what was chosen. Its answer is that of an action.
    pub async fn choose_pick(
        &self,
        owner: &str,
        id: u64,
        row: JsonValue,
        tab: usize,
        query: &str,
    ) -> ResultOf<JsonValue> {
        let about = json!({ "tab": tab + 1, "query": query });
        self.call_pick(owner, id, "choose".into(), vec![row, about])
            .await
    }

    async fn call_pick(
        &self,
        owner: &str,
        id: u64,
        name: String,
        args: Vec<JsonValue>,
    ) -> ResultOf<JsonValue> {
        let factory = self.shared.action_services.lock().unwrap().clone();
        let services = factory.map(|factory| factory());
        let args = std::iter::once(json!(name)).chain(args).collect();
        self.invoke_with(owner, &id.to_string(), CallbackKind::Pick, args, services)
            .await
    }
}

pub(super) fn install(lua: &Lua, ui: &Table, ctx: &Arc<PluginCtx>) -> mlua::Result<()> {
    let c = ctx.clone();
    ui.raw_set(
        "pick",
        lua.create_function(move |lua, spec: Table| {
            let fail = |message: String| runtime_err(format!("mote.ui.pick: {message}"));
            if !c.is_committed() {
                return Err(fail("call it from a callback, not during setup".into()));
            }
            let text = |table: &Table, name: &str| -> mlua::Result<Option<String>> {
                match table.get::<Value>(name)? {
                    Value::Nil => Ok(None),
                    Value::String(text) => Ok(Some(text.to_str()?.to_string())),
                    _ => Err(fail(format!("`{name}` must be a text"))),
                }
            };
            let mut functions = BTreeMap::new();
            match spec.get::<Value>("on_choose")? {
                choose @ Value::Function(_) => functions.insert("choose".to_string(), choose),
                _ => return Err(fail("`on_choose` must be a function".into())),
            };
            let given: Vec<Table> = match spec.get::<Option<Vec<Table>>>("tabs")? {
                Some(tabs) if tabs.is_empty() => return Err(fail("`tabs` is empty".into())),
                Some(tabs) => tabs,
                None => vec![lua.create_table_from([("rows", spec.get::<Value>("rows")?)])?],
            };
            let mut tabs = Vec::new();
            for (index, tab) in given.iter().enumerate() {
                let rows = match tab.get::<Value>("rows")? {
                    rows @ Value::Function(_) => {
                        functions.insert(rows_name(index), rows);
                        None
                    }
                    rows => {
                        let rows = lua_to_json(&rows).and_then(parse_rows);
                        Some(rows.map_err(|error| fail(format!("{error:#}")))?)
                    }
                };
                let title = text(tab, "title")?.unwrap_or_default();
                tabs.push(PickTab { title, rows });
            }
            let tab = spec.get::<Option<usize>>("tab")?.unwrap_or(1);
            if tab == 0 || tab > tabs.len() {
                return Err(fail(format!("there is no tab {tab}")));
            }
            let style = match spec.get::<Value>("style")? {
                Value::Nil => None,
                style => Some(lua_to_json(&style).map_err(|error| fail(format!("{error:#}")))?),
            };
            if let Some(style) = &style {
                let base = crate::terminal::frontend::picker::PickerPresentation::default();
                base.restyled(style)
                    .map_err(|error| fail(format!("{error:#}")))?;
            }
            let id = c.shared.next_id();
            let request = PickRequest {
                owner: c.owner.clone(),
                id,
                generation: c.generation_for(lua),
                title: text(&spec, "title")?.unwrap_or_else(|| "Choose".into()),
                query: text(&spec, "query")?.unwrap_or_default(),
                query_prefix: text(&spec, "query_prefix")?,
                empty: text(&spec, "empty")?,
                empty_filtered: text(&spec, "empty_filtered")?,
                hint: text(&spec, "hint")?,
                preview_rows: spec
                    .get::<Option<usize>>("preview_rows")?
                    .unwrap_or(DEFAULT_PREVIEW_ROWS),
                tabs,
                tab: tab - 1,
                style,
            };
            let mut picks = c.shared.picks.lock().unwrap();
            picks.request = Some(request);
            picks.functions = Some((id, functions));
            drop(picks);
            c.shared.refresh_notify.notify_waiters();
            Ok(())
        })?,
    )
}
