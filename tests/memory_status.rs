//! Offline status and cache inspection tests for bundled memory tools.
use mlua::{Lua, Table};

#[path = "support/lua_api.rs"]
mod lua_api;
use lua_api::api_table;

const TOOLS: &str = include_str!("../plugins/memory/tools.lua");
const DESCRIBE: &str = include_str!("../plugins/memory/describe.lua");
const PRESENTATION: &str = include_str!("../plugins/memory/presentation.lua");
const PROJECTION: &str = include_str!("../plugins/memory/projection.lua");
const SEARCH: &str = include_str!("../plugins/memory/search.lua");

fn fixture() -> (Lua, Table, Table, Table, Table) {
    let lua = Lua::new();
    lua.globals().set("describe_source", DESCRIBE).unwrap();
    lua.globals()
        .set("presentation_source", PRESENTATION)
        .unwrap();
    lua.globals().set("search_source", SEARCH).unwrap();
    lua.globals().set("projection_source", PROJECTION).unwrap();
    lua.load(r#"
        package.preload['./describe.lua'] = function() return assert(load(describe_source))() end
        package.preload['./presentation.lua'] = function() return assert(load(presentation_source))() end
        package.preload['./search.lua'] = function() return assert(load(search_source))() end
        package.preload['./projection.lua'] = function() return assert(load(projection_source))() end
    "#).exec().unwrap();
    let mote = lua.create_table().unwrap();
    mote.set("null", false).unwrap();
    let json = lua.create_table().unwrap();
    json.set(
        "array",
        lua.create_function(|lua, ()| Ok(lua.create_table()?))
            .unwrap(),
    )
    .unwrap();
    mote.set("json", json).unwrap();
    let tokens = lua.create_table().unwrap();
    tokens
        .set(
            "estimate_message",
            lua.create_function(|_, _: Table| Ok(10)).unwrap(),
        )
        .unwrap();
    tokens
        .set(
            "estimate",
            lua.create_function(|_, _: String| Ok(1)).unwrap(),
        )
        .unwrap();
    mote.set("tokens", tokens).unwrap();
    let history = lua.create_table().unwrap();
    history
        .set("bound", lua.create_function(|_, ()| Ok(10)).unwrap())
        .unwrap();
    history
        .set(
            "read",
            lua.create_function(|lua, (_first, _last): (i64, i64)| Ok(lua.create_table()?))
                .unwrap(),
        )
        .unwrap();
    mote.set("history", history.clone()).unwrap();
    let registry = lua.create_table().unwrap();
    let handle = registry.clone();
    api_table(&lua, &mote, "tools")
        .set(
            "register",
            lua.create_function(move |_, spec: Table| {
                handle.set(
                    spec.get::<String>("name")?,
                    spec.get::<mlua::Function>("execute")?,
                )?;
                Ok(())
            })
            .unwrap(),
        )
        .unwrap();
    let commands = lua.create_table().unwrap();
    let command_handle = commands.clone();
    api_table(&lua, &mote, "commands")
        .set(
            "register",
            lua.create_function(
                move |_, (name, callback, _opts): (String, mlua::Function, Table)| {
                    command_handle.set(name, callback)?;
                    Ok(())
                },
            )
            .unwrap(),
        )
        .unwrap();
    let blocks = lua.create_table().unwrap();
    let status = lua.load("return {blocks={{id='b1',first=1,last=3,topic='topic',summary='sum',children={}}},eligible={{first=4,last=8,tokens=500}},available_tokens=1000,protected_tokens=20,foldable_tokens=800,estimated_savings=300,provider_usage={input_tokens=900,cached_tokens=100}}").eval::<Table>().unwrap();
    blocks
        .set(
            "status",
            lua.create_function(move |_, ()| Ok(status.clone()))
                .unwrap(),
        )
        .unwrap();
    let view = lua.load("return {records={{pos=9,entry={kind='tool',outcome={content='json-only evidence'}}}},blocks={{id='b1',first=1,last=3,topic='topic',summary='sum',children={}}},edges={}}").eval::<Table>().unwrap();
    blocks
        .set(
            "view",
            lua.create_function(move |_, ()| Ok(view.clone())).unwrap(),
        )
        .unwrap();
    let candidate_data = lua
        .load("return {spans={{tier=1,first=4,last=8,tokens=500}}}")
        .eval::<Table>()
        .unwrap();
    blocks
        .set(
            "candidates",
            lua.create_function(move |_, _: Table| Ok(candidate_data.clone()))
                .unwrap(),
        )
        .unwrap();
    blocks
        .set(
            "token_cost",
            lua.create_function(|_, _record: Table| Ok(1)).unwrap(),
        )
        .unwrap();
    blocks
        .set(
            "summary_message",
            lua.create_function(|lua, _block: Table| {
                Ok(lua
                    .load("return {kind='conversation',entry={kind='user',text='summary'}}")
                    .eval::<Table>()?)
            })
            .unwrap(),
        )
        .unwrap();
    blocks
        .set(
            "load",
            lua.create_function(|_, ()| Ok(mlua::Value::Nil)).unwrap(),
        )
        .unwrap();
    let runtime = lua.create_table().unwrap();
    runtime.set("session_id", "s1").unwrap();
    let snapshot = lua.load("return {session_id='s1',through=10,facts={session_id='s1',through=10},decision={action='hold',reason='quiet'},refs={{pos=9,kind='tool',tokens=10,tagged=false}},candidates={spans={{tier=1,first=4,last=8,tokens=500}}}}").eval::<Table>().unwrap();
    runtime.set("snapshot", snapshot).unwrap();
    let report = lua.load("return {partial=true,input=1000,cached=700,output=20,new=100,repay=50,unknown=150,rows={{pos=9,input=1000,cached=700,output=20,new=100,repay=50,unknown=150}},folds={{pos=8,first=4,source=800,summary=100,repay=50,attribution='attributed'}}}").eval::<Table>().unwrap();
    runtime
        .set(
            "report",
            lua.create_function(move |_, _detail: String| Ok(report.clone()))
                .unwrap(),
        )
        .unwrap();
    let setup: mlua::Function = lua
        .load(TOOLS)
        .eval::<Table>()
        .unwrap()
        .get("setup")
        .unwrap();
    setup
        .call::<()>((mote, lua.create_table().unwrap(), blocks, runtime.clone()))
        .unwrap();
    (lua, registry, commands, runtime, history)
}

fn invoke(lua: &Lua, registry: &Table, name: &str, args: &str) -> String {
    let execute: mlua::Function = registry.get(name).unwrap();
    let call: Table = lua.load(format!("return {{args={args}}}")).eval().unwrap();
    execute.call(call).unwrap()
}

#[test]
fn g01_status_pages_ranges_and_shows_snapshot_refs_and_current_candidates() {
    let (lua, registry, _, _, _) = fixture();
    let result = invoke(
        &lua,
        &registry,
        "memory_status",
        "{scope='uncompressed',view='ranges',first=1,limit=1}",
    );
    assert!(
        result.contains(
            "Last preparation snapshot (historical): bound=10 session=s1 action=hold reason=quiet"
        ),
        "{result}"
    );
    let structured = invoke(
        &lua,
        &registry,
        "memory_status",
        "{scope='uncompressed',view='ranges',limit=20}",
    );
    assert!(
        structured.contains("pos=9 kind=tool tokens≈10 tagged=false"),
        "{structured}"
    );
    assert!(
        result.contains("Current numeric references (first=1 limit=1 total=2):"),
        "{result}"
    );
    assert!(result.contains("current ranges (first=1 limit=1 total=1):"));
    assert!(result.contains("T1 4–8 tokens≈500"));
    let messages = invoke(
        &lua,
        &registry,
        "memory_status",
        "{scope='uncompressed',view='messages'}",
    );
    assert!(messages.contains("position 9 (tool): json-only evidence"));
    let execute: mlua::Function = registry.get("memory_status").unwrap();
    let mismatched: Table = lua
        .load("return {session_id='other',args={}}")
        .eval()
        .unwrap();
    let hidden: String = execute.call(mismatched).unwrap();
    assert!(hidden.contains("Decision: unavailable"));
}

#[test]
fn g01_stale_snapshot_is_hidden_but_current_status_still_renders() {
    let (lua, registry, _, _, _) = fixture();
    // A session mismatch hides historical diagnostics without hiding fresh status.
    let execute: mlua::Function = registry.get("memory_status").unwrap();
    let stale_context: Table = lua
        .load("return {session_id='other',args={}}")
        .eval()
        .unwrap();
    let rendered: String = execute.call(stale_context).unwrap();
    assert!(rendered.contains("Decision: unavailable"));
    assert!(rendered.contains("Current alternatives (first=1 limit=20 total=1):"));
    let a = invoke(&lua, &registry, "memory_status", "{}");
    let b = invoke(&lua, &registry, "memory_status", "{}");
    assert_eq!(a, b);
}

#[test]
fn g01_last_preparation_survives_accepted_history_advance_but_future_bound_is_hidden() {
    let (lua, registry, _, runtime, history) = fixture();
    history
        .set("bound", lua.create_function(|_, ()| Ok(11)).unwrap())
        .unwrap();
    let result = invoke(&lua, &registry, "memory_status", "{}");
    assert!(result.contains("Last preparation snapshot (historical): bound=10"));
    assert!(result.contains("Current numeric references (first=1 limit=20 total=2):"));
    assert!(result.contains("Last preparation references (historical; first=1 limit=20 total=1):"));
    let future: Table = lua
        .load("return {session_id='s1',through=12,decision={action='send'}}")
        .eval()
        .unwrap();
    runtime.set("snapshot", future).unwrap();
    let hidden = invoke(&lua, &registry, "memory_status", "{}");
    assert!(hidden.contains("Decision: unavailable"));
}

#[test]
fn g01_every_status_collection_is_paged_and_large_cache_reports_are_capped() {
    let lua = Lua::new();
    let presentation: Table = lua.load(PRESENTATION).eval().unwrap();
    let status: Table = lua.load("local rows,refs,spans={}, {}, {}; for i=1,1000 do rows[i]={first=i,last=i,tokens=1}; refs[i]={pos=i,kind='tool',tokens=1,tagged=false}; spans[i]={tier=1,first=i,last=i,tokens=1} end; return {eligible=rows,refs=refs,candidates={spans=spans},records={},blocks={}}").eval().unwrap();
    let snapshot: Table = lua.load("local refs,targets={},{}; for i=1,1000 do refs[i]={pos=i,kind='tool',tokens=1,tagged=false}; targets[i]={tier=1,first=i,last=i,tokens=1} end; return {through=50,session_id='s',refs=refs,decision={action='send',reason='growth',targets=targets}}").eval().unwrap();
    let args: Table = lua.load("return {first=1,limit=1}").eval().unwrap();
    let rendered: String = presentation
        .get::<mlua::Function>("status")
        .unwrap()
        .call((snapshot, status, args))
        .unwrap();
    assert!(
        rendered.len() < 3000,
        "unbounded status output: {} bytes",
        rendered.len()
    );
    for section in [
        "current ranges",
        "historical targets",
        "current refs",
        "historical refs",
        "current alternatives",
    ] {
        assert!(
            rendered.contains(&format!("MORE {section}: continue with first=2 limit=1")),
            "{section}: {rendered}"
        );
    }

    let report: Table = lua.load("local rows,folds={},{}; for i=1,1000 do rows[i]={pos=i,input=1,cached=0,output=0,new=0,repay=0,unknown=1}; folds[i]={pos=i,first=i,last=i,source=2,summary=1,repay=0,attribution='unknown'} end; return {partial=true,input=1000,cached=0,output=0,new=0,repay=0,unknown=1000,rows=rows,folds=folds}").eval().unwrap();
    let cache: String = presentation
        .get::<mlua::Function>("cache")
        .unwrap()
        .call((report, "full", 100, 1))
        .unwrap();
    assert!(
        cache.len() < 1500,
        "unbounded cache output: {} bytes",
        cache.len()
    );
    assert!(cache.contains("pos=100"));
    assert!(cache.contains("MORE cache rows: continue with first=101 limit=1"));
    assert!(cache.contains("MORE cache folds: continue with first=101 limit=1"));
}

#[test]
fn g01_protected_reasons_and_topic_previews_are_bounded() {
    let lua = Lua::new();
    let presentation: Table = lua.load(PRESENTATION).eval().unwrap();
    let status: Table = lua.load("return {blocks={{id='b1',first=1,last=4,topic=string.rep('界',1000),summary='summary'},{id='b2',first=6,last=7,topic='next',summary='summary'}},eligible={},records={},refs={},candidates={spans={},protected={{first=9,last=11,tokens=12,reason='group'},{first=12,last=13,tokens=5,reason='recent'}}}}").eval().unwrap();
    let args: Table = lua
        .load("return {scope='compressed',first=1,limit=1}")
        .eval()
        .unwrap();
    let output: String = presentation
        .get::<mlua::Function>("status")
        .unwrap()
        .call((mlua::Value::Nil, status, args))
        .unwrap();
    assert!(output.contains("reason=group"));
    assert!(output.contains("MORE protected spans: continue with first=2 limit=1"));
    assert!(output.contains("MORE current ranges: continue with first=2 limit=1"));
    assert!(
        output.contains("..."),
        "long topic preview must mark truncation"
    );
    assert!(
        output.len() < 1500,
        "topic escaped its preview cap: {} bytes",
        output.len()
    );
}

#[test]
fn g01_cache_tool_and_command_share_summary_and_full_formatter() {
    let (lua, registry, commands, _, _) = fixture();
    let tool_summary = invoke(&lua, &registry, "memory_cache", "{detail='summary'}");
    let command: mlua::Function = commands.get("memory").unwrap();
    let ctx: Table = lua.load("return {args='cache'}").eval().unwrap();
    let command_summary: String = command.call(ctx).unwrap();
    assert_eq!(tool_summary, command_summary);
    assert!(tool_summary.contains("unknown"));
    assert!(tool_summary.contains("relative token-cost assumptions"));
    let full = invoke(&lua, &registry, "memory_cache", "{detail='full'}");
    let full_ctx: Table = lua.load("return {args='cache full'}").eval().unwrap();
    let command_full: String = command.call(full_ctx).unwrap();
    assert_eq!(full, command_full);
    assert!(full.contains("Rows (first=1 limit=80 total=1):"));
    assert!(full.contains("Folds (first=1 limit=80 total=1):"));
}
