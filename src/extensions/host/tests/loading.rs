use super::*;

#[tokio::test]
async fn a_path_plugin_requires_its_own_folders_with_embedded_assets() {
    let dir = tempfile::tempdir().unwrap();
    let plugin = dir.path().join("elsewhere/my-plugin");
    write_file(&plugin, "shared.lua", r#"return { name = "shared" }"#);
    for look in ["alpha", "beta"] {
        write_file(
            &plugin,
            &format!("{look}/init.lua"),
            r#"
local draw = require("./draw.lua")
assert(require("./draw.lua") == draw and package.loaded["./draw.lua"] == draw)
return { draw = draw, shared = require("../shared.lua") }
"#,
        );
        write_file(
            &plugin,
            &format!("{look}/draw.lua"),
            &format!(r#"return {{ name = "{look}" }}"#),
        );
    }
    write_file(
        &plugin,
        "broken/init.lua",
        r#"return require("./draw.lua")"#,
    );
    write_file(&plugin, "broken/draw.lua", r#"error({ code = 7 })"#);
    // As in standard Lua, a module gets its name and its file, so it can
    // find what lies next to it.
    write_file(
        &plugin,
        "data/init.lua",
        r#"
local name, file = ...
local entries = mote_fs.list(file:match("^(.*)/"))
return { name = name, entries = entries, none = mote_fs.list(file) == nil }
"#,
    );
    write_file(&plugin, "data/words/a.md", "");
    let entry = write_file(
        &plugin,
        "init.lua",
        r#"
local alpha, beta = require("./alpha/init.lua"), require("./beta/init.lua")
local ok, err = pcall(require, "./broken/init.lua")
getmetatable(_G).__index.mote_fs = mote.fs
local data = require("./data/init.lua")
mote.extensions.export("probe", {
    data = function() return data end,
    names = function()
        return { alpha.draw.name, beta.draw.name, alpha.shared == beta.shared, ok, err.code }
    end,
})
"#,
    );
    let owner = entry.display().to_string();
    let init = write_file(dir.path(), "init.lua", &format!("return {{ [[{owner}]] }}"));
    let embedded = assets::BundledSources::embedded_only().specs();
    let loaded = load(Some(&init), embedded).await.unwrap();
    let names = call_ok(&loaded, &owner, "probe.names", CallbackKind::Export, vec![]).await;
    assert_eq!(
        names,
        json!(["alpha", "beta", true, false, 7]),
        "{:?}",
        loaded.live_diagnostics()
    );
    let data = call_ok(&loaded, &owner, "probe.data", CallbackKind::Export, vec![]).await;
    let entry = |name: &str, folder: bool| json!({ "name": name, "folder": folder });
    assert_eq!(
        data,
        json!({
            "name": "./data/init.lua",
            "entries": [entry("init.lua", false), entry("words", true)],
            "none": true,
        })
    );
}

#[tokio::test]
async fn a_repository_sets_up_needed_plugins_first_and_shares_modules() {
    let loaded = load_repo(
        PAIR,
        &[
            BASE,
            TOP,
            ("top/part.lua", "return 'part'"),
            ("base/shared.lua", "return 'shared'"),
        ],
        r#"return { { dir = "repo", plugins = {
                "x.top", { "x.base", opts = { name = "renamed" } },
            } } }"#,
    )
    .await;
    assert_eq!(messages(&loaded), "");
    assert_eq!(
        call_ok(&loaded, "x.top", "all.get", CallbackKind::Export, vec![]).await,
        json!("renamed part shared")
    );
}

#[tokio::test]
async fn a_wrong_field_of_a_listed_plugin_is_reported_and_it_still_loads() {
    let files = [
        BASE,
        TOP,
        ("top/part.lua", "return 'part'"),
        ("base/shared.lua", "return 'shared'"),
    ];
    let init = r#"return { { dir = "repo", plugins = {
            { "x.base", options = { name = "renamed" } },
            { "x.top", enabld = false },
        } } }"#;
    let loaded = load_repo(PAIR, &files, init).await;
    let found = messages(&loaded);
    for wanted in [
        r#"the entry for 'x.base' in `plugins` has an unknown field "options""#,
        r#"the entry for 'x.top' in `plugins` has an unknown field "enabld""#,
        "it can have name, opts, enabled",
    ] {
        assert!(found.contains(wanted), "{wanted}: {found}");
    }
    assert_eq!(
        call_ok(&loaded, "x.top", "all.get", CallbackKind::Export, vec![]).await,
        json!("base part shared")
    );
}

#[tokio::test]
async fn an_enabled_that_is_not_true_or_false_is_reported_wherever_it_is() {
    let init = r#"return {
            { dir = "repo", plugins = { { "x.base", enabled = "no" } } },
            { "./one.lua", enabled = 0 },
            { name = "inline", enabled = "false",
              setup = function() mote.commands.register("two", function() end) end },
        }"#;
    let one = (
        "../one.lua",
        r#"return { setup = function() mote.commands.register("one", function() end) end }"#,
    );
    let loaded = load_repo(PAIR, &[BASE, one], init).await;
    let found = messages(&loaded);
    let wanted = "`enabled` must be true or false, so it is on";
    assert_eq!(found.matches(wanted).count(), 3, "{found}");
    assert!(loaded.owners().contains(&"x.base".to_string()));
    let mut names: Vec<_> = loaded
        .command_registrations()
        .into_iter()
        .map(|command| command.name)
        .collect();
    names.sort();
    assert_eq!(names, ["one", "two"]);
}

#[tokio::test]
async fn unmet_needs_switch_a_plugin_off_and_name_the_cause() {
    let files = [BASE, TOP, ("top/part.lua", "return 1")];
    for (init, expected) in [
        (
            r#"return { { dir = "repo", plugins = { "x.top" } } }"#,
            "it needs 'x.base', which is not enabled in init.lua",
        ),
        (
            r#"return { { dir = "repo", plugins = {
                    { "x.base", enabled = false }, "x.top" } } }"#,
            "it needs 'x.base', which is off",
        ),
    ] {
        let loaded = load_repo(PAIR, &files, init).await;
        assert!(
            messages(&loaded).contains(expected),
            "{}",
            messages(&loaded)
        );
        assert!(!loaded.owners().contains(&"x.top".to_string()));
    }
    let failing = ("base/init.lua", "error('broken')");
    let all = r#"return { { dir = "repo", plugins = { "x.top", "x.base" } } }"#;
    let loaded = load_repo(PAIR, &[failing, TOP], all).await;
    assert!(messages(&loaded).contains("it needs 'x.base', which failed to load"));

    let cycle = r#"{ "api": 1, "plugins": {
            "x.base": { "path": "base", "needs": ["x.top"] },
            "x.top": { "path": "top", "needs": ["x.base"] } } }"#;
    let loaded = load_repo(cycle, &files, all).await;
    assert!(messages(&loaded).contains("which needs it in turn"));
    assert!(loaded.owners().iter().all(|owner| !owner.starts_with("x.")));
}

/// Files, folders and functions in `init.lua` need no manifest, no
/// lockfile and no plugin manager.
#[tokio::test]
async fn local_plugins_work_without_the_plugin_manager() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir(dir.path().join("mine")).unwrap();
    let plugin = |name: &str| {
        format!(
            r#"return {{ setup = function(opts) mote.commands.register("{name}", function() end) end }}"#
        )
    };
    write_file(dir.path(), "one.lua", &plugin("one"));
    write_file(&dir.path().join("mine"), "init.lua", &plugin("two"));
    let init = write_file(
        dir.path(),
        "init.lua",
        r#"
mote.commands.register("three", function() end)
return { "./one.lua", { "./mine", opts = {} },
    function() mote.commands.register("four", function() end) end }"#,
    );
    let loaded = load(Some(&init), Vec::new()).await.unwrap();
    assert_eq!(messages(&loaded), "");
    let mut names: Vec<_> = loaded
        .command_registrations()
        .into_iter()
        .map(|c| c.name)
        .collect();
    names.sort();
    assert_eq!(names, ["four", "one", "three", "two"]);
}

#[tokio::test]
async fn repository_mistakes_are_explained() {
    let one = &[BASE][..];
    let single = r#"{ "api": 1, "plugins": { "x.base": { "path": "base" } } }"#;
    for (manifest, init, expected) in [
        (
            PAIR,
            r#"return { { dir = "repo" } }"#,
            "list the ones you want",
        ),
        (
            PAIR,
            r#"return { { dir = "repo", plugins = { "x.typo" } } }"#,
            "has no plugin 'x.typo'; it has: x.base, x.top",
        ),
        (
            r#"{ "api": 999, "plugins": {} }"#,
            r#"return { { dir = "repo", plugins = {} } }"#,
            "update Mote",
        ),
        (
            r#"{ "api": 1, "plugins": { "bundled.store": { "path": "base" } } }"#,
            r#"return { { dir = "repo" } }"#,
            "reserved for Mote",
        ),
        (
            single,
            r#"return { { dir = "gone" } }"#,
            "there is no folder",
        ),
        (
            single,
            r#"return { "owner/repo" }"#,
            "cannot use git plugins",
        ),
        (single, r#"return { { dir = "repo" } }"#, ""),
    ] {
        let loaded = load_repo(manifest, one, init).await;
        let found = messages(&loaded);
        assert!(found.contains(expected), "{init}: {found}");
        assert_eq!(expected.is_empty(), found.is_empty(), "{init}: {found}");
    }
}

#[tokio::test]
async fn a_missing_git_plugin_never_blocks_loading() {
    let dir = tempfile::tempdir().unwrap();
    let init = write_file(
        dir.path(),
        "init.lua",
        r#"return { "owner/repo", { "owner/pinned", tag = "v1", commit = "abcdef0" } }"#,
    );
    let paths = PluginPaths {
        checkouts: dir.path().join("plugins"),
        lockfile: dir.path().join(crate::extensions::repositories::LOCKFILE),
    };
    let loaded = load_with_settings(Some(&init), Vec::new(), None, None, Some(paths.clone()))
        .await
        .unwrap();
    assert!(messages(&loaded).contains("github.com/owner/repo is not installed"));
    assert!(messages(&loaded).contains("use only one of branch, tag and commit"));
    let (repos, _) = plugin_repos(&init, &[], paths).unwrap();
    assert_eq!(repos.len(), 1);
    assert_eq!(repos[0].name, "github.com/owner/repo");
}

/// A preset is a file of entries whose options may replace how a plugin
/// draws, so functions must survive, also through an import.
#[tokio::test]
async fn options_keep_functions_and_imported_entries() {
    let plugin = r#"return { setup = function(opts)
            mote.extensions.export("row", { draw = function(n) return opts.render(n) .. opts.icon end })
        end }"#;
    let dir = tempfile::tempdir().unwrap();
    write_file(
        dir.path(),
        "look.lua",
        r#"return { { "imported", opts = {
                icon = "!", render = function(n) return "look " .. n end,
            } } }"#,
    );
    let init = write_file(
        dir.path(),
        "init.lua",
        r#"local prefix = "init "
            return {
                { "direct", opts = { icon = "?", render = function(n) return prefix .. n end } },
                { import = "look.lua" },
            }"#,
    );
    let loaded = load(
        Some(&init),
        bundled(&[("direct", plugin), ("imported", plugin)]),
    )
    .await
    .unwrap();
    assert!(loaded.diagnostics.is_empty(), "{:?}", loaded.diagnostics);
    for (owner, expected) in [("direct", "init 7?"), ("imported", "look 7!")] {
        assert_eq!(
            call_ok(
                &loaded,
                owner,
                "row.draw",
                CallbackKind::Export,
                vec![json!(7)]
            )
            .await,
            json!(expected)
        );
    }
}

#[tokio::test]
async fn repeated_entries_merge_their_options() {
    let plugin = r#"return { setup = function(opts)
            mote.extensions.export("opts", { read = function() return opts end })
        end }"#;
    let dir = tempfile::tempdir().unwrap();
    write_file(dir.path(), "plugin.lua", plugin);
    write_file(
        dir.path(),
        "look.lua",
        r#"return { { "./plugin.lua", opts = { rows = 4, icons = { ok = "a", bad = "b" }, frames = { 1, 2, 3 } } } }"#,
    );
    let init = write_file(
        dir.path(),
        "init.lua",
        r#"return {
                { import = "look.lua" },
                { "./plugin.lua", opts = { icons = { ok = "c" }, frames = { 9 } } },
                { "./plugin.lua", opts = function(opts) opts.rows = opts.rows + 1 end },
                { "./plugin.lua", opts = function() error("broken") end },
            }"#,
    );
    let loaded = load(Some(&init), Vec::new()).await.unwrap();
    assert!(messages(&loaded).contains("broken"));
    assert_eq!(loaded.diagnostics.len(), 1);
    let opts = call_ok(
        &loaded,
        "./plugin.lua",
        "opts.read",
        CallbackKind::Export,
        vec![],
    )
    .await;
    assert_eq!(
        opts,
        json!({ "rows": 5, "icons": { "ok": "c", "bad": "b" }, "frames": [9] })
    );
}

#[tokio::test]
async fn options_disabled_and_unlisted_files() {
    let dir = tempfile::tempdir().unwrap();
    // An unlisted file sitting next to init must never load.
    write_file(
        dir.path(),
        "unlisted.lua",
        r#"return { setup = function() mote.extensions.export("x", { v = function() return 1 end }) end }"#,
    );
    let init = write_file(
        dir.path(),
        "init.lua",
        r#"return {
                { "counter", opts = { start = 40 } },
                { "off-plugin", enabled = false },
            }"#,
    );
    let loaded = load(
            Some(&init),
            bundled(&[
                ("counter", COUNTER),
                (
                    "off-plugin",
                    r#"return { setup = function() mote.extensions.export("x", { v = function() return 2 end }) end }"#,
                ),
            ]),
        )
        .await
        .unwrap();
    // Options reach setup; bump works from the supplied start.
    assert_eq!(
        call_ok(
            &loaded,
            "counter",
            "counter.bump",
            CallbackKind::Export,
            vec![]
        )
        .await,
        json!(41)
    );
    // setup ran exactly once for this load.
    assert_eq!(
        call_ok(
            &loaded,
            "counter",
            "counter.setup_count",
            CallbackKind::Export,
            vec![]
        )
        .await,
        json!(1)
    );
    // Disabled owner never ran.
    assert!(
        loaded
            .host
            .invoke(req(
                &loaded,
                "off-plugin",
                "x.v",
                CallbackKind::Export,
                vec![]
            ))
            .await
            .is_err()
    );
    // Unlisted file never loaded.
    assert!(
        loaded
            .host
            .invoke(req(
                &loaded,
                "unlisted.lua",
                "x.v",
                CallbackKind::Export,
                vec![]
            ))
            .await
            .is_err()
    );
    assert!(!loaded.owners().contains(&"off-plugin".to_string()));
}

#[tokio::test]
async fn inline_import_and_ordinary_require() {
    let dir = tempfile::tempdir().unwrap();
    write_file(
        dir.path(),
        "fmt.lua",
        r#"return { shout = function(s) return s .. "!" end }"#,
    );
    write_file(
        dir.path(),
        "helper.lua",
        r#"
local fmt = require("./fmt.lua")
return {
    setup = function(opts)
        mote.extensions.export("helper", {
            get = function() return fmt.shout(opts.msg) end,
        })
    end,
}
"#,
    );
    write_file(
        dir.path(),
        "specs.lua",
        r#"return { { "./helper.lua", opts = { msg = "hi" } } }"#,
    );
    let init = write_file(
        dir.path(),
        "init.lua",
        r#"
mote.extensions.export("inline-top", { v = function() return "top" end })
return {
    { import = "specs.lua" },
    {
        name = "inline-entry-owner",
        setup = function(_opts)
            mote.extensions.export("inline-entry", { v = function() return "entry" end })
        end,
    },
}
"#,
    );
    let loaded = load(Some(&init), bundled(&[])).await.unwrap();
    assert_eq!(
        call_ok(
            &loaded,
            INIT_OWNER,
            "inline-top.v",
            CallbackKind::Export,
            vec![]
        )
        .await,
        json!("top")
    );
    assert_eq!(
        call_ok(
            &loaded,
            "inline-entry-owner",
            "inline-entry.v",
            CallbackKind::Export,
            vec![]
        )
        .await,
        json!("entry")
    );
    // Explicit import + ordinary require of a plain module works, and
    // the required module did not become a plugin itself.
    assert_eq!(
        call_ok(
            &loaded,
            "./helper.lua",
            "helper.get",
            CallbackKind::Export,
            vec![]
        )
        .await,
        json!("hi!")
    );
    assert!(
        loaded
            .host
            .invoke(req(
                &loaded,
                "./fmt.lua",
                "shout",
                CallbackKind::Export,
                vec![json!("x")]
            ))
            .await
            .is_err()
    );
}

#[tokio::test]
async fn standard_loader_honors_package_path_and_reports_missing_modules() {
    let dir = tempfile::tempdir().unwrap();
    write_file(
        dir.path(),
        "plainmod.lua",
        r#"return { value = "from-package-path" }"#,
    );
    let legacy_ext = ["l", "u", "a", "u"].concat();
    write_file(
        dir.path(),
        &format!("legacy.{legacy_ext}"),
        r#"return { value = "legacy-must-not-load" }"#,
    );
    let init_text = format!(
        r#"
package.path = "{}/?.lua"
package.cpath = ""
local plain = require("plainmod")
return {{
    {{ name = "loader-probe", setup = function()
        local _, missing_native = pcall(require, "mote_missing_native_module")
        local _, missing_path = pcall(require, "./missing.lua")
        local _, missing_source = pcall(require, "./legacy.lua")
        mote.extensions.export("probe", {{
            check = function()
                return {{
                    plain = plain.value,
                    missing_native = tostring(missing_native),
                    missing_path = tostring(missing_path),
                    missing_source = tostring(missing_source),
                    loadlib = type(package.loadlib),
                    searchers = #package.searchers,
                    debug_type = type(debug),
                }}
            end,
        }})
    end }},
}}
"#,
        dir.path().display()
    );
    let init = write_file(dir.path(), "init.lua", &init_text);
    let loaded = load(Some(&init), bundled(&[])).await.unwrap();
    let probe = call_ok(
        &loaded,
        "loader-probe",
        "probe.check",
        CallbackKind::Export,
        vec![],
    )
    .await;
    assert_eq!(probe["plain"], json!("from-package-path"));
    let missing_native = probe["missing_native"].as_str().unwrap();
    assert!(
        missing_native.contains("module 'mote_missing_native_module' not found"),
        "{missing_native}"
    );
    let missing_path = probe["missing_path"].as_str().unwrap();
    assert!(
        missing_path.contains("cannot require './missing.lua'"),
        "{missing_path}"
    );
    let missing_source = probe["missing_source"].as_str().unwrap();
    assert!(
        missing_source.contains("cannot require './legacy.lua'"),
        "{missing_source}"
    );
    assert!(
        !missing_source.contains("legacy-must-not-load"),
        "{missing_source}"
    );
    assert_eq!(probe["loadlib"], json!("function"));
    assert!(probe["searchers"].as_u64().unwrap() >= 5);
    assert_eq!(probe["debug_type"], json!("nil"));
}

#[tokio::test]
async fn bundled_preset_modules_are_requireable_without_becoming_specs() {
    let mut sources = bundled(&[(
        "mote.test.look",
        r#"return { setup = function()
                local tools = require("mote.test.look/tools")
                mote.extensions.export("preset-module-probe", {
                    read = function() return tools.value end,
                })
            end }"#,
    )]);
    sources.extend([
        (
            "mote.test.look/tools".into(),
            r#"return { value = "tools" }"#.into(),
        ),
        ("mote.test.look/summaries".into(), r#"return {}"#.into()),
        ("mote.test.look/previews".into(), r#"return {}"#.into()),
        ("mote.test.look/startup".into(), r#"return {}"#.into()),
    ]);
    let loaded = load(None, sources).await.unwrap();
    let probe = call_ok(
        &loaded,
        "mote.test.look",
        "preset-module-probe.read",
        CallbackKind::Export,
        vec![],
    )
    .await;
    assert_eq!(probe, json!("tools"));
}

#[tokio::test]
async fn embedded_relative_requires_normalize_nested_paths() {
    let loaded = load(
        None,
        bundled(&[
            (
                "bundle/main.lua",
                r#"
local fmt = require("./fmt.lua")
local nested = require("./nested/helper.lua")
local tail = require("./nested/tail.lua")
local tail_again = require("./nested/tail.lua")
local shared = require("../shared.lua")
return {
    setup = function()
        local escaped_ok, escaped_err = pcall(require, "../../escape.lua")
        mote.extensions.export("bundle", {
            read = function()
                return {
                    fmt = fmt.value,
                    nested = nested.value,
                    tail = tail.value,
                    tail_same = tail == tail_again,
                    shared = shared.value,
                    escaped = escaped_ok,
                    escape_error = tostring(escaped_err),
                }
            end,
        })
    end,
}
"#,
            ),
            ("bundle/fmt.lua", r#"return { value = "fmt" }"#),
            (
                "bundle/nested/local.lua",
                r#"return { value = "nested-fmt" }"#,
            ),
            (
                "bundle/nested/helper.lua",
                r#"
local nested_fmt = require("./local.lua")
local root_fmt = require("../fmt.lua")
return { value = nested_fmt.value .. ":" .. root_fmt.value }
"#,
            ),
            ("bundle/nested/tail.lua", r#"return require("./local.lua")"#),
            ("shared.lua", r#"return { value = "shared" }"#),
        ]),
    )
    .await
    .unwrap();
    let probe = call_ok(
        &loaded,
        "bundle/main.lua",
        "bundle.read",
        CallbackKind::Export,
        vec![],
    )
    .await;
    assert_eq!(probe["fmt"], json!("fmt"));
    assert_eq!(probe["nested"], json!("nested-fmt:fmt"));
    assert_eq!(probe["tail"], json!("nested-fmt"));
    assert_eq!(probe["tail_same"], json!(true));
    assert_eq!(probe["shared"], json!("shared"));
    assert_eq!(probe["escaped"], json!(false));
    let escape_error = probe["escape_error"].as_str().unwrap();
    assert!(
        escape_error.contains("cannot require '../../escape.lua'"),
        "{escape_error}"
    );
}

#[tokio::test]
async fn require_uses_standard_package_loaded_cache() {
    let dir = tempfile::tempdir().unwrap();
    write_file(dir.path(), "cached.lua", r#"return {}"#);
    let init = write_file(
        dir.path(),
        "init.lua",
        r#"
package.path = ""
package.cpath = ""
package.loaded["preset/loaded.lua"] = { value = "preset" }
local first = require("./cached.lua")
local second = require("./cached.lua")
local exact_first = require("cached/exact.lua")
local exact_second = require("cached/exact.lua")
local preset = require("preset/loaded.lua")
return {
    {
        name = "cache-probe",
        setup = function()
            mote.extensions.export("cache", {
                check = function()
                    return {
                        same = first == second,
                        relative_loaded = package.loaded["./cached.lua"] == first,
                        exact_same = exact_first == exact_second,
                        exact_loaded = package.loaded["cached/exact.lua"] == exact_first,
                        preset = preset.value,
                        preset_loaded = package.loaded["preset/loaded.lua"] == preset,
                    }
                end,
            })
        end,
    },
}
"#,
    );
    let loaded = load(
        Some(&init),
        bundled(&[
            ("cached/exact.lua", r#"return {}"#),
            ("preset/loaded.lua", r#"return { value = "embedded" }"#),
        ]),
    )
    .await
    .unwrap();
    let probe = call_ok(
        &loaded,
        "cache-probe",
        "cache.check",
        CallbackKind::Export,
        vec![],
    )
    .await;
    assert_eq!(probe["same"], json!(true));
    assert_eq!(probe["relative_loaded"], json!(true));
    assert_eq!(probe["exact_same"], json!(true));
    assert_eq!(probe["exact_loaded"], json!(true));
    assert_eq!(probe["preset"], json!("preset"));
    assert_eq!(probe["preset_loaded"], json!(true));
}

#[tokio::test]
async fn preload_takes_priority_over_mote_searcher() {
    let dir = tempfile::tempdir().unwrap();
    write_file(dir.path(), "preload.lua", r#"return { value = "file" }"#);
    let init = write_file(
        dir.path(),
        "init.lua",
        r#"
package.path = ""
package.cpath = ""
package.preload["pkg/preload.lua"] = function()
    return { value = "preload-exact" }
end
package.preload["./preload.lua"] = function()
    return { value = "preload-relative" }
end
local exact = require("pkg/preload.lua")
local relative = require("./preload.lua")
return {
    {
        name = "preload-probe",
        setup = function()
            mote.extensions.export("preload", {
                check = function()
                    return {
                        exact = exact.value,
                        relative = relative.value,
                    }
                end,
            })
        end,
    },
}
"#,
    );
    let loaded = load(
        Some(&init),
        bundled(&[("pkg/preload.lua", r#"return { value = "embedded" }"#)]),
    )
    .await
    .unwrap();
    let probe = call_ok(
        &loaded,
        "preload-probe",
        "preload.check",
        CallbackKind::Export,
        vec![],
    )
    .await;
    assert_eq!(probe["exact"], json!("preload-exact"));
    assert_eq!(probe["relative"], json!("preload-relative"));
}

#[tokio::test]
async fn relative_source_wins_over_package_path_candidate() {
    let dir = tempfile::tempdir().unwrap();
    write_file(
        dir.path(),
        "shadow.lua",
        r#"return { value = "relative-source" }"#,
    );
    write_file(
        dir.path(),
        "shadow.lua.lua",
        r#"return { value = "package-path" }"#,
    );
    let init_text = format!(
        r#"
package.path = "{}/?.lua"
package.cpath = ""
local shadow = require("./shadow.lua")
return {{
    {{
        name = "shadow-probe",
        setup = function()
            mote.extensions.export("shadow", {{
                check = function() return shadow.value end,
            }})
        end,
    }},
}}
"#,
        dir.path().display()
    );
    let init = write_file(dir.path(), "init.lua", &init_text);
    let loaded = load(Some(&init), bundled(&[])).await.unwrap();
    let probe = call_ok(
        &loaded,
        "shadow-probe",
        "shadow.check",
        CallbackKind::Export,
        vec![],
    )
    .await;
    assert_eq!(probe, json!("relative-source"));
}

#[tokio::test]
async fn malformed_modules_report_errors_without_fallback() {
    let dir = tempfile::tempdir().unwrap();
    write_file(dir.path(), "broken.lua", "return {");
    write_file(
        dir.path(),
        "broken.lua.lua",
        r#"return { value = "package-path" }"#,
    );
    let init_text = format!(
        r#"
package.path = "{}/?.lua"
package.cpath = ""
local embedded_ok, embedded_err = pcall(require, "broken/embedded.lua")
local relative_ok, relative_err = pcall(require, "./broken.lua")
return {{
    {{
        name = "malformed-probe",
        setup = function()
            mote.extensions.export("malformed", {{
                check = function()
                    return {{
                        embedded_ok = embedded_ok,
                        embedded_error = tostring(embedded_err),
                        embedded_loaded = package.loaded["broken/embedded.lua"] ~= nil,
                        relative_ok = relative_ok,
                        relative_error = tostring(relative_err),
                        relative_loaded = package.loaded["./broken.lua"] ~= nil,
                    }}
                end,
            }})
        end,
    }},
}}
"#,
        dir.path().display()
    );
    let init = write_file(dir.path(), "init.lua", &init_text);
    let loaded = load(Some(&init), bundled(&[("broken/embedded.lua", "return {")]))
        .await
        .unwrap();
    let probe = call_ok(
        &loaded,
        "malformed-probe",
        "malformed.check",
        CallbackKind::Export,
        vec![],
    )
    .await;
    assert_eq!(probe["embedded_ok"], json!(false));
    let embedded_error = probe["embedded_error"].as_str().unwrap();
    assert!(
        embedded_error.contains("require 'broken/embedded.lua' failed"),
        "{embedded_error}"
    );
    assert!(!embedded_error.contains("package-path"), "{embedded_error}");
    assert_eq!(probe["embedded_loaded"], json!(false));
    assert_eq!(probe["relative_ok"], json!(false));
    let relative_error = probe["relative_error"].as_str().unwrap();
    assert!(
        relative_error.contains("require './broken.lua' failed"),
        "{relative_error}"
    );
    assert!(!relative_error.contains("package-path"), "{relative_error}");
    assert_eq!(probe["relative_loaded"], json!(false));
}
