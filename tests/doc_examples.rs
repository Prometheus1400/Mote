//! The Lua and JSON examples of the manual, the READMEs and the comments in
//! `types/mote.lua` load as they are written there.
//!
//! What a Lua block is follows from how it starts:
//!
//! | Starts with | Is |
//! | --- | --- |
//! | `-- some/file.lua` | that file, loaded as a plugin if it has a `setup` |
//! | `{` | one entry of the plugin list |
//! | `name =` | options of the README's plugin |
//! | anything with a `return {` line | a whole `init.lua` |
//! | anything else | code that `init.lua` runs, along with every entry of that README |
//!
//! Loading shows that an example parses, names things that exist and passes
//! the checks a plugin makes on its options. It does not run the functions in
//! it, and an option a plugin does not check can be wrong unnoticed. The names
//! and types inside functions are checked by `.github/book/check_examples.py`.
//!
//! The guide to writing extensions has its own test, `writing_extensions.rs`.

use std::path::{Path, PathBuf};

use mote::providers::endpoints::Endpoints;
use mote::tools::mcp::config;
use serde_json::Value;

use crate::plugin_session::{Session, Store};

const REPOSITORY: &str = "\"Prometheus1400/Mote\"";

fn root() -> &'static Path {
    Path::new(env!("CARGO_MANIFEST_DIR"))
}

/// The plugins of this repository: the folder of each, and its name.
fn plugins() -> Vec<(String, String)> {
    let manifest = std::fs::read_to_string(root().join("mote-plugins.json")).unwrap();
    let manifest: Value = serde_json::from_str(&manifest).unwrap();
    let list = manifest["plugins"].as_object().unwrap();
    list.iter()
        .map(|(name, plugin)| (plugin["path"].as_str().unwrap().to_string(), name.clone()))
        .collect()
}

/// The documents whose examples are checked here.
fn documents() -> Vec<PathBuf> {
    let mut found: Vec<PathBuf> = ["README.md", "plugins/README.md", "bundled/README.md"]
        .into_iter()
        .map(PathBuf::from)
        .collect();
    let folders = plugins().into_iter();
    found.extend(folders.map(|(folder, _)| Path::new(&folder).join("README.md")));
    let manual = std::fs::read_dir(root().join("docs/book")).unwrap();
    let chapters = manual.map(|entry| entry.unwrap().file_name());
    // The extension guide in docs/book has its own test, writing_extensions.rs.
    let chapters = chapters
        .filter(|name| name != "writing-extensions.md")
        .filter(|name| Path::new(name).extension() == Some("md".as_ref()));
    found.extend(chapters.map(|name| Path::new("docs/book").join(name)));
    found
}

struct Block {
    /// The line of its opening fence.
    line: usize,
    text: String,
}

/// The fenced blocks of `document` in `language`.
fn blocks(document: &str, language: &str) -> Vec<Block> {
    let mut found = Vec::new();
    let mut lines = document.lines().enumerate();
    while let Some((number, line)) = lines.next() {
        let Some(info) = line.trim_start().strip_prefix("```") else {
            continue;
        };
        let inside = lines.by_ref().map(|(_, line)| line);
        let text: Vec<_> = inside
            .take_while(|line| line.trim_start() != "```")
            .collect();
        if info == language {
            found.push(Block {
                line: number + 1,
                text: text.join("\n"),
            });
        }
    }
    found
}

/// What one session loads besides the code of its README.
#[derive(Default)]
struct Load {
    line: usize,
    /// Run before the plugin list.
    top: String,
    /// Entries of the user's own.
    entries: String,
    /// Entries of this repository.
    plugins: String,
}

#[derive(Default)]
struct Examples {
    files: Vec<(String, String)>,
    code: Vec<String>,
    loads: Vec<Load>,
}

fn file_name(block: &str) -> Option<&str> {
    let first = block.lines().next()?.strip_prefix("-- ")?;
    let name = first.split([',', ' ']).next()?;
    name.ends_with(".lua").then_some(name)
}

fn starts_with_a_field(block: &str) -> bool {
    let Some((name, _)) = block.split_once(" = ") else {
        return false;
    };
    !name.is_empty() && name.chars().all(|c| c.is_ascii_lowercase() || c == '_')
}

/// `plugin` is the one whose README this is.
fn sort(document: &str, plugin: Option<&str>) -> Examples {
    let checkout = format!("dir = {:?}", env!("CARGO_MANIFEST_DIR"));
    let mut found = Examples::default();
    for block in blocks(document, "lua") {
        let text = block.text.trim().trim_end_matches(',');
        let mut load = Load {
            line: block.line,
            top: String::new(),
            entries: String::new(),
            plugins: String::new(),
        };
        if let Some(name) = file_name(text) {
            found.files.push((name.to_string(), text.to_string()));
            if !text.contains("setup = ") {
                continue;
            }
            load.entries = format!("\"./{name}\",");
        } else if text.starts_with('{') && text.contains(REPOSITORY) {
            load.entries = format!("{}\n,", text.replace(REPOSITORY, &checkout));
        } else if text.starts_with('{') {
            // A comment on the last line must not take what follows.
            load.plugins = format!("{text}\n");
        } else if starts_with_a_field(text) {
            let plugin = plugin.expect("options outside the README of a plugin");
            load.plugins = format!("{{ {plugin:?}, opts = {{\n{text}\n}} }}");
        } else if let Some((top, list)) = format!("\n{text}").split_once("\nreturn {") {
            load.top = top.to_string();
            let list = list.strip_suffix('}').expect("the list is closed");
            load.entries = list.replace(REPOSITORY, &checkout);
        } else {
            found.code.push(text.to_string());
            continue;
        }
        found.loads.push(load);
    }
    found
}

/// Open a session with each example. It fails on any diagnostic.
async fn load(path: &Path, examples: Examples) {
    let code = examples.code.join("\n");
    let mut loads = examples.loads;
    if loads.is_empty() && !code.is_empty() {
        loads.push(Load {
            line: 0,
            top: String::new(),
            entries: String::new(),
            plugins: String::new(),
        });
    }
    for load in loads {
        // Shown when the test fails.
        println!("loading {}:{}", path.display(), load.line);
        // A later entry may use what the code defines.
        let top = format!("{code}\n{}", load.top);
        Session::open_on(
            Store::usual(),
            &top,
            &load.entries,
            &load.plugins,
            "",
            |root, headless| {
                for (name, text) in &examples.files {
                    write(&root.join(name), text);
                }
                // Modules that the plugin guide loads and does not show.
                for name in ["plain.lua", "loud.lua"] {
                    write(&root.join("my-looks").join(name), "return function() end");
                }
                headless
            },
        )
        .await;
    }
}

fn write(path: &Path, text: &str) {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, text).unwrap();
}

#[tokio::test]
async fn the_lua_examples_of_the_readmes_load() {
    let plugins = plugins();
    for path in documents() {
        let document = std::fs::read_to_string(root().join(&path)).unwrap();
        let plugin = plugins
            .iter()
            .find(|(folder, _)| path.parent() == Some(Path::new(folder)))
            .map(|(_, name)| name.as_str());
        load(&path, sort(&document, plugin)).await;
    }
}

/// Each is a whole `init.lua`, or a file, of its own.
#[tokio::test]
async fn the_examples_of_the_api_reference_load() {
    let path = Path::new("types/mote.lua");
    let source = std::fs::read_to_string(root().join(path)).unwrap();
    // Every line stays where it is, so that a failure names the right one.
    let comments: Vec<_> = source
        .lines()
        .map(|line| line.strip_prefix("---").unwrap_or_default())
        .collect();
    let examples = blocks(&comments.join("\n"), "lua");
    assert!(!examples.is_empty(), "no examples were found");
    for example in examples {
        let mut found = sort(&format!("```lua\n{}\n```", example.text), None);
        if found.loads.is_empty() {
            found.loads.push(Load::default());
        }
        for load in &mut found.loads {
            load.line = example.line;
        }
        load(path, found).await;
    }
}

#[test]
fn every_plugin_readme_shows_how_to_install_it() {
    for (folder, name) in plugins() {
        let path = root().join(&folder).join("README.md");
        let document = std::fs::read_to_string(&path).unwrap();
        let installs = blocks(&document, "lua").iter().any(|block| {
            block.text.contains(REPOSITORY) && block.text.contains(&format!("\"{name}\""))
        });
        assert!(installs, "{folder}/README.md does not install {name}");
    }
}

#[test]
fn the_json_examples_of_the_readmes_are_accepted() {
    let (mut connections, mut servers) = (0, 0);
    for path in documents() {
        let document = std::fs::read_to_string(root().join(&path)).unwrap();
        for block in blocks(&document, "json") {
            let at = format!("{}:{}", path.display(), block.line);
            // The requests of the JSON protocol, one on each line.
            if block.text.starts_with("{\"id\"") {
                for line in block.text.lines() {
                    if let Err(error) = serde_json::from_str::<Value>(line) {
                        panic!("{at}: {error}");
                    }
                }
                continue;
            }
            let value: Value =
                serde_json::from_str(&block.text).unwrap_or_else(|error| panic!("{at}: {error}"));
            if value.get("mcpServers").is_some() {
                servers += 1;
                accept_servers(&at, &block.text);
            } else {
                connections += 1;
                if let Err(error) = Endpoints::parse(&block.text) {
                    panic!("{at}: {error:#}");
                }
            }
        }
    }
    assert!(connections > 0 && servers > 0, "no examples were found");
}

fn accept_servers(at: &str, text: &str) {
    let folder = tempfile::tempdir().unwrap();
    let file = folder.path().join("mcp.json");
    std::fs::write(&file, text).unwrap();
    let found = config::read(&file, folder.path());
    assert!(found.problems.is_empty(), "{at}: {:?}", found.problems);
    assert!(!found.servers.is_empty(), "{at} declares no server");
    for server in found.servers.values() {
        let resolved = config::resolve(server, folder.path(), &|_| Some("set".into()));
        if let Err(error) = resolved {
            panic!("{at}: {error:#}");
        }
    }
}
