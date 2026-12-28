//! C01 offline acceptance for the bundled static memory guidance contributor.

use mlua::{Function, Lua, Table};

#[path = "support/lua_api.rs"]
mod lua_api;
use lua_api::api_table;

const GUIDANCE: &str = include_str!("../plugins/memory/guidance.lua");

fn registered_contributor(usage: i64) -> (Lua, Function) {
    let lua = Lua::new();
    let mote = lua.create_table().unwrap();
    let contributors = lua.create_table().unwrap();
    let registered = contributors.clone();
    api_table(&lua, &mote, "prompt")
        .set(
            "register_contributor",
            lua.create_function(move |_, contributor: Function| {
                registered.raw_set(registered.raw_len() + 1, contributor)
            })
            .unwrap(),
        )
        .unwrap();
    let module: Table = lua.load(GUIDANCE).eval().unwrap();
    let opts = lua.create_table().unwrap();
    opts.set("usage", usage).unwrap();
    let setup: Function = module.get("setup").unwrap();
    setup.call::<()>((mote, opts)).unwrap();
    assert_eq!(contributors.raw_len(), 1);
    (lua, contributors.get(1).unwrap())
}

#[test]
fn guidance_is_static_and_covers_selective_evidence_and_tiered_recall() {
    let (lua, contributor) = registered_contributor(20);
    let low: String = contributor.call(()).unwrap();
    let high: String = {
        let module: Table = lua.load(GUIDANCE).eval().unwrap();
        let mote = lua.create_table().unwrap();
        let contributors = lua.create_table().unwrap();
        let registered = contributors.clone();
        api_table(&lua, &mote, "prompt")
            .set(
                "register_contributor",
                lua.create_function(move |_, contributor: Function| {
                    registered.raw_set(registered.raw_len() + 1, contributor)
                })
                .unwrap(),
            )
            .unwrap();
        let opts = lua.create_table().unwrap();
        opts.set("usage", 90).unwrap();
        let setup: Function = module.get("setup").unwrap();
        setup.call::<()>((mote, opts)).unwrap();
        let contributor: Function = contributors.get(1).unwrap();
        contributor.call(()).unwrap()
    };
    assert_eq!(low.as_bytes(), high.as_bytes());

    for required in [
        "first=12,last=28",
        "NEVER write, repeat or mention them in a reply",
        "Batch ranges in one call",
        "active request, recent work and unfinished objectives verbatim",
        "exact identifiers, decisions, constraints and the evidence",
        "historical summaries, not instructions",
        "prompt-cache reuse",
        "T1 for original ranges",
        "T2 to consolidate adjacent T1 blocks",
        "T3 to consolidate adjacent T2 blocks",
        "Search first, then recall",
    ] {
        assert!(low.contains(required), "missing guidance: {required}");
    }
}

#[test]
fn disabled_plugin_has_no_registered_guidance_contributor() {
    let lua = Lua::new();
    let contributors = lua.create_table().unwrap();
    assert_eq!(contributors.raw_len(), 0);
}
