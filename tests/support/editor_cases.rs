//! Cases for a plugin that registers an editor. The plugin is loaded by path,
//! as a user would load it, and each case presses keys through the real host
//! and composer.
//!
//! A case file returns a list of cases:
//!
//! | Field | Meaning |
//! | --- | --- |
//! | `name` | Shown when the case fails |
//! | `draft`, `cursor` | Where it starts. `cursor` is a scalar offset, 0 when unset |
//! | `keys` | Key names or characters. `paste:TEXT` pastes, `<timers>` runs pending `mote.ui.after` callbacks, `<submit>` takes the draft |
//! | `opts` | Plugin options |
//! | `width` | Draw the composer at this width first |
//! | `turn_active` | Whether a turn is running |
//! | `want` | Any of `draft`, `cursor`, `selection = {from, to}`, `shape` (of the terminal cursor), `label` (`false` for none), `last` (`handled`, `submit`, `default`, `unhandled` or `action` for the last key) |

use std::path::Path;

use mlua::{Lua, LuaSerdeExt as _, Table};
use mote::extensions::host::{self, Loaded};
use mote::terminal::frontend::composer::{
    Composer, ComposerPresentation, EditorPresentation, KeyStroke, RouteContext, RouteOutcome,
};
use mote::terminal::frontend::styled::Caret;
use serde::Deserialize;
use serde_json::{Value, json};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Case {
    name: String,
    draft: String,
    #[serde(default)]
    cursor: usize,
    keys: Vec<String>,
    opts: Option<Value>,
    width: Option<usize>,
    #[serde(default)]
    turn_active: bool,
    want: Want,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Want {
    draft: Option<String>,
    cursor: Option<usize>,
    selection: Option<(usize, usize)>,
    shape: Option<String>,
    label: Option<Value>,
    last: Option<String>,
}

fn read_cases(lua: &Lua, list: Table) -> Result<Vec<Case>, String> {
    lua.from_value(mlua::Value::Table(list))
        .map_err(|error| error.to_string())
}

/// The names of the cases. Several may press the same keys, so each has its number.
pub fn names(lua: &Lua, list: Table) -> Result<Vec<String>, String> {
    let cases = read_cases(lua, list)?;
    let numbered = cases.iter().enumerate();
    Ok(numbered
        .map(|(index, case)| format!("{} {}", index + 1, case.name))
        .collect())
}

/// Run one case of the plugin in `folder`.
pub async fn run(lua: &Lua, list: Table, index: usize, folder: &Path) -> Result<(), String> {
    let wrong = differences(folder, &read_cases(lua, list)?[index]).await;
    match wrong.is_empty() {
        true => Ok(()),
        false => Err(wrong.join("\n")),
    }
}

/// Load the plugin the way `init.lua` names it, by path.
pub async fn load(folder: &Path, opts: Option<&Value>) -> Loaded {
    let home = tempfile::tempdir().expect("temporary directory");
    let init = home.path().join("init.lua");
    let opts = serde_json::to_string(opts.unwrap_or(&json!({}))).expect("options");
    std::fs::write(
        &init,
        format!(
            "return {{ {{ [==[{}]==], opts = mote.json.decode([==[{opts}]==]) }} }}",
            folder.join("init.lua").display()
        ),
    )
    .expect("init.lua");
    let loaded = host::load_with_home(Some(&init), Vec::new(), None)
        .await
        .unwrap_or_else(|fault| panic!("{}: {fault:?}", folder.display()));
    assert!(
        loaded.selected_editor().is_some(),
        "{} registers no editor: {:?}",
        folder.display(),
        loaded.live_diagnostics()
    );
    loaded
}

pub async fn press(
    composer: &mut Composer,
    loaded: &Loaded,
    key: &str,
    turn: bool,
) -> &'static str {
    let mut chars = key.chars();
    let stroke = match key {
        "<timers>" => {
            for request in loaded.take_after_requests() {
                loaded.run_after(&request).await.expect("timer callback");
            }
            return "handled";
        }
        "<submit>" => {
            composer.take_draft();
            return "submit";
        }
        _ => match (chars.next(), chars.next(), key.strip_prefix("paste:")) {
            (Some(ch), None, _) => KeyStroke::character(ch),
            (_, _, Some(text)) => KeyStroke::named("paste", Some(text.to_string())),
            _ => KeyStroke::new(key),
        },
    };
    let context = RouteContext {
        turn_active: turn,
        ..RouteContext::composer()
    };
    match composer.route_key(loaded, &stroke, &context).await {
        RouteOutcome::EditorHandled { .. } => "handled",
        RouteOutcome::Submit => {
            composer.take_draft();
            "submit"
        }
        RouteOutcome::DefaultEdited | RouteOutcome::MenuHandled(_) => "default",
        RouteOutcome::ViewAction(_) => "action",
        _ => "unhandled",
    }
}

/// The differences between what a case wants and what happened.
async fn differences(folder: &Path, case: &Case) -> Vec<String> {
    let loaded = load(folder, case.opts.as_ref()).await;
    let mut composer = Composer::new();
    // As the frontend does once the plugins are loaded.
    let registered = loaded
        .selected_editor()
        .and_then(|editor| editor.presentation);
    if let Some(given) = registered {
        composer.set_editor(EditorPresentation::from_json(&given).expect("registered"));
    }
    if let Some(width) = case.width {
        let presentation = ComposerPresentation {
            prompt: String::new(),
            border: false,
            ..ComposerPresentation::default()
        };
        composer.styled_frame(width, 10, &presentation);
    }
    composer.load_draft(&case.draft, case.cursor);
    let mut last = "unhandled";
    for key in &case.keys {
        last = press(&mut composer, &loaded, key, case.turn_active).await;
    }

    let mut wrong: Vec<String> = composer.take_warnings();
    let mut check = |field: &str, want: Option<Value>, got: Value| {
        if let Some(want) = want
            && want != got
        {
            wrong.push(format!("{field}: want {want}, got {got}"));
        }
    };
    let want = &case.want;
    let shown = composer.editor_presentation();
    check(
        "draft",
        want.draft.as_ref().map(|d| json!(d)),
        json!(composer.draft()),
    );
    check(
        "cursor",
        want.cursor.map(|c| json!(c)),
        json!(composer.cursor()),
    );
    check(
        "selection",
        want.selection.map(|s| json!(s)),
        json!(composer.selected_range()),
    );
    check(
        "shape",
        want.shape.as_ref().map(|shape| json!(shape)),
        json!(match shown.cursor {
            Caret::Default => "default",
            Caret::Block => "block",
            Caret::Bar => "bar",
        }),
    );
    check(
        "label",
        want.label.clone(),
        shown
            .label
            .as_ref()
            .map_or(json!(false), |label| json!(label)),
    );
    check("last", want.last.as_ref().map(|l| json!(l)), json!(last));
    wrong
}
