//! Focused offline invariants for the bundled reversible-memory modules.

use mlua::{Lua, Table};

#[path = "support/lua_api.rs"]
mod lua_api;
use lua_api::api_table;

const BLOCKS: &str = include_str!("../plugins/memory/blocks.lua");
const PROJECTION: &str = include_str!("../plugins/memory/projection.lua");
const TOOLS: &str = include_str!("../plugins/memory/tools.lua");
const DESCRIBE: &str = include_str!("../plugins/memory/describe.lua");
const PRESENTATION: &str = include_str!("../plugins/memory/presentation.lua");
const SEARCH: &str = include_str!("../plugins/memory/search.lua");

fn fixture() -> (Lua, Table, Table, Table) {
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
        package.preload['./projection.lua'] = function() return assert(load(projection_source))() end
        package.preload['./search.lua'] = function() return assert(load(search_source))() end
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
            lua.create_function(|_, message: Table| {
                let entry: Table = message.get("entry").unwrap_or_else(|_| message.clone());
                let kind: String = entry.get("kind").unwrap_or_default();
                Ok(if kind == "tool" || kind == "user" {
                    100
                } else {
                    1
                })
            })
            .unwrap(),
        )
        .unwrap();
    tokens
        .set(
            "estimate",
            lua.create_function(|_, text: String| Ok(text.len().div_ceil(4)))
                .unwrap(),
        )
        .unwrap();
    mote.set("tokens", tokens).unwrap();
    let history = lua.create_table().unwrap();
    history
        .set("bound", lua.create_function(|_, ()| Ok(6)).unwrap())
        .unwrap();
    history
        .set(
            "latest",
            lua.create_function(|_, (_owner, _key): (String, String)| Ok(mlua::Value::Nil))
                .unwrap(),
        )
        .unwrap();
    history
        .set(
            "boundaries",
            lua.create_function(|lua, records: Table| {
                let result = lua.create_table()?;
                for i in 1..=records.raw_len() {
                    result.set(i, true)?;
                }
                Ok(result)
            })
            .unwrap(),
        )
        .unwrap();
    let records = lua.create_table().unwrap();
    let code =
        "fn refresh() {\n\tlet token = \"refresh_token\";\n\tassert_eq!(token, expected);\n}\n";
    for (pos, entry) in [
        (1, r#"{kind='user', text='Investigate'}"#),
        (
            2,
            r#"{kind='assistant', reply={text='trace', calls={{id='a'},{id='b'}}}}"#,
        ),
        (
            3,
            &format!("{{kind='tool', outcome={{content={:?}}}}}", code),
        ),
        (
            4,
            &format!(
                "{{kind='tool',outcome={{content={:?}}}}}",
                "oversized-evidence-".repeat(80)
            ),
        ),
        (5, r#"{kind='user', text='next'}"#),
        (6, r#"{kind='assistant', reply={text='active', calls={}}}"#),
    ] {
        let record: Table = lua
            .load(format!("return {{pos={pos},entry={entry}}}"))
            .eval()
            .unwrap();
        records.set(pos, record).unwrap();
    }
    history
        .set(
            "read",
            lua.create_function(move |lua, (first, last): (usize, usize)| {
                let out = lua.create_table()?;
                let mut n = 1;
                for pos in first..=last {
                    if let Ok(record) = records.get::<Table>(pos) {
                        out.set(n, record)?;
                        n += 1;
                    }
                }
                Ok(out)
            })
            .unwrap(),
        )
        .unwrap();
    let checkpoint_state = lua.create_table().unwrap();
    let latest_state = checkpoint_state.clone();
    history
        .set(
            "latest",
            lua.create_function(move |_, (_owner, _key): (String, String)| {
                latest_state.get::<mlua::Value>("record")
            })
            .unwrap(),
        )
        .unwrap();
    let state = checkpoint_state.clone();
    history
        .set(
            "record_extension",
            lua.create_function(move |lua, (kind, payload): (String, Table)| {
                let entry = lua.create_table()?;
                entry.set("kind", "extension")?;
                entry.set("owner", "mote.memory")?;
                entry.set("entry_kind", kind)?;
                entry.set("payload", payload)?;
                let record = lua.create_table()?;
                record.set("pos", 7)?;
                record.set("entry", entry)?;
                state.set("record", record)?;
                Ok(())
            })
            .unwrap(),
        )
        .unwrap();
    mote.set("history", history.clone()).unwrap();
    let factory: mlua::Function = lua.load(BLOCKS).eval().unwrap();
    let opts = lua.create_table().unwrap();
    for name in [
        "preserve_recent_messages",
        "preserve_recent_tokens",
        "min_range_chars",
        "min_summary_chars",
    ] {
        opts.set(name, 0).unwrap();
    }
    let blocks: Table = factory.call((mote.clone(), opts)).unwrap();
    (lua, mote, blocks, history)
}

#[test]
fn b01_projection_keeps_numeric_positions_and_does_not_mutate_sources() {
    let (lua, mote, blocks, _history) = fixture();
    let projection: Table = lua.load(PROJECTION).eval().unwrap();
    let build: mlua::Function = projection.get("build").unwrap();
    let view: Table = lua.load("return {records={{pos=41,entry={kind='extension',owner='x'}},{pos=42,entry={kind='user',text='hello'}},{pos=59,entry={kind='tool',outcome={id='t',content='result'}}}},blocks={{id='b3',first=42,last=58,topic='x',summary='summary',children={}}},edges={}} ").eval().unwrap();
    let records: Table = view.get("records").unwrap();
    let before: String = lua
        .load("return tostring(...) ")
        .call(records.clone())
        .unwrap();
    let (items, refs, _cost): (Table, Table, i64) = build
        .call((mote.clone(), blocks.clone(), view, ""))
        .unwrap();
    assert_eq!(items.raw_len(), 3);
    assert_eq!(refs.get::<Table>(1).unwrap().get::<i64>("pos").unwrap(), 58);
    assert_eq!(
        refs.get::<Table>(1).unwrap().get::<i64>("first").unwrap(),
        42
    );
    assert_eq!(
        refs.get::<Table>(1).unwrap().get::<i64>("depth").unwrap(),
        1
    );
    let block_message: Table = items.get::<Table>(1).unwrap().get("message").unwrap();
    assert!(
        block_message
            .get::<Table>("entry")
            .unwrap()
            .get::<String>("text")
            .unwrap()
            .starts_with(
                "<mem tokens=\"100\" type=\"block\" range=\"42-58\" depth=\"1\">b3</mem>\n"
            )
    );
    assert_eq!(refs.get::<Table>(2).unwrap().get::<i64>("pos").unwrap(), 42);
    assert_eq!(refs.get::<Table>(3).unwrap().get::<i64>("pos").unwrap(), 59);
    assert!(refs.get::<Table>(3).unwrap().get::<bool>("tagged").unwrap());
    let user: Table = items.get(2).unwrap();
    assert_eq!(user.get::<String>("kind").unwrap(), "history");
    assert_eq!(user.get::<i64>("first").unwrap(), 42);
    assert_eq!(
        user.get::<String>("prefix").unwrap(),
        "<mem tokens=\"100\" type=\"user\">42</mem>\n"
    );
    assert_eq!(
        before,
        lua.load("return tostring(...)")
            .call::<String>(records)
            .unwrap()
    );
    let feedback_view: Table = lua.load("return {records={{pos=9,entry={kind='extension',entry_kind='workflow.feedback',payload={feedback='keep this'}}}},blocks={},edges={}} ").eval().unwrap();
    let (feedback_items, feedback_refs, _): (Table, Table, i64) =
        build.call((mote, blocks, feedback_view, "")).unwrap();
    assert_eq!(
        feedback_items
            .get::<Table>(1)
            .unwrap()
            .get::<Table>("message")
            .unwrap()
            .get::<String>("text")
            .unwrap(),
        "Workflow feedback: keep this"
    );
    assert_eq!(
        feedback_refs
            .get::<Table>(1)
            .unwrap()
            .get::<i64>("pos")
            .unwrap(),
        9
    );
}

#[test]
fn b02_candidates_keep_small_manual_fold_path_and_recommendation_thresholds() {
    let (lua, _mote, blocks, _history) = fixture();
    // An active-user range remains rejected by compress; recommendations never claim it.
    let candidates: mlua::Function = blocks.get("candidates").unwrap();
    let view: Table = lua.load("local r={}; for i=1,3 do r[i]={pos=i,entry={kind='tool',outcome={content=string.rep('x',2500)}}} end; return {records=r,blocks={},edges={[0]=true,[1]=true,[2]=true,[3]=true}}").eval().unwrap();
    let result: Table = candidates.call(view).unwrap();
    let spans: Table = result.get("spans").unwrap();
    assert_eq!(spans.raw_len(), 1);
    let span: Table = spans.get(1).unwrap();
    assert_eq!(span.get::<i64>("tier").unwrap(), 1);
    assert_eq!(span.get::<i64>("chars").unwrap(), 7500);
    assert_eq!(span.get::<i64>("tokens").unwrap(), 300);
}

#[test]
fn b03_tier_candidates_only_join_adjacent_whole_blocks() {
    let (lua, _mote, blocks, _history) = fixture();
    let candidates: mlua::Function = blocks.get("candidates").unwrap();
    let view: Table = lua.load("return {records={},edges={[0]=true,[4]=true},blocks={{id='a',first=1,last=2,topic='a',summary='A',children={}},{id='b',first=3,last=4,topic='b',summary='B',children={}},{id='c',first=6,last=7,topic='c',summary='C',children={}}}} ").eval().unwrap();
    let result: Table = candidates.call(view).unwrap();
    let spans: Table = result.get("spans").unwrap();
    assert_eq!(spans.raw_len(), 1);
    let span: Table = spans.get(1).unwrap();
    assert_eq!(span.get::<i64>("tier").unwrap(), 2);
    assert_eq!(span.get::<i64>("first").unwrap(), 1);
    assert_eq!(span.get::<i64>("last").unwrap(), 4);
    assert_eq!(
        result
            .get::<Table>("counts")
            .unwrap()
            .get::<i64>(2)
            .unwrap(),
        2
    );
}

#[test]
fn b02_closed_tool_group_protection_matches_compress_validation() {
    let (lua, _mote, blocks, history) = fixture();
    let candidates: mlua::Function = blocks.get("candidates").unwrap();
    let view: Table = lua.load("return {records={{pos=1,entry={kind='assistant',reply={text=string.rep('x',2500),calls={{id='c'}}}}},{pos=2,entry={kind='user',text=string.rep('y',2500)}}},blocks={},edges={[0]=true,[2]=true}} ").eval().unwrap();
    let result: Table = candidates.call(view.clone()).unwrap();
    assert_eq!(result.get::<Table>("spans").unwrap().raw_len(), 0);
    let protected: Table = result.get("protected").unwrap();
    assert!(
        protected
            .pairs::<i64, Table>()
            .any(|row| row.unwrap().1.get::<String>("reason").unwrap() == "group")
    );
    history
        .set(
            "boundaries",
            lua.create_function(|lua, records: Table| {
                let out = lua.create_table()?;
                for i in 1..=records.raw_len() {
                    out.set(i, i >= 2)?;
                }
                Ok(out)
            })
            .unwrap(),
        )
        .unwrap();
    let compress: mlua::Function = blocks.get("compress").unwrap();
    let args: Table = lua
        .load("return {ranges={{first=1,last=1,topic='partial',summary='small manual fold'}}}")
        .eval()
        .unwrap();
    let (value, error): (mlua::Value, String) = compress.call(args).unwrap();
    assert!(matches!(value, mlua::Value::Nil));
    assert!(error.contains("boundary"), "{error}");
}

#[test]
fn b03_t2_bridges_metadata_only_gap_and_compress_accepts_full_span() {
    let (lua, _mote, blocks, history) = fixture();
    let checkpoint: Table = lua.load("return {pos=7,entry={kind='extension',owner='mote.memory',entry_kind='checkpoint',payload={version=1,blocks={{id='b1',first=1,last=2,topic='a',summary='A',children={}},{id='b2',first=4,last=5,topic='b',summary='B',children={}}}}}} ").eval().unwrap();
    history
        .set(
            "latest",
            lua.create_function(move |_, (_owner, _key): (String, String)| Ok(checkpoint.clone()))
                .unwrap(),
        )
        .unwrap();
    history.set("read", lua.create_function(|lua, (first, last): (usize, usize)| {
        let out = lua.create_table()?;
        if first <= 3 && last >= 3 { out.set(1, lua.load("return {pos=3,entry={kind='extension',owner='other',entry_kind='metadata',payload={}}}").eval::<Table>()?)?; }
        if first <= 6 && last >= 6 { out.set(out.raw_len() + 1, lua.load("return {pos=6,entry={kind='assistant',reply={text='later'}}}").eval::<Table>()?)?; }
        Ok(out)
    }).unwrap()).unwrap();
    let candidates: mlua::Function = blocks.get("candidates").unwrap();
    let view: Table = blocks
        .get::<mlua::Function>("view")
        .unwrap()
        .call(())
        .unwrap();
    let result: Table = candidates.call(view).unwrap();
    let spans: Table = result.get("spans").unwrap();
    let t2: Option<Table> = spans
        .pairs::<i64, Table>()
        .filter_map(|row| row.ok().map(|(_, span)| span))
        .find(|span| span.get::<i64>("tier").unwrap() == 2);
    let span = t2.expect("B03 metadata-only gap must yield T2 candidate");
    assert_eq!(span.get::<i64>("first").unwrap(), 1);
    assert_eq!(span.get::<i64>("last").unwrap(), 5);
    let compress: mlua::Function = blocks.get("compress").unwrap();
    let args: Table = lua.load("return {ranges={{first=1,last=5,topic='combined',summary='Combined concise summary'}}}").eval().unwrap();
    let (receipt, error): (mlua::Value, mlua::Value) = compress.call(args).unwrap();
    assert!(matches!(receipt, mlua::Value::Table(_)), "{error:?}");
}

#[test]
fn b03_t3_uses_only_projected_roots_not_archived_children() {
    let (lua, _mote, blocks, _history) = fixture();
    let candidates: mlua::Function = blocks.get("candidates").unwrap();
    let view: Table = lua.load("return {records={},edges={[0]=true,[4]=true},blocks={{id='a',first=1,last=2,topic='a',summary='A',children={{id='archived-a',first=1,last=1,topic='old',summary='old A',children={}}}},{id='b',first=3,last=4,topic='b',summary='B',children={{id='archived-b',first=3,last=3,topic='old',summary='old B',children={}}}}}} ").eval().unwrap();
    let result: Table = candidates.call(view).unwrap();
    let spans: Table = result.get("spans").unwrap();
    assert_eq!(spans.raw_len(), 1);
    let span: Table = spans.get(1).unwrap();
    assert_eq!(span.get::<i64>("tier").unwrap(), 3);
    assert_eq!(span.get::<i64>("first").unwrap(), 1);
    assert_eq!(span.get::<i64>("last").unwrap(), 4);
    assert_eq!(
        result
            .get::<Table>("counts")
            .unwrap()
            .get::<i64>(2)
            .unwrap(),
        0
    );
}

#[test]
fn active_and_recent_ranges_are_protected_and_invalid_batch_is_atomic() {
    let (lua, _mote, blocks, _history) = fixture();
    let compress: mlua::Function = blocks.get("compress").unwrap();
    let active: mlua::Table = lua.load("return {ranges={{first=1,last=5,topic='test',summary='A sufficiently concise summary.'}}}").eval().unwrap();
    let (value, error): (mlua::Value, String) = compress.call(active).unwrap();
    assert!(matches!(value, mlua::Value::Nil));
    assert!(error.contains("active user request"), "{error}");

    let overlap: mlua::Table = lua.load("return {ranges={{first=2,last=3,topic='a',summary='summary a'},{first=3,last=4,topic='b',summary='summary b'}}}").eval().unwrap();
    let (value, error): (mlua::Value, String) = compress.call(overlap).unwrap();
    assert!(matches!(value, mlua::Value::Nil));
    assert!(error.contains("overlap"), "{error}");
}

#[test]
fn checkpoint_write_failure_is_reported_without_claiming_a_fold() {
    let (lua, mote, blocks, _history) = fixture();
    let history = mote.get::<Table>("history").unwrap();
    history
        .set(
            "record_extension",
            lua.create_function(
                |_, (_kind, _payload): (String, Table)| -> mlua::Result<()> {
                    Err(mlua::Error::RuntimeError(
                        "simulated interrupted checkpoint write".into(),
                    ))
                },
            )
            .unwrap(),
        )
        .unwrap();
    let compress: mlua::Function = blocks.get("compress").unwrap();
    let args: Table = lua
        .load("return {ranges={{first=2,last=3,topic='trace',summary='A concise trace summary.'}}}")
        .eval()
        .unwrap();
    let (value, error): (mlua::Value, String) = compress.call(args).unwrap();
    assert!(matches!(value, mlua::Value::Nil));
    assert!(error.contains("interrupted checkpoint write"), "{error}");
}

#[test]
fn multi_result_tool_group_cannot_be_split_and_malformed_checkpoint_is_rejected() {
    let (lua, _mote, blocks, history) = fixture();
    history
        .set(
            "boundaries",
            lua.create_function(|lua, records: Table| {
                let result = lua.create_table()?;
                for i in 1..=records.raw_len() {
                    result.set(i, i >= 3)?;
                }
                Ok(result)
            })
            .unwrap(),
        )
        .unwrap();
    let compress: mlua::Function = blocks.get("compress").unwrap();
    let split: Table = lua
        .load("return {ranges={{first=2,last=3,topic='trace',summary='A trace summary.'}}}")
        .eval()
        .unwrap();
    let (value, error): (mlua::Value, String) = compress.call(split).unwrap();
    assert!(matches!(value, mlua::Value::Nil));
    assert!(error.contains("boundary"), "{error}");

    let malformed: Table = lua.load("return {pos=7,entry={kind='extension',owner='mote.memory',entry_kind='checkpoint',payload={version=1,blocks={{id='bad',first=2,last=3,topic='x',summary='x',children='not-an-array'}}}}}").eval().unwrap();
    let malformed_for_latest = malformed.clone();
    history
        .set(
            "latest",
            lua.create_function(move |_, (_owner, _key): (String, String)| {
                Ok(malformed_for_latest.clone())
            })
            .unwrap(),
        )
        .unwrap();
    let load: mlua::Function = blocks.get("load").unwrap();
    let (value, error): (mlua::Value, String) = load.call(()).unwrap();
    assert!(matches!(value, mlua::Value::Nil));
    assert!(error.contains("malformed checkpoint block"), "{error}");

    let missing_blocks: Table = lua.load("return {pos=8,entry={kind='extension',owner='mote.memory',entry_kind='checkpoint',payload={version=1}}}").eval().unwrap();
    history
        .set(
            "latest",
            lua.create_function(move |_, (_owner, _key): (String, String)| {
                Ok(missing_blocks.clone())
            })
            .unwrap(),
        )
        .unwrap();
    let (value, error): (mlua::Value, String) = load.call(()).unwrap();
    assert!(matches!(value, mlua::Value::Nil));
    assert!(error.contains("blocks/children must be arrays"), "{error}");
}

#[test]
fn nested_checkpoint_is_loaded_and_revision_requires_exact_range() {
    let (lua, _mote, blocks, history) = fixture();
    let checkpoint: Table = lua.load("return {pos=7,entry={kind='extension',owner='mote.memory',entry_kind='checkpoint',payload={version=1,blocks={{id='b1',first=2,last=4,topic='outer',summary='outer summary',children={{id='b2',first=2,last=3,topic='inner',summary='inner summary',children={}}}}}}}}").eval().unwrap();
    let saved = checkpoint.clone();
    history
        .set(
            "latest",
            lua.create_function(move |_, (_owner, _key): (String, String)| Ok(saved.clone()))
                .unwrap(),
        )
        .unwrap();
    let load: mlua::Function = blocks.get("load").unwrap();
    let (loaded, _): (Table, mlua::Value) = load.call(()).unwrap();
    let roots: Table = loaded.get("blocks").unwrap();
    let parent: Table = roots.get(1).unwrap();
    let children: Table = parent.get("children").unwrap();
    let child: Table = children.get(1).unwrap();
    assert_eq!(child.get::<String>("id").unwrap(), "b2");

    let compress: mlua::Function = blocks.get("compress").unwrap();
    let changed: Table = lua.load("return {ranges={{first=2,last=3,block_id='b1',topic='outer',summary='revised summary'}}}").eval().unwrap();
    let (value, error): (mlua::Value, String) = compress.call(changed).unwrap();
    assert!(matches!(value, mlua::Value::Nil));
    assert!(error.contains("exact range"), "{error}");
}

#[test]
fn successful_fold_persists_nested_tier_and_exact_range_revision() {
    let (lua, _mote, blocks, _history) = fixture();
    let compress: mlua::Function = blocks.get("compress").unwrap();
    let fold: Table = lua
        .load("return {ranges={{first=2,last=3,topic='trace',summary='First tier summary.'}}}")
        .eval()
        .unwrap();
    let (receipt, _): (Table, mlua::Value) = compress.call(fold).unwrap();
    let receipt_blocks: Table = receipt.get("blocks").unwrap();
    let folded: Table = receipt_blocks.get(1).unwrap();
    assert_eq!(folded.get::<String>("id").unwrap(), "b1");

    let parent: Table = lua
        .load("return {ranges={{first=2,last=4,topic='outer',summary='Combined summary.'}}}")
        .eval()
        .unwrap();
    let (receipt, _): (Table, mlua::Value) = compress.call(parent).unwrap();
    let parent_blocks: Table = receipt.get("blocks").unwrap();
    let nested: Table = parent_blocks.get(1).unwrap();
    let children: Table = nested.get("children").unwrap();
    assert_eq!(
        children
            .get::<Table>(1)
            .unwrap()
            .get::<String>("id")
            .unwrap(),
        "b1"
    );
}

#[test]
fn successful_compression_returns_savings_and_notifies_optional_runtime_only_after_commit() {
    let (lua, _mote, blocks, _history) = fixture();
    let direct: mlua::Function = blocks.get("compress").unwrap();
    let valid: Table = lua
        .load("return {ranges={{first=2,last=3,topic='trace',summary='Concise trace.'}}}")
        .eval()
        .unwrap();
    let result: Table = direct.call(valid).unwrap();
    let folds: Table = result.get("folds").unwrap();
    let fold: Table = folds.get(1).unwrap();
    assert_eq!(fold.get::<i64>("first").unwrap(), 2);
    assert_eq!(fold.get::<i64>("last").unwrap(), 3);
    assert_eq!(fold.get::<i64>("tier").unwrap(), 1);
    let source: i64 = fold.get("source").unwrap();
    let summary: i64 = fold.get("summary").unwrap();
    assert!(source > summary);
    assert_eq!(fold.get::<i64>("saved").unwrap(), source - summary);

    let (lua, mote, blocks, _history) = fixture();
    let registry = lua.create_table().unwrap();
    let registry_handle = registry.clone();
    api_table(&lua, &mote, "tools")
        .set(
            "register",
            lua.create_function(move |_, spec: Table| {
                registry_handle.set(
                    spec.get::<String>("name")?,
                    spec.get::<mlua::Function>("execute")?,
                )?;
                Ok(())
            })
            .unwrap(),
        )
        .unwrap();
    api_table(&lua, &mote, "commands")
        .set(
            "register",
            lua.create_function(|_, _: mlua::MultiValue| Ok(()))
                .unwrap(),
        )
        .unwrap();
    let callback_state = lua.create_table().unwrap();
    callback_state.set("count", 0).unwrap();
    let state = callback_state.clone();
    let runtime = lua.create_table().unwrap();
    runtime
        .set(
            "record_fold",
            lua.create_function(
                move |_, (_call, _result): (Table, Table)| -> mlua::Result<()> {
                    let count: i64 = state.get("count")?;
                    state.set("count", count + 1)?;
                    Err(mlua::Error::RuntimeError("fixture callback failure".into()))
                },
            )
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
        .call::<()>((
            mote.clone(),
            lua.create_table().unwrap(),
            blocks.clone(),
            runtime,
        ))
        .unwrap();
    let execute: mlua::Function = registry.get("memory_compress").unwrap();
    let bad: Table = lua
        .load("return {args={ranges={{first=1,last=5,topic='bad',summary='bad'}}}}")
        .eval()
        .unwrap();
    let rejected: String = execute.call(bad).unwrap();
    assert!(rejected.starts_with("Compression failed:"));
    assert_eq!(callback_state.get::<i64>("count").unwrap(), 0);
    let good: Table = lua
        .load("return {args={ranges={{first=2,last=3,topic='trace',summary='Concise trace.'}}}}")
        .eval()
        .unwrap();
    let receipt: String = execute.call(good).unwrap();
    assert!(receipt.contains("Compressed blocks:"));
    assert_eq!(callback_state.get::<i64>("count").unwrap(), 1);
}

#[test]
fn rejected_compression_shows_bounded_fresh_alternatives_without_side_effects() {
    let (lua, mote, blocks, history) = fixture();
    let view: Table = lua.load("local r={}; for i=1,3 do r[i]={pos=i,entry={kind='tool',outcome={content=string.rep('x',2500)}}} end; return {records=r,blocks={},edges={[0]=true,[3]=true}}").eval().unwrap();
    blocks
        .set(
            "view",
            lua.create_function(move |_, ()| Ok(view.clone())).unwrap(),
        )
        .unwrap();
    let registry = lua.create_table().unwrap();
    let target = registry.clone();
    api_table(&lua, &mote, "tools")
        .set(
            "register",
            lua.create_function(move |_, spec: Table| {
                target.set(
                    spec.get::<String>("name")?,
                    spec.get::<mlua::Function>("execute")?,
                )?;
                Ok(())
            })
            .unwrap(),
        )
        .unwrap();
    api_table(&lua, &mote, "commands")
        .set(
            "register",
            lua.create_function(|_, _: mlua::MultiValue| Ok(()))
                .unwrap(),
        )
        .unwrap();
    let runtime = lua.create_table().unwrap();
    runtime
        .set(
            "record_fold",
            lua.create_function(|_, (_call, _result): (Table, Table)| -> mlua::Result<()> {
                Err(mlua::Error::RuntimeError(
                    "must not run on rejected compress".into(),
                ))
            })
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
        .call::<()>((mote, lua.create_table().unwrap(), blocks, runtime))
        .unwrap();
    let compress: mlua::Function = registry.get("memory_compress").unwrap();
    let call: Table = lua
        .load("return {args={ranges={{first=99,last=100,topic='stale',summary='stale'}}}}")
        .eval()
        .unwrap();
    let message: String = compress.call(call).unwrap();
    assert!(
        message.contains("Compression failed: invalid compression range"),
        "{message}"
    );
    assert!(message.contains("Current alternative T1 1–3"), "{message}");
    assert!(
        message.len() < 500,
        "unbounded rejection response: {} bytes",
        message.len()
    );
    assert!(history.get::<mlua::Value>("record").unwrap().is_nil());
}

#[test]
fn recall_preserves_multiline_code_and_bounds_pages() {
    let (lua, mote, blocks, _history) = fixture();
    let block: Table = lua
        .load("return {id='b1',first=2,last=4,topic='code',summary='summary',children={{id='b2',first=2,last=3,topic='inner',summary='child-tier summary',children={}}}}")
        .eval()
        .unwrap();
    let roots = lua.create_table().unwrap();
    roots.set(1, block).unwrap();
    let data = lua.create_table().unwrap();
    data.set("blocks", roots.clone()).unwrap();
    blocks
        .set(
            "load",
            lua.create_function(move |_, ()| Ok((data.clone(), mlua::Value::Nil)))
                .unwrap(),
        )
        .unwrap();
    let status = lua.create_table().unwrap();
    status.set("available_tokens", 1000).unwrap();
    status.set("blocks", roots.clone()).unwrap();
    let status_handle = status.clone();
    blocks
        .set(
            "status",
            lua.create_function(move |_, ()| Ok(status.clone()))
                .unwrap(),
        )
        .unwrap();

    let tool_registry = lua.create_table().unwrap();
    let registry = tool_registry.clone();
    api_table(&lua, &mote, "tools")
        .set(
            "register",
            lua.create_function(move |_, spec: Table| {
                registry.set(
                    spec.get::<String>("name")?,
                    spec.get::<mlua::Function>("execute")?,
                )?;
                Ok(())
            })
            .unwrap(),
        )
        .unwrap();
    api_table(&lua, &mote, "commands")
        .set(
            "register",
            lua.create_function(|_, _: mlua::MultiValue| Ok(()))
                .unwrap(),
        )
        .unwrap();
    let module: Table = lua.load(TOOLS).eval().unwrap();
    let setup: mlua::Function = module.get("setup").unwrap();
    let opts = lua.create_table().unwrap();
    opts.set("recall_max_bytes", 512).unwrap();
    setup.call::<()>((mote.clone(), opts, blocks)).unwrap();
    let decompress: mlua::Function = tool_registry.get("memory_recall").unwrap();
    let default_recall: String = decompress
        .call(
            lua.load("return {args={block_id='b1'}}")
                .eval::<Table>()
                .unwrap(),
        )
        .unwrap();
    assert!(
        default_recall.contains("child-tier summary"),
        "{default_recall}"
    );
    assert!(
        !default_recall.contains("refresh_token"),
        "{default_recall}"
    );
    let rendered: String = decompress
        .call(
            lua.load("return {args={block_id='b1',full=true,page_size=1,offset=1}}")
                .eval::<Table>()
                .unwrap(),
        )
        .unwrap();
    assert!(
        rendered.contains(
            "fn refresh() {\n\tlet token = \"refresh_token\";\n\tassert_eq!(token, expected);\n}"
        ),
        "{rendered}"
    );
    assert!(
        rendered.contains("MORE: continue with offset=2"),
        "{rendered}"
    );
    let second: String = decompress
        .call(
            lua.load("return {args={block_id='b1',full=true,page_size=1,offset=0}}")
                .eval::<Table>()
                .unwrap(),
        )
        .unwrap();
    assert!(second.contains("items=1; total_items=3"), "{second}");
    let oversized: String = decompress
        .call(
            lua.load("return {args={block_id='b1',full=true,offset=2,page_size=1}}")
                .eval::<Table>()
                .unwrap(),
        )
        .unwrap();
    assert!(
        oversized.contains("exceeds the recall output budget"),
        "{oversized}"
    );
    let huge: Table = lua.load("return {id='huge',first=1,last=2001,topic='bounded',summary='bounded search',children={}}").eval().unwrap();
    let huge_roots = lua.create_table().unwrap();
    huge_roots.set(1, huge).unwrap();
    status_handle.set("blocks", huge_roots).unwrap();
    let search: mlua::Function = tool_registry.get("memory_search").unwrap();
    let result: String = search
        .call(
            lua.load("return {args={query='never-matches'}}")
                .eval::<Table>()
                .unwrap(),
        )
        .unwrap();
    assert!(
        result.contains("INCOMPLETE: search cap reached; continue with first=2001"),
        "{result}"
    );
}

#[test]
fn default_limits_protect_recent_messages_and_reject_small_folds() {
    let (lua, mote, _blocks, _history) = fixture();
    let factory: mlua::Function = lua.load(BLOCKS).eval().unwrap();
    let blocks = |opts: &str| -> Table {
        let opts: Table = lua.load(format!("return {opts}")).eval().unwrap();
        factory.call((mote.clone(), opts)).unwrap()
    };
    let rejection = |blocks: &Table, last: usize, summary: String| -> String {
        let args: Table = lua
            .load(format!(
                "return {{ranges={{{{first=2,last={last},topic='t',summary='{summary}'}}}}}}"
            ))
            .eval()
            .unwrap();
        let compress: mlua::Function = blocks.get("compress").unwrap();
        let (result, error): (mlua::Value, Option<String>) = compress.call(args).unwrap();
        assert!(result.is_nil());
        error.unwrap()
    };
    let enough = "key fact ".repeat(8);
    let recent = blocks("{preserve_recent_tokens=0}");
    assert_eq!(
        rejection(&recent, 4, enough.clone()),
        "range touches protected recent work",
        "positions 4 to 6 are the last three messages"
    );
    assert!(rejection(&recent, 3, enough.clone()).starts_with("ranges too small"));
    assert!(rejection(&recent, 3, "short".into()).starts_with("summary too short"));
    assert!(rejection(&recent, 3, "x".repeat(20_001)).starts_with("summary too long"));
    let tokens = blocks("{preserve_recent_messages=0,preserve_recent_tokens=150}");
    assert_eq!(
        rejection(&tokens, 4, enough),
        "range touches protected recent work"
    );
}
