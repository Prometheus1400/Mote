//! Offline proof that the public SQLite store example persists sessions through
//! Mote's production CLI and its exported Lua 5.4 ABI, backed by native SQLite3.

use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};

use serde_json::{Value, json};
use tempfile::TempDir;

#[path = "support/fixture_provider.rs"]
mod fixture_provider;
use fixture_provider::{FixtureProvider, SELECT};

fn compile_native_module(dir: &Path) {
    let source = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests")
        .join("sqlite_native")
        .join("lsqlite3.c");
    let output = dir.join("lsqlite3.so");

    let mut cc = Command::new("cc");
    cc.arg("-fPIC");
    if cfg!(target_os = "macos") {
        cc.arg("-bundle").arg("-undefined").arg("dynamic_lookup");
    } else {
        cc.arg("-shared");
    }
    let result = cc
        .arg("-o")
        .arg(&output)
        .arg(&source)
        .arg("-lsqlite3")
        .output()
        .unwrap_or_else(|error| panic!("invoke C compiler for {}: {error}", source.display()));
    assert!(
        result.status.success(),
        "compiling {} failed (SQLite3 development headers/library and a C compiler are required)\nstdout:\n{}\nstderr:\n{}",
        source.display(),
        String::from_utf8_lossy(&result.stdout),
        String::from_utf8_lossy(&result.stderr)
    );
}

fn lua_quote(text: &str) -> String {
    let mut quoted = String::from("\"");
    for ch in text.chars() {
        match ch {
            '\\' | '"' => {
                quoted.push('\\');
                quoted.push(ch);
            }
            '\n' => quoted.push_str("\\n"),
            '\r' => quoted.push_str("\\r"),
            _ => quoted.push(ch),
        }
    }
    quoted.push('"');
    quoted
}

struct TestEnv {
    root: TempDir,
    work: PathBuf,
    override_dir: PathBuf,
    store_root: PathBuf,
    home: PathBuf,
    config_home: PathBuf,
    data_home: PathBuf,
    cache_home: PathBuf,
    init: PathBuf,
    marker: PathBuf,
    db: PathBuf,
    provider: FixtureProvider,
}

impl TestEnv {
    fn new() -> Self {
        let root = TempDir::new().unwrap();
        let work = root.path().join("work");
        let override_dir = root.path().join("override");
        let store_root = root.path().join("unused-jsonl-root");
        let home = root.path().join("home");
        let config_home = root.path().join("config-home");
        let data_home = root.path().join("data-home");
        let cache_home = root.path().join("cache-home");
        let module_dir = root.path().join("modules");
        for dir in [
            &work,
            &override_dir,
            &store_root,
            &home,
            &config_home,
            &data_home,
            &cache_home,
            &module_dir,
        ] {
            std::fs::create_dir_all(dir).unwrap();
        }
        let work = std::fs::canonicalize(work).unwrap();
        let override_dir = std::fs::canonicalize(override_dir).unwrap();
        compile_native_module(&module_dir);

        let db = root.path().join("sessions.sqlite3");
        let marker = root.path().join("marker.json");
        let init = root.path().join("init.lua");
        let example_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("examples")
            .join("sqlite-store");
        let example_path = format!("{}/?.lua", example_dir.display());
        let module_path = format!("{}/?.so", module_dir.display());

        let template = r#"
package.path = __EXAMPLE_PATH__
package.cpath = __MODULE_PATH__

local sqlite_store = require("sqlite-store")

local function write_marker(path, value)
	local file, err = io.open(path, "w")
	if not file then
		error("cannot open marker " .. tostring(path) .. ": " .. tostring(err))
	end
	local ok, encoded = pcall(mote.json.encode, value)
	if not ok then
		file:close()
		error("cannot encode marker: " .. tostring(encoded))
	end
	file:write(encoded)
	file:close()
end

local function attempt(results, name, body)
	local ok, value = pcall(body)
	if ok then
		results[name] = { ok = true, value = value }
	else
		results[name] = { ok = false, error = tostring(value) }
	end
end

return {
	{
		name = "sqlite-store-example",
		opts = { path = __DB__, marker = __MARKER__ },
		setup = function(opts)
			sqlite_store.install(mote, opts)

			mote.commands.register("note", function(call)
				local pos = mote.history.record_extension(call.arguments[1], { text = call.arguments[2] })
				write_marker(opts.marker, { pos = pos })
			end)

			mote.commands.register("history", function(call)
				local records = mote.history.read(tonumber(call.arguments[1]), tonumber(call.arguments[2]))
				write_marker(opts.marker, { records = records })
			end)

			mote.commands.register("seed-boundary", function(call)
				local seeded = sqlite_store.create(mote, { path = opts.path })
				seeded.create("boundary-src", call.arguments[1])
				seeded.append({ pos = 1, entry = { kind = "user", text = "boundary question" } })
				seeded.append({
					pos = 2,
					entry = {
						kind = "assistant",
						reply = { text = "calling", calls = { { id = "c1", name = "read", args = "{}" } } },
					},
				})
				seeded.append({
					pos = 3,
					entry = { kind = "tool", outcome = { id = "c1", status = "succeeded", content = "ok" } },
				})
				seeded.append({
					pos = 4,
					entry = { kind = "assistant", reply = { text = "answer", calls = {} } },
				})
				write_marker(opts.marker, { seeded = true })
			end)

			mote.commands.register("probe", function(call)
				local probe = sqlite_store.create(mote, { path = opts.path .. ".probe" })
				local work = call.arguments[1]
				local override = call.arguments[2]
				local results = {}

				attempt(results, "append_without_open", function()
					return probe.append({ pos = 1, entry = { kind = "user", text = "x" } })
				end)
				attempt(results, "create_empty_id", function()
					return probe.create("", work)
				end)
				attempt(results, "create_dotdot", function()
					return probe.create("..", work)
				end)
				attempt(results, "create_slash", function()
					return probe.create("a/b", work)
				end)
				attempt(results, "create_backslash", function()
					return probe.create("a\\b", work)
				end)
				attempt(results, "create_empty_dir", function()
					return probe.create("valid-id", "")
				end)
				attempt(results, "open_unknown", function()
					return probe.open("missing")
				end)

				attempt(results, "create_zeta", function()
					return probe.create("zeta", work)
				end)
				attempt(results, "create_alpha", function()
					return probe.create("alpha", work)
				end)
				attempt(results, "create_duplicate", function()
					return probe.create("alpha", work)
				end)
				attempt(results, "list_initial", function()
					return probe.list()
				end)

				attempt(results, "create_order", function()
					return probe.create("order-sess", work)
				end)
				attempt(results, "append_pos1", function()
					return probe.append({
						pos = 1,
						entry = {
							kind = "user",
							text = "hello ' \" ; DROP TABLE mote_records; --",
						},
					})
				end)
				attempt(results, "append_duplicate", function()
					return probe.append({
						pos = 1,
						entry = { kind = "user", text = "duplicate" },
					})
				end)
				attempt(results, "append_gap", function()
					return probe.append({
						pos = 3,
						entry = { kind = "user", text = "gap" },
					})
				end)
				attempt(results, "append_pos2", function()
					return probe.append({
						pos = 2,
						entry = {
							kind = "assistant",
							reply = { text = "answer", calls = {} },
						},
					})
				end)
				attempt(results, "append_pos3", function()
					return probe.append({
						pos = 3,
						entry = {
							kind = "tool",
							outcome = { id = "call-1", status = "success", content = "tool result" },
							children = {
								{ id = "child-1", name = "read", parent = "call-1", status = "success" },
							},
						},
					})
				end)
				attempt(results, "append_pos4", function()
					return probe.append({
						pos = 4,
						entry = {
							kind = "extension",
							owner = "probe",
							entry_kind = "opaque-context",
							payload = {
								text = "quoted ' \" ; DROP TABLE mote_records; --",
								nested = { value = 7, label = "snowman ☃" },
								items = { "a", "b" },
							},
						},
					})
				end)
				attempt(results, "read_partial", function()
					return probe.read("order-sess", 1, 2)
				end)
				attempt(results, "read_tail", function()
					return probe.read("order-sess", 3, 4)
				end)
				attempt(results, "read_all", function()
					return probe.read("order-sess", 1, 10)
				end)
				attempt(results, "read_bad_first", function()
					return probe.read("order-sess", 0, 1)
				end)
				attempt(results, "read_bad_order", function()
					return probe.read("order-sess", 3, 2)
				end)
				attempt(results, "read_unknown", function()
					return probe.read("missing", 1, 1)
				end)

				attempt(results, "create_target", function()
					return probe.create("target-sess", work)
				end)
				attempt(results, "open_alpha", function()
					return probe.open("alpha")
				end)
				attempt(results, "append_after_open", function()
					return probe.append({
						pos = 1,
						entry = { kind = "user", text = "alpha first" },
					})
				end)
				attempt(results, "read_alpha", function()
					return probe.read("alpha", 1, 1)
				end)

				attempt(results, "create_branch", function()
					return probe.create("branch-src", work)
				end)
				attempt(results, "branch1", function()
					return probe.append({
						pos = 1,
						entry = { kind = "user", text = "question" },
					})
				end)
				attempt(results, "branch2", function()
					return probe.append({
						pos = 2,
						entry = {
							kind = "assistant",
							reply = {
								text = "calling",
								calls = { { id = "call-1", name = "read", args = "{}" } },
							},
						},
					})
				end)
				attempt(results, "fork_splits", function()
					return probe.fork({ parent = "branch-src", through = 2 })
				end)
				attempt(results, "branch3", function()
					return probe.append({
						pos = 3,
						entry = {
							kind = "tool",
							outcome = { id = "call-1", status = "success", content = "result" },
						},
					})
				end)
				attempt(results, "branch4", function()
					return probe.append({
						pos = 4,
						entry = {
							kind = "extension",
							owner = "probe",
							entry_kind = "opaque-context",
							payload = {
								text = "quoted ' \" ; DROP TABLE mote_records; --",
								nested = { value = 7, label = "snowman ☃" },
								items = { "a", "b" },
							},
						},
					})
				end)
				attempt(results, "fork_incomplete", function()
					return probe.fork({ parent = "branch-src", through = 1 })
				end)
				attempt(results, "fork_unconfirmed", function()
					return probe.fork({ parent = "branch-src", through = 5 })
				end)
				attempt(results, "fork_default", function()
					return probe.fork({ parent = "branch-src", through = 3 })
				end)
				attempt(results, "append_after_fork", function()
					return probe.append({
						pos = 5,
						entry = {
							kind = "extension",
							owner = "probe",
							entry_kind = "after-fork",
							payload = { ok = true },
						},
					})
				end)
				attempt(results, "fork_collision", function()
					return probe.fork({
						parent = "branch-src",
						through = 3,
						directory_override = override,
					})
				end)
				attempt(results, "fork_context", function()
					return probe.fork({ parent = "branch-src", through = 4 })
				end)
				attempt(results, "read_parent4", function()
					return probe.read("branch-src", 1, 4)
				end)
				attempt(results, "read_child3", function()
					return probe.read("branch-src-f3", 1, 3)
				end)
				attempt(results, "read_child4", function()
					return probe.read("branch-src-f4", 1, 4)
				end)
				attempt(results, "open_child3", function()
					return probe.open("branch-src-f3")
				end)
				attempt(results, "append_child3", function()
					return probe.append({
						pos = 4,
						entry = { kind = "user", text = "child continuation" },
					})
				end)
				attempt(results, "list_final", function()
					return probe.list()
				end)

				write_marker(opts.marker, results)
			end)
		end,
	},
}
"#;
        let source = template
            .replace("__EXAMPLE_PATH__", &lua_quote(&example_path))
            .replace("__MODULE_PATH__", &lua_quote(&module_path))
            .replace("__DB__", &lua_quote(db.to_str().unwrap()))
            .replace("__MARKER__", &lua_quote(marker.to_str().unwrap()));
        std::fs::write(&init, source).unwrap();
        let provider = FixtureProvider::start();
        provider.connect(&config_home);

        Self {
            root,
            work,
            override_dir,
            store_root,
            home,
            config_home,
            data_home,
            cache_home,
            init,
            marker,
            db,
            provider,
        }
    }

    fn run_raw(&self, args: &[&str]) -> Output {
        let mut command = Command::new(env!("CARGO_BIN_EXE_mote"));
        command.args([
            "--headless",
            "--store",
            self.store_root.to_str().unwrap(),
            "--dir",
            self.work.to_str().unwrap(),
            "--init",
            self.init.to_str().unwrap(),
        ]);
        command.args(args);
        command
            .env_clear()
            .env("HOME", &self.home)
            .env("XDG_CONFIG_HOME", &self.config_home)
            .env("XDG_DATA_HOME", &self.data_home)
            .env("XDG_CACHE_HOME", &self.cache_home)
            .stdin(Stdio::null())
            .output()
            .expect("run mote")
    }

    fn run_ok(&self, args: &[&str]) -> String {
        let output = self.run_raw(args);
        let stdout = String::from_utf8_lossy(&output.stdout);
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(
            output.status.success(),
            "mote failed: {args:?}\nstdout:\n{stdout}\nstderr:\n{stderr}"
        );
        assert!(
            !stderr.contains("init.lua failed") && !stderr.contains("module 'lsqlite3'"),
            "store/plugin setup did not load cleanly: {args:?}\nstderr:\n{stderr}"
        );
        stdout.into_owned()
    }

    /// `args` with the fixture's model selected, answered by `reply`.
    fn run_turn(&self, reply: &str, args: &[&str]) -> String {
        self.provider.reply(reply);
        self.run_ok(&[args, &SELECT].concat())
    }

    fn read_marker(&self) -> Value {
        let text = std::fs::read_to_string(&self.marker).unwrap();
        serde_json::from_str(&text)
            .unwrap_or_else(|error| panic!("invalid marker JSON ({error}): {text}"))
    }
}

fn attempt<'a>(results: &'a Value, name: &str) -> &'a Value {
    results
        .get(name)
        .unwrap_or_else(|| panic!("missing probe result {name:?} in {results:#}"))
}

fn assert_ok<'a>(results: &'a Value, name: &str) -> &'a Value {
    let item = attempt(results, name);
    assert_eq!(item["ok"], json!(true), "{name}: {item}");
    &item["value"]
}

fn assert_err(results: &Value, name: &str, needle: &str) -> String {
    let item = attempt(results, name);
    assert_eq!(item["ok"], json!(false), "{name}: {item}");
    let error = item["error"].as_str().unwrap_or("").to_string();
    assert!(
        error.contains(needle),
        "{name}: expected error containing {needle:?}, got {error:?}"
    );
    error
}

#[test]
fn production_cli_persists_and_forks_public_sqlite_store_offline() {
    if !cfg!(any(target_os = "macos", target_os = "linux")) {
        panic!("sqlite native fixture currently supports macOS and Linux");
    }

    let env = TestEnv::new();

    // First turn creates session s1 and appends records 1..2.
    env.provider.reply("hello from the fixture");
    let output = env.run_raw(&[&["--new", "s1", "--prompt", "hello SQLite"][..], &SELECT].concat());
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        output.status.success(),
        "initial turn failed\nstdout:\n{stdout}\nstderr:\n{stderr}"
    );
    assert!(
        stdout.contains("hello from the fixture"),
        "missing reply\nstdout:\n{stdout}\nstderr:\n{stderr}"
    );
    assert!(
        stderr.contains("fixture:m") && stderr.contains("session s1"),
        "expected the fixture model and session id\nstderr:\n{stderr}"
    );
    assert!(
        !stderr.contains("init.lua failed") && !stderr.contains("module 'lsqlite3'"),
        "SQLite store or native module did not load\nstderr:\n{stderr}"
    );
    let header = std::fs::read(&env.db).unwrap_or_else(|error| {
        panic!(
            "read SQLite database {}: {error}\nstderr:\n{stderr}",
            env.db.display()
        )
    });
    assert!(
        header.starts_with(b"SQLite format 3\0"),
        "database does not have a SQLite file header: {:?}",
        &header[..header.len().min(16)]
    );

    // A separate process reopens s1 and appends an extension record through the
    // public store export path.
    let note_out = env.run_ok(&[
        "--session",
        "s1",
        "--invoke",
        "note",
        "--arg",
        "opaque-context",
        "--arg",
        "quoted context payload ' ; DROP TABLE mote_records; --",
    ]);
    assert!(note_out.contains("/note: handled"), "{note_out}");
    assert_eq!(env.read_marker()["pos"], json!(3));

    let history_out = env.run_ok(&[
        "--session",
        "s1",
        "--invoke",
        "history",
        "--arg",
        "1",
        "--arg",
        "3",
    ]);
    assert!(history_out.contains("/history: handled"), "{history_out}");
    let marker = env.read_marker();
    let parent_records = marker["records"].as_array().expect("records array");
    assert_eq!(parent_records.len(), 3, "{marker:#}");
    assert_eq!(parent_records[0]["pos"], json!(1));
    assert_eq!(parent_records[0]["entry"]["kind"], json!("user"));
    assert_eq!(parent_records[0]["entry"]["text"], json!("hello SQLite"));
    assert_eq!(parent_records[1]["pos"], json!(2));
    assert_eq!(parent_records[1]["entry"]["kind"], json!("assistant"));
    assert_eq!(
        parent_records[1]["entry"]["reply"]["text"],
        json!("hello from the fixture")
    );
    assert_eq!(parent_records[1]["entry"]["reply"]["calls"], json!([]));
    assert_eq!(parent_records[2]["pos"], json!(3));
    assert_eq!(parent_records[2]["entry"]["kind"], json!("extension"));
    assert_eq!(
        parent_records[2]["entry"]["payload"]["text"],
        json!("quoted context payload ' ; DROP TABLE mote_records; --")
    );
    let parent_records_value = Value::Array(parent_records.clone());

    // Built-in fork copies the confirmed prefix unchanged to s1-f3 and does not
    // overwrite the parent.
    let fork_out = env.run_ok(&["--session", "s1", "--invoke", "fork", "--arg", "3"]);
    assert!(fork_out.contains("/fork: handled"), "{fork_out}");
    env.run_ok(&[
        "--session",
        "s1-f3",
        "--invoke",
        "history",
        "--arg",
        "1",
        "--arg",
        "3",
    ]);
    assert_eq!(
        env.read_marker()["records"],
        parent_records_value,
        "forked prefix changed"
    );

    // A second fork at the same boundary uses the collision suffix and directory
    // override, and is resumable in another process.
    let override_arg = env.override_dir.to_str().unwrap();
    let fork_again = env.run_ok(&[
        "--session",
        "s1",
        "--invoke",
        "fork",
        "--arg",
        "3",
        "--arg",
        override_arg,
    ]);
    assert!(fork_again.contains("/fork: handled"), "{fork_again}");
    env.run_ok(&[
        "--session",
        "s1-f3-2",
        "--invoke",
        "history",
        "--arg",
        "1",
        "--arg",
        "3",
    ]);
    assert_eq!(
        env.read_marker()["records"],
        parent_records_value,
        "collision-suffixed fork changed prefix"
    );

    // Resume the child and append more records in a new process.
    let child_turn = env.run_turn(
        "child answer",
        &["--session", "s1-f3", "--prompt", "child turn"],
    );
    assert!(child_turn.contains("child answer"), "{child_turn}");

    // Manual compaction appends a bundled context summary extension; fork the
    // child through that extension and verify the context record is copied
    // byte-for-byte as JSON data.
    let compact_out = env.run_turn(
        "summary of the earlier conversation",
        &["--session", "s1-f3", "--invoke", "compact"],
    );
    assert!(compact_out.contains("/compact: handled"), "{compact_out}");
    env.run_ok(&[
        "--session",
        "s1-f3",
        "--invoke",
        "history",
        "--arg",
        "1",
        "--arg",
        "6",
    ]);
    let child_marker = env.read_marker();
    let child_records = child_marker["records"].as_array().expect("child records");
    assert_eq!(child_records.len(), 6, "{child_marker:#}");
    assert_eq!(child_records[5]["pos"], json!(6));
    assert_eq!(child_records[5]["entry"]["kind"], json!("extension"));
    assert_eq!(
        child_records[5]["entry"]["entry_kind"],
        json!("summary"),
        "{child_marker:#}"
    );
    assert_eq!(
        child_records[5]["entry"]["payload"]["covered_through"],
        json!(4)
    );
    let summary = child_records[5]["entry"]["payload"]["summary"]
        .as_str()
        .expect("summary text");
    assert!(
        summary.contains("summary of the earlier conversation"),
        "{summary:?}"
    );
    let child_records_value = Value::Array(child_records.clone());

    let grandchild_fork = env.run_ok(&["--session", "s1-f3", "--invoke", "fork", "--arg", "6"]);
    assert!(
        grandchild_fork.contains("/fork: handled"),
        "{grandchild_fork}"
    );
    env.run_ok(&[
        "--session",
        "s1-f3-f6",
        "--invoke",
        "history",
        "--arg",
        "1",
        "--arg",
        "6",
    ]);
    assert_eq!(
        env.read_marker()["records"],
        child_records_value,
        "fork did not preserve the context summary extension unchanged"
    );

    // Rust backend fork validation applies to SQLite too: incomplete turn,
    // split call group, and unconfirmed positions fail; complete boundaries
    // pass and empty assistant calls stay canonical arrays on read.
    let work = env.work.to_str().unwrap();
    let seed_out = env.run_ok(&["--invoke", "seed-boundary", "--arg", work]);
    assert!(seed_out.contains("/seed-boundary: handled"), "{seed_out}");
    for (through, needle) in [
        ("1", "not a complete boundary"),
        ("2", "splits a call group"),
        ("99", "unconfirmed position 99"),
    ] {
        let output = env.run_raw(&[
            "--session",
            "boundary-src",
            "--invoke",
            "fork",
            "--arg",
            through,
        ]);
        let stdout = String::from_utf8_lossy(&output.stdout);
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(
            !output.status.success(),
            "fork through {through} should fail\nstdout:\n{stdout}\nstderr:\n{stderr}"
        );
        assert!(
            stdout.contains(needle) || stderr.contains(needle),
            "fork through {through} missing {needle:?}\nstdout:\n{stdout}\nstderr:\n{stderr}"
        );
    }
    let boundary_call = env.run_ok(&[
        "--session",
        "boundary-src",
        "--invoke",
        "fork",
        "--arg",
        "3",
    ]);
    assert!(boundary_call.contains("/fork: handled"), "{boundary_call}");
    let boundary_answer = env.run_ok(&[
        "--session",
        "boundary-src",
        "--invoke",
        "fork",
        "--arg",
        "4",
    ]);
    assert!(
        boundary_answer.contains("/fork: handled"),
        "{boundary_answer}"
    );
    env.run_ok(&[
        "--session",
        "boundary-src",
        "--invoke",
        "history",
        "--arg",
        "1",
        "--arg",
        "4",
    ]);
    let boundary_records = env.read_marker();
    assert_eq!(
        boundary_records["records"][3]["entry"]["reply"]["calls"],
        json!([]),
        "{boundary_records:#}"
    );

    // The parent remains intact after child and grandchild forks and can still
    // be resumed and appended.
    let parent_turn = env.run_turn(
        "parent answer",
        &["--session", "s1", "--prompt", "parent again"],
    );
    assert!(parent_turn.contains("parent answer"), "{parent_turn}");
    env.provider.check_exhausted();
    env.run_ok(&[
        "--session",
        "s1",
        "--invoke",
        "history",
        "--arg",
        "1",
        "--arg",
        "5",
    ]);
    let parent_after = env.read_marker();
    let parent_after_records = parent_after["records"].as_array().expect("parent records");
    assert_eq!(parent_after_records.len(), 5, "{parent_after:#}");
    assert_eq!(
        Value::Array(parent_after_records[..3].to_vec()),
        parent_records_value
    );
    assert_eq!(
        parent_after_records[3]["entry"]["text"],
        json!("parent again")
    );

    // Directly exercise the public Lua store contract in a fresh session, using
    // the same production CLI process. This covers list/create/open/read/append/
    // fork validation, transaction rollback paths, deterministic fork ids and
    // opaque record copying.
    let probe_out = env.run_ok(&[
        "--new",
        "host",
        "--invoke",
        "probe",
        "--arg",
        env.work.to_str().unwrap(),
        "--arg",
        override_arg,
    ]);
    assert!(probe_out.contains("/probe: handled"), "{probe_out}");
    let results = env.read_marker();

    assert_err(&results, "append_without_open", "no open session");
    assert_err(&results, "create_empty_id", "invalid session id");
    assert_err(&results, "create_dotdot", "invalid session id");
    assert_err(&results, "create_slash", "invalid session id");
    assert_err(&results, "create_backslash", "invalid session id");
    assert_err(&results, "create_empty_dir", "working directory");
    assert_err(&results, "open_unknown", "unknown session");
    assert_err(&results, "create_duplicate", "already exists");

    let zeta = assert_ok(&results, "create_zeta");
    assert_eq!(zeta["confirmed"], json!(0));
    assert_eq!(zeta["lineage"], json!({}));
    let alpha = assert_ok(&results, "create_alpha");
    assert_eq!(alpha["confirmed"], json!(0));
    assert_eq!(
        assert_ok(&results, "list_initial"),
        &json!([
            { "id": "alpha", "directory": env.work, "lineage": {}, "confirmed": 0 },
            { "id": "zeta", "directory": env.work, "lineage": {}, "confirmed": 0 },
        ])
    );

    assert_ok(&results, "create_order");
    assert_eq!(assert_ok(&results, "append_pos1"), &json!(1));
    assert_err(&results, "append_duplicate", "already stored");
    assert_err(&results, "append_gap", "never stored before");
    assert_eq!(assert_ok(&results, "append_pos2"), &json!(2));
    assert_eq!(assert_ok(&results, "append_pos3"), &json!(3));
    assert_eq!(assert_ok(&results, "append_pos4"), &json!(4));

    let partial = assert_ok(&results, "read_partial");
    assert_eq!(partial["records"].as_array().unwrap().len(), 2);
    assert_eq!(partial["next"], json!(3));
    assert_eq!(partial["records"][0]["pos"], json!(1));
    assert_eq!(
        partial["records"][0]["entry"]["text"],
        json!("hello ' \" ; DROP TABLE mote_records; --")
    );
    assert_eq!(partial["records"][1]["entry"]["reply"]["calls"], json!([]));

    let tail = assert_ok(&results, "read_tail");
    assert_eq!(tail["records"].as_array().unwrap().len(), 2);
    assert!(tail.get("next").is_none(), "{tail:#}");
    assert_eq!(tail["records"][0]["entry"]["kind"], json!("tool"));
    assert_eq!(
        tail["records"][0]["entry"]["children"][0]["id"],
        json!("child-1")
    );
    assert_eq!(
        tail["records"][1]["entry"]["payload"]["nested"]["value"],
        json!(7)
    );
    assert_eq!(
        tail["records"][1]["entry"]["payload"]["nested"]["label"],
        json!("snowman ☃")
    );
    let all = assert_ok(&results, "read_all");
    assert_eq!(all["records"].as_array().unwrap().len(), 4);
    assert!(all.get("next").is_none(), "{all:#}");

    assert_err(&results, "read_bad_first", "invalid history range");
    assert_err(&results, "read_bad_order", "invalid history range");
    assert_err(&results, "read_unknown", "unknown session");

    assert_ok(&results, "create_target");
    let opened_alpha = assert_ok(&results, "open_alpha");
    assert_eq!(opened_alpha["descriptor"]["id"], json!("alpha"));
    assert_eq!(
        assert_ok(&results, "append_after_open"),
        &json!(1),
        "open did not switch the current session"
    );
    assert_eq!(
        assert_ok(&results, "read_alpha")["records"][0]["entry"]["text"],
        json!("alpha first")
    );

    assert_ok(&results, "create_branch");
    assert_eq!(assert_ok(&results, "branch1"), &json!(1));
    assert_eq!(assert_ok(&results, "branch2"), &json!(2));
    assert_err(&results, "fork_splits", "splits a call group");
    assert_eq!(assert_ok(&results, "branch3"), &json!(3));
    assert_eq!(assert_ok(&results, "branch4"), &json!(4));
    assert_err(&results, "fork_incomplete", "not a complete boundary");
    assert_err(&results, "fork_unconfirmed", "unconfirmed position 5");

    let fork_default = assert_ok(&results, "fork_default");
    assert_eq!(fork_default["id"], json!("branch-src-f3"));
    assert_eq!(fork_default["directory"], json!(env.work));
    assert_eq!(
        fork_default["lineage"],
        json!({ "parent": "branch-src", "forked_through": 3 })
    );
    assert_eq!(fork_default["confirmed"], json!(3));
    assert_eq!(
        assert_ok(&results, "append_after_fork"),
        &json!(5),
        "fork must not switch the current session"
    );

    let fork_collision = assert_ok(&results, "fork_collision");
    assert_eq!(fork_collision["id"], json!("branch-src-f3-2"));
    assert_eq!(fork_collision["directory"], json!(env.override_dir));
    assert_eq!(
        fork_collision["lineage"],
        json!({ "parent": "branch-src", "forked_through": 3 })
    );
    assert_eq!(fork_collision["confirmed"], json!(3));

    let fork_context = assert_ok(&results, "fork_context");
    assert_eq!(fork_context["id"], json!("branch-src-f4"));
    assert_eq!(fork_context["directory"], json!(env.work));
    assert_eq!(
        fork_context["lineage"],
        json!({ "parent": "branch-src", "forked_through": 4 })
    );
    assert_eq!(fork_context["confirmed"], json!(4));

    let parent4 = assert_ok(&results, "read_parent4");
    let child3 = assert_ok(&results, "read_child3");
    let child4 = assert_ok(&results, "read_child4");
    assert_eq!(parent4["next"], json!(5));
    let parent4_records = parent4["records"].as_array().expect("parent records");
    let child3_records = child3["records"].as_array().expect("child3 records");
    let child4_records = child4["records"].as_array().expect("child4 records");
    assert_eq!(child3_records.as_slice(), &parent4_records[..3]);
    assert_eq!(child4_records, parent4_records);
    assert!(child3.get("next").is_none(), "{child3:#}");
    assert!(child4.get("next").is_none(), "{child4:#}");
    assert_eq!(
        child4["records"][3]["entry"]["payload"]["items"],
        json!(["a", "b"])
    );

    let opened_child = assert_ok(&results, "open_child3");
    assert_eq!(opened_child["descriptor"]["id"], json!("branch-src-f3"));
    assert_eq!(opened_child["descriptor"]["confirmed"], json!(3));
    assert_eq!(assert_ok(&results, "append_child3"), &json!(4));

    let final_list = assert_ok(&results, "list_final");
    let final_ids: Vec<&str> = final_list
        .as_array()
        .expect("final list array")
        .iter()
        .map(|item| item["id"].as_str().expect("session id"))
        .collect();
    assert_eq!(
        final_ids,
        vec![
            "alpha",
            "branch-src",
            "branch-src-f3",
            "branch-src-f3-2",
            "branch-src-f4",
            "order-sess",
            "target-sess",
            "zeta",
        ]
    );
    assert_eq!(final_list[1]["confirmed"], json!(5));
    assert_eq!(final_list[2]["confirmed"], json!(4));
    assert!(env.root.path().exists());
}
