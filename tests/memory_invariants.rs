//! Focused offline invariants for the bundled reversible-memory modules.

use mlua::{Lua, Table};

const BLOCKS: &str = include_str!("../bundled/memory/blocks.lua");
const TOOLS: &str = include_str!("../bundled/memory/tools.lua");
const PRESENTATION: &str = include_str!("../bundled/memory/presentation.lua");
const SEARCH: &str = include_str!("../bundled/memory/search.lua");

fn fixture() -> (Lua, Table, Table, Table) {
    let lua = Lua::new();
    lua.globals()
        .set("presentation_source", PRESENTATION)
        .unwrap();
    lua.globals().set("search_source", SEARCH).unwrap();
    lua.load(r#"
        package.preload['bundled.memory.presentation'] = function() return assert(load(presentation_source))() end
        package.preload['bundled.memory.search'] = function() return assert(load(search_source))() end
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
                entry.set("owner", "bundled.memory")?;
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
    opts.set("preserve_recent_tokens", 0).unwrap();
    let blocks: Table = factory.call((mote.clone(), opts)).unwrap();
    (lua, mote, blocks, history)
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

    let malformed: Table = lua.load("return {pos=7,entry={kind='extension',owner='bundled.memory',entry_kind='checkpoint',payload={version=1,blocks={{id='bad',first=2,last=3,topic='x',summary='x',children='not-an-array'}}}}}").eval().unwrap();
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
}

#[test]
fn nested_checkpoint_is_loaded_and_revision_requires_exact_range() {
    let (lua, _mote, blocks, history) = fixture();
    let checkpoint: Table = lua.load("return {pos=7,entry={kind='extension',owner='bundled.memory',entry_kind='checkpoint',payload={version=1,blocks={{id='b1',first=2,last=4,topic='outer',summary='outer summary',children={{id='b2',first=2,last=3,topic='inner',summary='inner summary',children={}}}}}}}}").eval().unwrap();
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
    mote.set(
        "register_tool",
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
    mote.set(
        "register_command",
        lua.create_function(|_, _: mlua::MultiValue| Ok(()))
            .unwrap(),
    )
    .unwrap();
    let module: Table = lua.load(TOOLS).eval().unwrap();
    let setup: mlua::Function = module.get("setup").unwrap();
    let opts = lua.create_table().unwrap();
    opts.set("recall_max_bytes", 512).unwrap();
    setup.call::<()>((mote.clone(), opts, blocks)).unwrap();
    let decompress: mlua::Function = tool_registry.get("decompress").unwrap();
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
    let search: mlua::Function = tool_registry.get("search_context").unwrap();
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
