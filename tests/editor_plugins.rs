//! Runs the case file of every plugin that ships one. A plugin folder with a
//! `cases.lua` is loaded by path, as a user would load it, and each case
//! presses keys through the real host and composer. Offline, no model.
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
//! | `want` | Any of `draft`, `cursor`, `selection = {from, to}`, `block`, `label` (`false` for none), `last` (`handled`, `submit`, `default`, `unhandled` or `action` for the last key) |

use std::path::{Path, PathBuf};

use mlua::{Lua, LuaSerdeExt as _};
use mote::extensions::host::{self, Loaded};
use mote::terminal::frontend::composer::{
    Composer, ComposerPresentation, KeyStroke, RouteContext, RouteOutcome,
};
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
    block: Option<bool>,
    label: Option<Value>,
    last: Option<String>,
}

fn case_files() -> Vec<PathBuf> {
    let plugins = Path::new(env!("CARGO_MANIFEST_DIR")).join("plugins");
    let mut files: Vec<PathBuf> = std::fs::read_dir(plugins)
        .expect("plugins directory")
        .map(|entry| entry.expect("directory entry").path().join("cases.lua"))
        .filter(|path| path.is_file())
        .collect();
    files.sort();
    files
}

fn read_cases(path: &Path) -> Vec<Case> {
    let source = std::fs::read_to_string(path).expect("case file");
    let lua = Lua::new();
    let value = lua
        .load(source)
        .set_name(path.display().to_string())
        .eval()
        .unwrap_or_else(|error| panic!("{error}"));
    lua.from_value(value)
        .unwrap_or_else(|error| panic!("{}: {error}", path.display()))
}

/// Load the plugin the way `init.lua` names it, by path.
async fn load(folder: &Path, opts: Option<&Value>) -> Loaded {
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

async fn press(composer: &mut Composer, loaded: &Loaded, key: &str, turn: bool) -> &'static str {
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
async fn run(folder: &Path, case: &Case) -> Vec<String> {
    let loaded = load(folder, case.opts.as_ref()).await;
    let mut composer = Composer::new();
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
        "block",
        want.block.map(|b| json!(b)),
        json!(shown.block_cursor),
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

#[tokio::test]
async fn plugin_cases() {
    let files = case_files();
    assert!(!files.is_empty(), "no plugin ships a case file");
    let mut failures = Vec::new();
    let mut count = 0;
    for file in files {
        let folder = file.parent().expect("plugin folder");
        for case in read_cases(&file) {
            count += 1;
            let wrong = run(folder, &case).await;
            if !wrong.is_empty() {
                failures.push(format!(
                    "{} {:?}\n    {}",
                    folder.file_name().unwrap().to_string_lossy(),
                    case.name,
                    wrong.join("\n    ")
                ));
            }
        }
    }
    println!("{count} cases");
    assert!(
        failures.is_empty(),
        "{} of {count} cases failed:\n{}",
        failures.len(),
        failures.join("\n")
    );
}

#[tokio::test]
async fn vim_walks_prompts_from_the_first_and_last_rows() {
    let folder = Path::new(env!("CARGO_MANIFEST_DIR")).join("plugins/vim");
    let loaded = load(&folder, None).await;
    let mut composer = Composer::new();
    composer.prompts_mut().record("older", 1);
    composer.prompts_mut().record("two\nrows", 2);
    composer.load_draft("draft", 0);

    // Up in Insert mode is Mote's own.
    press(&mut composer, &loaded, "up", false).await;
    assert_eq!(composer.draft(), "two\nrows");
    press(&mut composer, &loaded, "escape", false).await;

    let mut drafts = Vec::new();
    for key in ["k", "j", "j"] {
        press(&mut composer, &loaded, key, false).await;
        drafts.push(composer.draft().to_string());
    }
    // Normal mode: older, newer, then the draft again.
    assert_eq!(drafts, ["older", "two\nrows", "draft"]);
    // The walk left Vim in Normal mode, where `k` is not typed.
    press(&mut composer, &loaded, "up", false).await;
    assert_eq!(composer.draft(), "two\nrows");
}
