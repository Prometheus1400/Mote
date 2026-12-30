//! The `mcp.json` files: which servers they declare and how an entry
//! becomes a [`McpServerConfig`].
//!
//! Both files use the `mcpServers` object that other MCP clients use, so an
//! entry can be copied between them. Fields Mote does not know are ignored
//! for that reason.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use anyhow::Context as _;
use serde::Deserialize;
use serde_json::Value;

use super::{Exposure, McpServerConfig, McpTransport, OAuthSettings, Secret, Secrets};

/// The user's file, in the Mote configuration directory.
pub const USER_FILE: &str = "mcp.json";
/// The file a project ships.
pub const PROJECT_FILE: &str = ".mcp.json";

/// Where a server was declared.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Source {
    User(PathBuf),
    /// Anyone who can change the project can change this file, so its
    /// servers start only once the user has approved them.
    Project(PathBuf),
    /// `--mcp`.
    Flag,
}

impl std::fmt::Display for Source {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Source::User(path) | Source::Project(path) => write!(f, "{}", path.display()),
            Source::Flag => f.write_str("--mcp"),
        }
    }
}

/// One entry of a file, as written.
#[derive(Clone, Debug, PartialEq)]
pub struct Declared {
    pub name: String,
    pub source: Source,
    pub entry: Value,
}

/// What the files declare. A later file replaces an earlier entry of the
/// same name.
#[derive(Debug, Default)]
pub struct Declarations {
    pub servers: BTreeMap<String, Declared>,
    /// Files that could not be read or parsed.
    pub problems: Vec<String>,
}

/// The user's file, then each `.mcp.json` from the root of the repository
/// down to `directory`. Outside a repository only `directory` is looked at.
pub fn read(user_file: &Path, directory: &Path) -> Declarations {
    let mut found = Declarations::default();
    add_file(&mut found, user_file, Source::User);
    for folder in project_folders(directory) {
        add_file(&mut found, &folder.join(PROJECT_FILE), Source::Project);
    }
    found
}

fn project_folders(directory: &Path) -> Vec<&Path> {
    let mut folders = Vec::new();
    for folder in directory.ancestors() {
        folders.push(folder);
        if folder.join(".git").exists() {
            folders.reverse();
            return folders;
        }
    }
    vec![directory]
}

fn add_file(found: &mut Declarations, path: &Path, source: fn(PathBuf) -> Source) {
    #[derive(Deserialize)]
    struct File {
        #[serde(rename = "mcpServers", default)]
        servers: serde_json::Map<String, Value>,
    }
    let text = match std::fs::read_to_string(path) {
        Ok(text) => text,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return,
        Err(error) => {
            found
                .problems
                .push(format!("cannot read {}: {error}", path.display()));
            return;
        }
    };
    let file: File = match serde_json::from_str(&text) {
        Ok(file) => file,
        Err(error) => {
            found
                .problems
                .push(format!("cannot read {}: {error}", path.display()));
            return;
        }
    };
    for (name, entry) in file.servers {
        let declared = Declared {
            name: name.clone(),
            source: source(path.to_path_buf()),
            entry,
        };
        found.servers.insert(name, declared);
    }
}

#[derive(Deserialize)]
struct Entry {
    r#type: Option<String>,
    command: Option<String>,
    #[serde(default)]
    args: Vec<String>,
    #[serde(default)]
    env: BTreeMap<String, String>,
    cwd: Option<String>,
    url: Option<String>,
    #[serde(default)]
    headers: BTreeMap<String, String>,
    #[serde(default)]
    oauth: OAuthEntry,
    exposure: Option<String>,
    description: Option<String>,
}

#[derive(Default, Deserialize)]
#[serde(rename_all = "camelCase")]
struct OAuthEntry {
    client_id: Option<String>,
    client_secret: Option<String>,
    callback_port: Option<u16>,
    /// Separated by spaces.
    scope: Option<String>,
}

/// Whether the entry says `"enabled": false`.
pub fn disabled_in_file(entry: &Value) -> bool {
    entry.get("enabled") == Some(&Value::Bool(false))
}

/// A server name becomes part of each of its tool names.
pub fn check_name(name: &str) -> anyhow::Result<()> {
    let plain = name
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_');
    if name.is_empty() || !plain || name.contains("__") || name.ends_with('_') {
        anyhow::bail!(
            "mcp server name {name:?} may hold letters, digits, '-' and '_', \
             without \"__\" and not ending in '_'"
        );
    }
    Ok(())
}

/// The connection an entry describes, with `${NAME}` and `${NAME:-default}`
/// replaced from `env`. A relative `cwd` starts at `directory`.
pub fn resolve(
    declared: &Declared,
    directory: &Path,
    env: &dyn Fn(&str) -> Option<String>,
) -> anyhow::Result<McpServerConfig> {
    check_name(&declared.name)?;
    let entry: Entry =
        serde_json::from_value(declared.entry.clone()).context("invalid server entry")?;
    let expand = |text: &str| expand(text, env);
    let expand_values = |values: &BTreeMap<String, String>| {
        values
            .iter()
            .map(|(key, value)| Ok((key.clone(), expand(value)?)))
            .collect::<anyhow::Result<BTreeMap<_, _>>>()
            .map(Secrets)
    };
    let http = match entry.r#type.as_deref() {
        None => entry.url.is_some(),
        Some("stdio") => false,
        Some("http" | "streamable-http") => true,
        Some("sse") => anyhow::bail!("the SSE transport is not supported; use streamable HTTP"),
        Some(other) => anyhow::bail!("unknown server type {other:?}"),
    };
    if entry.command.is_some() && entry.url.is_some() {
        anyhow::bail!("an entry has either \"command\" or \"url\", not both");
    }
    let exposure = match entry.exposure.as_deref() {
        None | Some("codemode") => Exposure::CodeMode,
        Some("direct") => Exposure::Direct,
        Some(other) => {
            anyhow::bail!("unknown exposure {other:?}; use \"codemode\" or \"direct\"")
        }
    };
    let transport = if http {
        let url = entry.url.context("an HTTP server needs \"url\"")?;
        let oauth = entry.oauth;
        McpTransport::Http {
            url: expand(&url)?,
            headers: expand_values(&entry.headers)?,
            oauth: OAuthSettings {
                client_id: oauth.client_id.as_deref().map(expand).transpose()?,
                client_secret: oauth
                    .client_secret
                    .as_deref()
                    .map(expand)
                    .transpose()?
                    .map(Secret),
                callback_port: oauth.callback_port,
                scopes: oauth
                    .scope
                    .iter()
                    .flat_map(|scope| scope.split_whitespace())
                    .map(str::to_string)
                    .collect(),
            },
        }
    } else {
        let command = entry.command.context("a local server needs \"command\"")?;
        let cwd = match &entry.cwd {
            Some(cwd) => directory.join(expand(cwd)?),
            None => directory.to_path_buf(),
        };
        McpTransport::Stdio {
            command: expand(&command)?,
            args: entry
                .args
                .iter()
                .map(|arg| expand(arg))
                .collect::<anyhow::Result<_>>()?,
            env: expand_values(&entry.env)?,
            cwd: Some(cwd),
        }
    };
    Ok(McpServerConfig {
        name: declared.name.clone(),
        transport,
        exposure,
        description: entry
            .description
            .filter(|description| !description.trim().is_empty()),
    })
}

fn expand(text: &str, env: &dyn Fn(&str) -> Option<String>) -> anyhow::Result<String> {
    let mut result = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(start) = rest.find("${") {
        let Some(length) = rest[start..].find('}') else {
            break;
        };
        let inside = &rest[start + 2..start + length];
        let (name, default) = match inside.split_once(":-") {
            Some((name, default)) => (name, Some(default)),
            None => (inside, None),
        };
        result.push_str(&rest[..start]);
        match env(name).filter(|value| !value.is_empty()) {
            Some(value) => result.push_str(&value),
            None => result.push_str(
                default.with_context(|| format!("environment variable {name} is not set"))?,
            ),
        }
        rest = &rest[start + length + 1..];
    }
    result.push_str(rest);
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn declared(entry: Value) -> Declared {
        Declared {
            name: "docs".into(),
            source: Source::Flag,
            entry,
        }
    }

    fn env(name: &str) -> Option<String> {
        (name == "TOKEN").then(|| "t0ken".to_string())
    }

    #[test]
    fn variables_are_replaced_and_secrets_stay_out_of_debug_output() {
        let config = resolve(
            &declared(json!({
                "url": "https://example.com/${REGION:-eu}/mcp",
                "headers": {"Authorization": "Bearer ${TOKEN}"},
            })),
            Path::new("/work"),
            &env,
        )
        .unwrap();
        let McpTransport::Http { url, headers, .. } = &config.transport else {
            panic!("not http: {config:?}");
        };
        assert_eq!(url, "https://example.com/eu/mcp");
        assert_eq!(headers.0["Authorization"], "Bearer t0ken");
        assert!(!format!("{config:?}").contains("t0ken"));
    }

    #[test]
    fn a_local_server_runs_in_the_session_directory() {
        let config = resolve(
            &declared(json!({"command": "server", "args": ["${TOKEN}"], "cwd": "tools"})),
            Path::new("/work"),
            &env,
        )
        .unwrap();
        let McpTransport::Stdio { args, cwd, .. } = config.transport else {
            panic!("not stdio");
        };
        assert_eq!(args, ["t0ken"]);
        assert_eq!(cwd, Some(PathBuf::from("/work/tools")));
    }

    #[test]
    fn exposure_and_description_are_read() {
        let resolve = |entry| resolve(&declared(entry), Path::new("/work"), &env);
        let plain = resolve(json!({"command": "a"})).unwrap();
        assert_eq!(
            (plain.exposure, plain.description),
            (Exposure::CodeMode, None)
        );
        let set =
            resolve(json!({"command": "a", "exposure": "direct", "description": "Docs."})).unwrap();
        assert_eq!(set.exposure, Exposure::Direct);
        assert_eq!(set.description.as_deref(), Some("Docs."));
        let error = resolve(json!({"command": "a", "exposure": "hidden"})).unwrap_err();
        assert!(
            format!("{error:#}").contains("unknown exposure"),
            "{error:#}"
        );
    }

    #[test]
    fn invalid_entries_say_why() {
        for (entry, want) in [
            (json!({}), "needs \"command\""),
            (json!({"type": "sse", "url": "x"}), "SSE"),
            (json!({"command": "a", "url": "b"}), "not both"),
            (json!({"command": "${MISSING}"}), "MISSING is not set"),
        ] {
            let error = resolve(&declared(entry), Path::new("/work"), &env).unwrap_err();
            assert!(format!("{error:#}").contains(want), "{error:#}");
        }
        assert!(check_name("a__b").is_err());
        assert!(check_name("a b").is_err());
    }

    #[test]
    fn nearer_project_files_win_within_the_repository() {
        let root = tempfile::tempdir().unwrap();
        let outside = root.path().join(PROJECT_FILE);
        let repo = root.path().join("repo");
        let inner = repo.join("inner");
        std::fs::create_dir_all(repo.join(".git")).unwrap();
        std::fs::create_dir_all(&inner).unwrap();
        std::fs::write(&outside, r#"{"mcpServers":{"outside":{"command":"x"}}}"#).unwrap();
        std::fs::write(
            repo.join(PROJECT_FILE),
            r#"{"mcpServers":{"a":{"command":"root"},"b":{"command":"root"}}}"#,
        )
        .unwrap();
        std::fs::write(
            inner.join(PROJECT_FILE),
            r#"{"mcpServers":{"a":{"command":"inner"}}}"#,
        )
        .unwrap();
        let found = read(&root.path().join("none.json"), &inner);
        assert!(found.problems.is_empty(), "{:?}", found.problems);
        assert_eq!(found.servers.keys().collect::<Vec<_>>(), ["a", "b"]);
        assert_eq!(found.servers["a"].entry, json!({"command": "inner"}));
    }
}
