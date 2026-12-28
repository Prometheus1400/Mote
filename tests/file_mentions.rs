//! `@` mentions through the composer: the bundled `bundled.mentions` plugin over
//! `mote.fs.search`, with real keys and a temporary directory.

#[path = "support/jsonl.rs"]
mod jsonl;

use std::{
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

use mote::{
    contracts::{
        CancelToken, Event, Limits, Model, ModelAddress, ModelError, ModelResolver, Pending, Reply,
        Request, ResultOf, TurnId,
    },
    extensions::{
        assets::BundledSources,
        host::{self, Loaded},
    },
    headless::{PersistentConfig, PersistentHeadless},
    terminal::frontend::{
        composer::KeyStroke, core::TerminalCore, input::InputEvent, ui::UiBridge,
    },
};
use tempfile::TempDir;

fn write(root: &Path, path: &str, text: &str) {
    let path = root.join(path);
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, text).unwrap();
}

fn project() -> TempDir {
    let dir = tempfile::tempdir().unwrap();
    for file in [
        "README.md",
        "src/main.rs",
        "src/frontend/composer.rs",
        "my notes/a b.md",
        "target/composer.o",
    ] {
        write(dir.path(), file, "file contents");
    }
    write(dir.path(), ".gitignore", "target/\n");
    dir
}

struct Terminal {
    core: TerminalCore,
    bridge: UiBridge,
    loaded: Arc<Loaded>,
    _project: TempDir,
}

impl Terminal {
    async fn new() -> Terminal {
        let specs = BundledSources::embedded_only().specs_for(&["bundled.mentions"]);
        Terminal::with(host::load_with_home(None, specs, None).await.unwrap()).await
    }

    async fn with(loaded: Loaded) -> Terminal {
        let project = project();
        loaded.set_session_directory(project.path().to_path_buf());
        let loaded = Arc::new(loaded);
        let mut core = TerminalCore::new(80, 24);
        let mut bridge = UiBridge::new();
        bridge.sync_host(Some(loaded.clone()), &mut core);
        let mut terminal = Terminal {
            core,
            bridge,
            loaded,
            _project: project,
        };
        terminal.index().await;
        terminal
    }

    /// Finish the walk first, so no assertion depends on how long it takes.
    async fn index(&mut self) {
        if self.loaded.autocomplete_contributors().is_empty() {
            return;
        }
        self.type_text("@").await;
        let deadline = Instant::now() + Duration::from_secs(30);
        while self.rows().is_empty() || self.indexing() {
            assert!(Instant::now() < deadline, "the walk never finished");
            tokio::time::sleep(Duration::from_millis(5)).await;
            self.bridge.refresh_late_suggestions(&mut self.core).await;
        }
        self.core.composer_mut().load_draft("", 0);
    }

    fn indexing(&self) -> bool {
        self.core
            .composer()
            .menu()
            .suggestions
            .iter()
            .any(|s| s.detail.as_deref() == Some("still indexing…"))
    }

    async fn press(&mut self, event: InputEvent) {
        if self
            .bridge
            .route_input(&mut self.core, &event)
            .await
            .is_none()
        {
            self.core.on_input(event);
        }
    }

    async fn type_text(&mut self, text: &str) {
        for ch in text.chars() {
            self.press(InputEvent::Char(ch)).await;
        }
    }

    fn draft(&self) -> &str {
        self.core.composer().draft()
    }

    /// The labels of the open menu.
    fn rows(&self) -> Vec<String> {
        let menu = self.core.composer().menu();
        if !menu.is_open() {
            return Vec::new();
        }
        menu.suggestions.iter().map(|s| s.label.clone()).collect()
    }
}

#[tokio::test]
async fn email_and_paths_outside_are_not_mentions() {
    let mut terminal = Terminal::new().await;
    for text in [
        "me@example.com",
        "a@",
        "@~/",
        "@../",
        "@/etc",
        "plain text",
        "!cat @src",
    ] {
        terminal.core.composer_mut().load_draft("", 0);
        terminal.type_text(text).await;
        assert_eq!(terminal.rows(), Vec::<String>::new(), "{text}");
    }
}

#[tokio::test]
async fn bare_at_lists_the_top_level_without_ignored_files() {
    let mut terminal = Terminal::new().await;
    terminal.type_text("look at @").await;
    assert_eq!(terminal.rows()[..3], ["my notes/", "src/", "README.md"]);
    assert!(!terminal.rows().iter().any(|row| row.starts_with("target")));
}

#[tokio::test]
async fn accept_file_inserts_path_and_space() {
    let mut terminal = Terminal::new().await;
    terminal.type_text("explain @comp").await;
    assert_eq!(terminal.rows(), ["src/frontend/composer.rs"]);
    terminal.press(InputEvent::Tab).await;
    assert_eq!(terminal.draft(), "explain @src/frontend/composer.rs ");
    assert_eq!(terminal.core.composer().cursor(), terminal.draft().len());
    assert!(terminal.rows().is_empty());
    terminal.core.composer_mut().undo();
    assert_eq!(terminal.draft(), "explain @comp");
}

#[tokio::test]
async fn accept_replaces_the_rest_of_the_word() {
    let mut terminal = Terminal::new().await;
    terminal
        .core
        .composer_mut()
        .load_draft("(@compXYZ) and more", 6);
    terminal.type_text("o").await;
    terminal.press(InputEvent::Tab).await;
    assert_eq!(terminal.draft(), "(@src/frontend/composer.rs ) and more");

    terminal
        .core
        .composer_mut()
        .load_draft("é @compXYZ next\nline", 7);
    terminal.type_text("o").await;
    terminal.press(InputEvent::Enter).await;
    assert_eq!(terminal.draft(), "é @src/frontend/composer.rs next\nline");
}

#[tokio::test]
async fn accept_directory_keeps_menu_open() {
    let mut terminal = Terminal::new().await;
    terminal.type_text("@sr").await;
    assert_eq!(terminal.rows()[0], "src/");
    terminal.press(InputEvent::Tab).await;
    assert_eq!(terminal.draft(), "@src/");
    assert_eq!(terminal.rows()[..2], ["src/frontend/", "src/main.rs"]);
    terminal.press(InputEvent::Enter).await;
    assert_eq!(terminal.draft(), "@src/frontend/");
    assert_eq!(terminal.rows(), ["src/frontend/composer.rs"]);
    terminal.press(InputEvent::Enter).await;
    assert_eq!(terminal.draft(), "@src/frontend/composer.rs ");
}

#[tokio::test]
async fn path_with_spaces_is_quoted() {
    let mut terminal = Terminal::new().await;
    terminal.type_text("see @my").await;
    terminal.press(InputEvent::Tab).await;
    assert_eq!(terminal.draft(), "see @\"my notes/\"");
    // The cursor is inside the quotes, so typing narrows the directory.
    assert_eq!(
        terminal.core.composer().cursor(),
        terminal.draft().len() - 1
    );
    assert_eq!(terminal.rows(), ["my notes/a b.md"]);
    terminal.type_text("a b").await;
    assert_eq!(terminal.rows(), ["my notes/a b.md"]);
    terminal.press(InputEvent::Tab).await;
    assert_eq!(terminal.draft(), "see @\"my notes/a b.md\" ");
    assert!(terminal.rows().is_empty());
    terminal.type_text("and @\"a b").await;
    assert_eq!(terminal.rows(), ["my notes/a b.md"]);
}

#[tokio::test]
async fn escape_keeps_the_menu_closed_for_that_word() {
    let mut terminal = Terminal::new().await;
    terminal.type_text("@comp").await;
    terminal.press(InputEvent::Escape).await;
    terminal.type_text("o").await;
    assert_eq!(terminal.draft(), "@compo");
    assert!(terminal.rows().is_empty());
    // Enter now sends the text as typed.
    terminal.type_text("s").await;
    assert!(terminal.rows().is_empty());
    // Tab asks again.
    terminal.press(InputEvent::Tab).await;
    assert_eq!(terminal.rows(), ["src/frontend/composer.rs"]);
    terminal.press(InputEvent::Escape).await;
    // Another word is offered as usual.
    terminal.type_text(" @READ").await;
    assert_eq!(terminal.rows(), ["README.md"]);
}

/// A contributor whose answer changes between calls, as a search does while
/// its walk runs.
const GROWING: &str = r#"return { setup = function()
    local calls = 0
    mote.autocomplete.register_contributor("growing", function(ctx)
        calls = calls + 1
        local out = {}
        for index = calls, 1, -1 do out[#out + 1] = "row" .. index end
        return out
    end)
end }"#;

#[tokio::test]
async fn late_answers_never_reopen_or_move_the_highlight() {
    let loaded = host::load_with_home(None, vec![("growing".into(), GROWING.into())], None)
        .await
        .unwrap();
    let mut composer = mote::terminal::frontend::composer::Composer::new();
    composer.load_draft("x", 1);
    composer.refresh_suggestions(&loaded).await;
    composer.refresh_suggestions(&loaded).await;
    composer.menu_next();
    let highlighted = composer.menu().selected_label();
    assert_eq!(highlighted.as_deref(), Some("row1"));
    composer.refresh_late_suggestions(&loaded, None).await;
    assert_eq!(composer.menu().suggestions.len(), 3);
    assert_eq!(composer.menu().selected_label(), highlighted);

    composer
        .route_key(
            &loaded,
            &KeyStroke::named("escape", None),
            &Default::default(),
        )
        .await;
    assert!(!composer.menu().is_open());
    assert!(
        composer
            .refresh_late_suggestions(&loaded, None)
            .await
            .is_none()
    );
    assert!(!composer.menu().is_open());

    composer.load_draft("x", 1);
    composer.refresh_suggestions(&loaded).await;
    composer.load_draft("xy", 2);
    assert!(
        composer
            .refresh_late_suggestions(&loaded, None)
            .await
            .is_none(),
        "the draft moved on"
    );
}

#[tokio::test]
async fn a_disabled_plugin_leaves_at_as_plain_text() {
    let dir = tempfile::tempdir().unwrap();
    write(
        dir.path(),
        "init.lua",
        "return { { name = 'bundled.mentions', enabled = false } }",
    );
    let specs = BundledSources::embedded_only().specs_for(&["bundled.mentions"]);
    let loaded = host::load_with_home(Some(&dir.path().join("init.lua")), specs, None)
        .await
        .unwrap();
    let mut terminal = Terminal::with(loaded).await;
    terminal.type_text("@src").await;
    assert!(terminal.rows().is_empty());
}

#[tokio::test]
async fn vim_insert_mode_accepts_a_mention() {
    let dir = tempfile::tempdir().unwrap();
    let vim = Path::new(env!("CARGO_MANIFEST_DIR")).join("plugins/vim/init.lua");
    write(
        dir.path(),
        "init.lua",
        &format!("return {{ {{ {:?} }} }}", vim.to_str().unwrap()),
    );
    let specs = BundledSources::embedded_only().specs_for(&["bundled.mentions"]);
    let loaded = host::load_with_home(Some(&dir.path().join("init.lua")), specs, None)
        .await
        .unwrap();
    assert!(loaded.selected_editor().is_some());
    let mut terminal = Terminal::with(loaded).await;
    // Vim keeps its Normal mode across drafts, so start from Insert.
    terminal.type_text("@comp").await;
    assert_eq!(terminal.rows(), ["src/frontend/composer.rs"]);
    terminal.press(InputEvent::Enter).await;
    assert_eq!(terminal.draft(), "@src/frontend/composer.rs ");
}

// ---------------------------------------------------------------------------
// What the model receives.
// ---------------------------------------------------------------------------

#[derive(Default)]
struct Capture(Mutex<Vec<Request>>);

impl Model for Capture {
    fn attempt(
        &self,
        req: Arc<Request>,
        _cancel: CancelToken,
        _emit: Arc<dyn Fn(mote::contracts::Preview) + Send + Sync>,
    ) -> Pending<'_, Result<Reply, ModelError>> {
        self.0.lock().unwrap().push((*req).clone());
        Box::pin(async {
            Ok(Reply {
                sources: Vec::new(),
                effort: None,
                replay: None,
                usage: None,
                metadata: None,
                text: "done".to_string(),
                calls: Vec::new(),
            })
        })
    }
}

struct Resolver;

impl ModelResolver for Resolver {
    fn resolve(&self, _alias: Option<&str>) -> ResultOf<ModelAddress> {
        Ok(ModelAddress {
            model: "scripted".to_string(),
            connection: "scripted".to_string(),
        })
    }
}

#[tokio::test]
async fn mention_reaches_the_model_as_literal_text() {
    let project = project();
    let store = tempfile::tempdir().unwrap();
    let home = tempfile::tempdir().unwrap();
    let model = Arc::new(Capture::default());
    let headless = Arc::new(PersistentHeadless::new(PersistentConfig {
        init: Some(jsonl::init(store.path(), None)),
        home: Some(PathBuf::from(home.path())),
        store_root: store.path().to_path_buf(),
        directory: project.path().to_path_buf(),
        route: Some(mote::headless::PreparedRoute {
            model: model.clone() as Arc<dyn Model>,
            resolver: Arc::new(Resolver) as Arc<dyn ModelResolver>,
            limits: Limits {
                window: 100_000,
                reserve: 1_000,
                framing: 100,
            },
        }),
        model_alias: None,
        observe: Arc::new(|_: TurnId, _: Event| {}),
    }));
    headless.start().await.unwrap();
    let prompt = "explain @src/main.rs and @\"my notes/a b.md\"";
    headless.turn(prompt.to_string()).await.unwrap();
    let request = format!("{:?}", model.0.lock().unwrap()[0].input);
    assert!(
        request.contains(&format!("{prompt:?}")[1..format!("{prompt:?}").len() - 1]),
        "{request}"
    );
    assert!(!request.contains("file contents"), "{request}");
    assert!(request.contains("Leave out the @"), "{request}");

    // The open session's directory is the one searched.
    let host = headless.ui_host().unwrap();
    let mut terminal_core = TerminalCore::new(80, 24);
    let mut bridge = UiBridge::new();
    bridge.sync_host(Some(host), &mut terminal_core);
    let deadline = Instant::now() + Duration::from_secs(30);
    bridge
        .route_input(&mut terminal_core, &InputEvent::Char('@'))
        .await;
    while terminal_core.composer().menu().suggestions.is_empty() {
        assert!(Instant::now() < deadline);
        tokio::time::sleep(Duration::from_millis(5)).await;
        bridge.refresh_late_suggestions(&mut terminal_core).await;
    }
    assert!(
        terminal_core
            .composer()
            .menu()
            .suggestions
            .iter()
            .any(|s| s.label == "src/")
    );
    headless.shutdown().await;
}
