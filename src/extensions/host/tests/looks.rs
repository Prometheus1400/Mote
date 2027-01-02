use super::*;

#[tokio::test]
async fn set_look_accepts_ui_registrations_only() {
    let loaded = load(
            None,
            bundled(&[(
                "probe",
                r#"
mote.extensions.export("probe", {
    check = function()
        local refused = {
            { mote, "on" }, { mote.ui, "set_theme" }, { mote.extensions, "use" }, { mote.extensions, "export" },
        }
        -- Every function that registers something, wherever it is in the API.
        local function scan(into, passes)
            local function add(table, prefix)
                for name, value in pairs(table) do
                    if type(value) == "function" and name:match("^register") and not passes(prefix .. name) then
                        into[#into + 1] = { table, name }
                    end
                end
            end
            add(mote, "")
            for name, value in pairs(mote) do
                if type(value) == "table" then add(value, name .. ".") end
            end
        end
        -- Deny by default: a new one has to be added to REGISTRATIONS or named
        -- here as presentation.
        local presentation = {
            ["ui.register_composer"] = true, ["ui.register_messages"] = true, ["ui.register_agent_message"] = true, ["ui.register_tools"] = true,
            ["ui.register_tool_group"] = true, ["ui.register_startup"] = true, ["ui.register_status"] = true,
            ["ui.register_picker"] = true, ["ui.register_markdown"] = true, ["ui.register_transcript"] = true,
            ["ui.register_notice"] = true, ["ui.register_shown"] = true, ["ui.register_layout"] = true,
            ["ui.register_view"] = true, ["ui.register_hidden_view"] = true, ["ui.register_tool_detail"] = true,
            ["ui.register_tool_display"] = true, ["tools.register_detail"] = true,
        }
        scan(refused, function(name) return presentation[name] end)
        local failures = {}
        mote.ui.set_look(function()
            for _, entry in ipairs(refused) do
                local ok, err = pcall(entry[1][entry[2]])
                if ok or not tostring(err):find("not allowed inside mote.ui.set_look", 1, true) then
                    failures[#failures + 1] = entry[2] .. ": " .. tostring(err)
                end
            end
            local ok, err = pcall(mote.ui.set_look, nil)
            if ok or not tostring(err):find("cannot be nested", 1, true) then
                failures[#failures + 1] = "nesting: " .. tostring(err)
            end
        end)
        -- Awaiting is an error, and the next call still works.
        local awaited = pcall(mote.ui.set_look, function() mote.history.read(1, 1) end)
        if awaited then failures[#failures + 1] = "awaited" end
        mote.ui.set_look(nil)
        local wrong, message = pcall(mote.ui.set_look, "not a function")
        if wrong or not tostring(message):find("function or nil", 1, true) then
            failures[#failures + 1] = "type: " .. tostring(message)
        end
        return table.concat(failures, "; ") .. " refused=" .. tostring(#refused)
    end,
})
"#,
            )]),
        )
        .await
        .unwrap();
    assert_eq!(
        probe(&loaded, "check", vec![]).await,
        json!(format!(" refused={}", REGISTRATIONS.len()))
    );
}

#[tokio::test]
async fn a_look_swaps_as_a_unit_and_keeps_its_place() {
    let dir = tempfile::tempdir().unwrap();
    let init = write_file(
        dir.path(),
        "init.lua",
        r#"return { "first", "probe", "later" }"#,
    );
    let loaded = load(
            Some(&init),
            bundled(&[
                (
                    "first",
                    r#"mote.ui.register_status(function() return "first" end)"#,
                ),
                (
                    "probe",
                    r#"
local function look(name)
    return function()
        mote.ui.register_status(function() return name end)
        mote.ui.register_picker(function() return name end)
        mote.ui.register_view({ id = name, area = "footer", render = function() return { lines = {} } end })
    end
end
mote.ui.register_composer(function() return "direct" end)
mote.ui.register_startup(function() return "direct" end)
mote.ui.set_look(look("one"))
mote.extensions.export("probe", {
    use = function(name)
        if name == "none" then
            mote.ui.set_look(nil)
        elseif name == "broken" then
            return (pcall(mote.ui.set_look, function()
                mote.ui.register_status(function() return "broken" end)
                error("no")
            end))
        elseif name == "composer" then
            mote.ui.set_look(function()
                mote.ui.register_composer(function() return "composer" end)
            end)
        else
            mote.ui.set_look(look(name))
        end
        return true
    end,
})
"#,
                ),
                (
                    "later",
                    r#"mote.ui.register_picker(function() return "later" end)"#,
                ),
            ]),
        )
        .await
        .unwrap();
    /// status, picker, composer, startup, view ids
    async fn state(loaded: &Loaded) -> [String; 5] {
        let views: Vec<String> = loaded
            .view_registrations()
            .iter()
            .map(|view| view.view_id.clone())
            .collect();
        [
            shown(loaded, "status").await,
            shown(loaded, "picker").await,
            shown(loaded, "composer").await,
            shown(loaded, "startup").await,
            views.join(","),
        ]
    }
    let one = ["one", "later", "direct", "direct", "one"];
    assert_eq!(state(&loaded).await, one);

    let revision = loaded.ui_revision();
    probe(&loaded, "use", vec![json!("two")]).await;
    assert!(loaded.ui_revision() > revision);
    assert_eq!(
        state(&loaded).await,
        ["two", "later", "direct", "direct", "two"]
    );

    // The look beats this owner's own setup registration while it lasts.
    probe(&loaded, "use", vec![json!("composer")]).await;
    assert_eq!(
        state(&loaded).await,
        ["first", "later", "composer", "direct", ""]
    );

    probe(&loaded, "use", vec![json!("one")]).await;
    assert_eq!(state(&loaded).await, one);
    assert_eq!(
        probe(&loaded, "use", vec![json!("broken")]).await,
        json!(false)
    );
    assert_eq!(state(&loaded).await, one);

    probe(&loaded, "use", vec![json!("none")]).await;
    assert_eq!(
        state(&loaded).await,
        ["first", "later", "direct", "direct", ""]
    );
}

#[tokio::test]
async fn a_failed_setup_leaves_no_look_behind() {
    let loaded = load(
        None,
        bundled(&[(
            "probe",
            r#"
mote.ui.set_look(function() mote.ui.register_status(function() return "x" end) end)
error("setup fails")
"#,
        )]),
    )
    .await
    .unwrap();
    assert!(
        loaded
            .ui_component(crate::extensions::host::UiSurface::Status)
            .is_none()
    );
}
