//! Runs `plugins/<name>/tests/*.lua`, the tests that belong to a plugin.
//!
//! A file calls `test(name, run)` for each case, or returns a list of editor
//! cases (see `support/editor_cases.rs`). Each case has a Lua state of its own,
//! outside the one its plugins run in. `support/lua_driver.rs` has what a case
//! can use. The files are read when the test runs, so changing one compiles
//! nothing.
//!
//! `MOTE_LUA_TESTS=todo` runs the cases whose `plugin/file: name` contains
//! that text, and `-- --nocapture` lists them.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use crate::editor_cases;
use crate::lua_driver;
use lua_driver::{Driver, run_file};
use mlua::{Function, Table, Value};

const CASE_LIMIT: Duration = Duration::from_secs(60);

struct Case {
    /// `plugin/file: name`
    name: String,
    file: PathBuf,
    /// Its name in the file. Not its place, which differs from one Lua state
    /// to the next when a file goes through a table with `pairs`.
    title: String,
    /// Its place in a list of editor cases, which has a fixed order.
    index: usize,
}

/// The cases a file has, and its value when that is a list of editor cases.
fn collect(driver: &Driver, file: &Path) -> mlua::Result<(Vec<(String, Function)>, Value)> {
    let cases = driver.lua.create_table()?;
    let add = cases.clone();
    let test = driver
        .lua
        .create_function(move |lua, (name, run): (String, Function)| {
            let case = lua.create_table()?;
            case.set("name", name)?;
            case.set("run", run)?;
            add.push(case)
        })?;
    driver.lua.globals().set("test", test)?;
    let value = run_file(&driver.lua, file)?;
    let cases = cases
        .sequence_values::<Table>()
        .map(|case| case.and_then(|case| Ok((case.get("name")?, case.get("run")?))))
        .collect::<mlua::Result<_>>()?;
    Ok((cases, value))
}

/// Every case of every plugin in `plugins`, in a fixed order.
fn discover(plugins: &Path) -> Result<Vec<Case>, String> {
    let sorted = |folder: &Path| -> Vec<PathBuf> {
        let entries = std::fs::read_dir(folder).into_iter().flatten();
        let mut paths: Vec<PathBuf> = entries.map(|entry| entry.unwrap().path()).collect();
        paths.sort();
        paths
    };
    let mut found = Vec::new();
    for plugin in sorted(plugins) {
        if !plugin.join("init.lua").is_file() {
            continue;
        }
        let name = plugin.file_name().unwrap().to_string_lossy().into_owned();
        let files = sorted(&plugin.join("tests"));
        let files: Vec<_> = files
            .iter()
            .filter(|path| path.extension().is_some_and(|kind| kind == "lua"))
            .collect();
        if files.is_empty() {
            return Err(format!("{name} has no tests/*.lua"));
        }
        for file in files {
            let shown = format!("{name}/{}", file.file_stem().unwrap().to_string_lossy());
            let driver = Driver::new().map_err(|error| error.to_string())?;
            let (cases, value) = collect(&driver, file).map_err(|error| error.to_string())?;
            let mut names: Vec<String> = cases.into_iter().map(|(name, _)| name).collect();
            names.sort();
            if let Value::Table(list) = value {
                if !names.is_empty() {
                    return Err(format!("{shown} both calls test and returns cases"));
                }
                names = editor_cases::names(&driver.lua, list)?;
            }
            if names.is_empty() {
                return Err(format!("{shown} has no cases"));
            }
            let unique: BTreeSet<&String> = names.iter().collect();
            if unique.len() != names.len() {
                return Err(format!("{shown} has two cases with the same name"));
            }
            found.extend(names.iter().enumerate().map(|(index, name)| Case {
                name: format!("{shown}: {name}"),
                file: file.clone(),
                title: name.clone(),
                index,
            }));
        }
    }
    Ok(found)
}

async fn run(case: &Case) -> Result<(), String> {
    let driver = Driver::new().map_err(|error| error.to_string())?;
    let (cases, value) = collect(&driver, &case.file).map_err(|error| error.to_string())?;
    if let Value::Table(list) = value {
        let plugin = case.file.parent().unwrap().parent().unwrap();
        return editor_cases::run(&driver.lua, list, case.index, plugin).await;
    }
    let (_, test) = cases
        .into_iter()
        .find(|(name, _)| *name == case.title)
        .ok_or("the file has this case only sometimes")?;
    let result = test.call_async::<()>(()).await;
    let mut problems: Vec<String> = result.err().map(|e| e.to_string()).into_iter().collect();
    problems.extend(driver.finish().await);
    match problems.is_empty() {
        true => Ok(()),
        false => Err(problems.join("\n")),
    }
}

/// Run `cases` on a few threads. The failures, in the order of the cases.
fn run_all(cases: &[Case]) -> Vec<String> {
    let next = AtomicUsize::new(0);
    let failures = Mutex::new(Vec::new());
    let threads = std::thread::available_parallelism().map_or(4, |count| count.get().min(8));
    std::thread::scope(|scope| {
        for _ in 0..threads {
            scope.spawn(|| {
                while let Some((index, case)) = {
                    let index = next.fetch_add(1, Ordering::SeqCst);
                    cases.get(index).map(|case| (index, case))
                } {
                    let runtime = tokio::runtime::Builder::new_multi_thread()
                        .worker_threads(1)
                        .enable_all()
                        .build()
                        .unwrap();
                    let work = std::panic::AssertUnwindSafe(|| {
                        runtime
                            .block_on(async { tokio::time::timeout(CASE_LIMIT, run(case)).await })
                    });
                    let result = match std::panic::catch_unwind(work) {
                        Ok(Ok(result)) => result,
                        Ok(Err(_)) => Err(format!("still running after {CASE_LIMIT:?}")),
                        Err(panic) => Err(lua_driver::panic_text(&*panic)),
                    };
                    runtime.shutdown_background();
                    match result {
                        Ok(()) => println!("ok    {}", case.name),
                        Err(problem) => {
                            println!("FAIL  {}", case.name);
                            let text =
                                format!("{}\n    {}", case.name, problem.replace('\n', "\n    "));
                            failures.lock().unwrap().push((index, text));
                        }
                    }
                }
            });
        }
    });
    let mut failures = failures.into_inner().unwrap();
    failures.sort();
    failures.into_iter().map(|(_, text)| text).collect()
}

fn selected(cases: Vec<Case>, filter: &str) -> Result<Vec<Case>, String> {
    let all = cases.len();
    let cases: Vec<Case> = cases
        .into_iter()
        .filter(|case| case.name.contains(filter))
        .collect();
    match cases.is_empty() {
        true => Err(format!("none of {all} cases matches {filter:?}")),
        false => Ok(cases),
    }
}

#[test]
fn every_plugins_own_tests_pass() {
    let plugins = Path::new(env!("CARGO_MANIFEST_DIR")).join("plugins");
    let filter = std::env::var("MOTE_LUA_TESTS").unwrap_or_default();
    let cases = discover(&plugins).and_then(|cases| selected(cases, &filter));
    let cases = cases.unwrap_or_else(|problem| panic!("{problem}"));
    let failures = run_all(&cases);
    println!("{} cases", cases.len());
    assert!(
        failures.is_empty(),
        "{} of {} cases failed:\n\n{}",
        failures.len(),
        cases.len(),
        failures.join("\n\n")
    );
}

/// A folder with one plugin that has these test files.
fn plugin(files: &[(&str, &str)]) -> tempfile::TempDir {
    let root = tempfile::tempdir().unwrap();
    let tests = root.path().join("sample/tests");
    std::fs::create_dir_all(&tests).unwrap();
    std::fs::write(root.path().join("sample/init.lua"), "").unwrap();
    for (name, source) in files {
        std::fs::write(tests.join(name), source).unwrap();
    }
    root
}

#[test]
fn a_plugin_without_a_usable_test_file_is_an_error() {
    let problem = |files: &[(&str, &str)]| discover(plugin(files).path()).err().unwrap();
    assert!(problem(&[]).contains("sample has no tests/*.lua"));
    assert!(problem(&[("a.lua", "")]).contains("sample/a has no cases"));
    assert!(problem(&[("a.lua", "return {}")]).contains("sample/a has no cases"));
    assert!(problem(&[("a.lua", "error('broken file')")]).contains("broken file"));
    let twice = "test('x', function() end) test('x', function() end)";
    assert!(problem(&[("a.lua", twice)]).contains("two cases with the same name"));

    let fine = plugin(&[("a.lua", "test('one', function() end)")]);
    let cases = discover(fine.path()).unwrap();
    assert!(selected(cases, "two").err().unwrap().contains("none of 1"));
}

#[test]
fn a_failure_names_the_case_and_its_line() {
    let root = plugin(&[(
        "a.lua",
        "count = 0
        test('first', function() count = count + 1; eq(count, 1) end)
        test('second', function() count = count + 1; eq(count, 1) end)
        test('wrong', function()
            eq({ a = 1 }, { a = 2 })
        end)
        test('unanswered', function()
            local s = open({ plugins = '' })
            s:expect_answers(1)
        end)
        for name in pairs({ red = 1, green = 1, blue = 1, white = 1, black = 1 }) do
            test(name, function() eq('it is ' .. name, '') end)
        end
        test('impatient', function()
            local s = open({ plugins = '' })
            s:call('missing', { x = 1 }, 'three')
        end)
        test('noisy', function()
            local s = open({ plugins = '', init = [[mote.ui.register_action('go', function() end)
                mote.on('turn_ended', function() error('in a callback') end)]] })
            s:turn('hello')
        end)",
    )]);
    let cases = discover(root.path()).unwrap();
    let failures = run_all(&cases);
    let found = |name: &str| {
        let name = format!("sample/a: {name}");
        failures.iter().find(|text| text.starts_with(&name))
    };
    assert_eq!(found("first"), None);
    assert_eq!(found("second"), None, "the cases share no globals");
    let wrong = found("wrong").unwrap();
    assert!(wrong.contains("a.lua:5: want { a = 2 }"), "{wrong}");
    assert!(wrong.contains("got { a = 1 }"), "{wrong}");
    let unused = found("unanswered").unwrap();
    assert!(
        unused.contains("1 scripted attempt(s) never used"),
        "{unused}"
    );
    let line = found("impatient").unwrap();
    assert!(line.contains("a.lua:16:"), "{line}");
    let noisy = found("noisy").unwrap();
    assert!(noisy.contains("in a callback"), "{noisy}");
    for name in ["red", "green", "blue", "white", "black"] {
        let failure = found(name).unwrap();
        assert!(failure.contains(&format!("it is {name}")), "{failure}");
    }
    assert_eq!(failures.len(), 9, "{failures:#?}");
}
