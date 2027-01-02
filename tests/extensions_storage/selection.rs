use super::*;

/// A store that keeps one session in memory. `ready` and `list` are Lua
/// statements; without `ready` it has no such callback.
#[tokio::test]
async fn custom_store_swap_via_real_init() {
    let fx = Fixture::new();
    fx.write("work/README.md", TYPO_README);
    // Decoy files from another backend layout sharing the store
    // root: the selected store must list/open only its own files.
    let decoy_jsonl = "{\"mote_header\":1,\"id\":\"decoy\",\"directory\":\"/nowhere\"}\n{\"pos\":1,\"entry\":{\"kind\":\"user\",\"user\":\"poison-decoy\"}}\n";
    let decoy_same_stem = "{\"mote_header\":1,\"id\":\"s1\",\"directory\":\"/nowhere\"}\n{\"pos\":1,\"entry\":{\"kind\":\"user\",\"user\":\"poison-same-stem\"}}\n";
    fx.write("store/decoy.jsonl", decoy_jsonl);
    fx.write("store/s1.jsonl", decoy_same_stem);
    let init = custom_store_init(&fx, None, None);

    let model = QueueModel::new();

    let (hl, _r) = fx.headless(model.clone(), Some(init), big_limits(), events_log());
    within(hl.create("s1")).await.unwrap();
    assert!(
        fx.store_root.join("c-s1.dat").exists(),
        "custom store file layout"
    );
    // List isolation: only the selected store's own session appears,
    // with its own directory (not the decoys').
    let listed = within(hl.list()).await.unwrap();
    assert_eq!(
        listed.len(),
        1,
        "only custom-store sessions listed: {listed:?}"
    );
    assert_eq!(listed[0].id, "s1");
    assert_eq!(listed[0].directory, fx.work);
    readme_typo_turn(&hl, &model).await;
    let through = hl.confirmed_through();
    assert_eq!(through, 6);
    let records = session_records(&fx.store_root, "c-s1.dat");
    assert_readme_typo_records(&records, &fx);
    let child = within(hl.fork(through, None)).await.unwrap();
    model.reply("after-fork", vec![]);
    turn_ok(&hl, "in child").await;
    within(hl.resume("s1")).await.unwrap();
    model.reply("after-resume", vec![]);
    turn_ok(&hl, "back in parent").await;

    let records = session_records(&fx.store_root, "c-s1.dat");
    assert_eq!(outcomes_named(&records, "c1").len(), 1);
    assert!(fx.store_root.join(format!("c-{}.dat", child.id)).exists());
    // Open isolation: the decoy backend files were never read as this
    // session (no poison content) and were left byte-identical.
    let parent_text = std::fs::read_to_string(fx.store_root.join("c-s1.dat")).unwrap();
    assert!(
        !parent_text.contains("poison"),
        "decoy content leaked: {parent_text}"
    );
    assert_eq!(
        std::fs::read_to_string(fx.store_root.join("decoy.jsonl")).unwrap(),
        decoy_jsonl
    );
    assert_eq!(
        std::fs::read_to_string(fx.store_root.join("s1.jsonl")).unwrap(),
        decoy_same_stem
    );
    let listed = within(hl.list()).await.unwrap();
    assert_eq!(listed.len(), 2, "parent + forked child only: {listed:?}");
    model.check_exhausted();
    within(hl.shutdown()).await;
}

fn launch_store_init(fx: &Fixture, ready: Option<&str>, list: &str) -> PathBuf {
    let ready = ready.map_or(String::new(), |body| {
        format!("ready = function() {body} end,")
    });
    let source = r#"local records, current = {}, nil
return { setup = function()
    mote.store.register({
        __READY__
        list = function() __LIST__ end,
        create = function(id, directory)
            current = { id = id, directory = directory, lineage = {}, confirmed = 0 }
            return current
        end,
        open = function() return { descriptor = current } end,
        read = function(id, first, last)
            local out = mote.json.array()
            for pos = first, math.min(last, #records) do out[#out + 1] = records[pos] end
            return { records = out }
        end,
        append = function(record)
            records[#records + 1] = record
            return record.pos
        end,
    })
end }
"#
    .replace("__READY__", &ready)
    .replace("__LIST__", list);
    fx.write("plugins/store.lua", &source);
    fx.write("plugins/init.lua", r#"return { "./store.lua" }"#)
}

#[tokio::test]
async fn a_store_with_ready_opens_a_new_session_without_listing() {
    let fx = Fixture::new();
    let init = launch_store_init(&fx, Some(""), "error('the sessions were listed')");
    let model = QueueModel::new();
    let (hl, _r) = fx.headless(model.clone(), Some(init), big_limits(), events_log());
    within(hl.start()).await.unwrap();
    // The first record creates the session, and listing still fails.
    within(hl.rename_session("kept")).await.unwrap();
    assert_eq!(hl.confirmed_through(), 1);
    let listed = format!("{:?}", within(hl.list()).await.unwrap_err());
    assert!(listed.contains("the sessions were listed"), "{listed}");
    model.check_exhausted();
    within(hl.shutdown()).await;
}

#[tokio::test]
async fn a_store_that_is_not_ready_fails_at_launch() {
    let fx = Fixture::new();
    let init = launch_store_init(
        &fx,
        Some("error('the store is offline')"),
        "return mote.json.array()",
    );
    let model = QueueModel::new();
    let (hl, _r) = fx.headless(model.clone(), Some(init), big_limits(), events_log());
    let fault = format!("{:?}", within(hl.start()).await.unwrap_err());
    assert!(fault.contains("the store is offline"), "{fault}");
    model.check_exhausted();
    within(hl.shutdown()).await;
}

#[tokio::test]
async fn a_store_without_ready_is_listed_at_launch() {
    let fx = Fixture::new();
    let init = launch_store_init(&fx, None, "error('the store is offline')");
    let model = QueueModel::new();
    let (hl, _r) = fx.headless(model.clone(), Some(init), big_limits(), events_log());
    let fault = format!("{:?}", within(hl.start()).await.unwrap_err());
    assert!(fault.contains("the store is offline"), "{fault}");
    model.check_exhausted();
    within(hl.shutdown()).await;
}
