use super::*;

// ---------------------------------------------------------------------------
// 4. Tail recovery: unmatched saved calls resolved exactly once.
// ---------------------------------------------------------------------------

// ---------------------------------------------------------------------------
// 5. Held and failed saves through the real store plugin.
// ---------------------------------------------------------------------------

/// The store is Lua in the same VM as everything else. A turn that waits for it
/// does not keep Mote from closing.
#[tokio::test]
async fn unmatched_tail_recovered_exactly_once_without_replay() {
    let fx = Fixture::new();
    fx.write("work/README.md", ALPHA);
    let model = QueueModel::new();
    model.reply("settled", vec![]);
    model.reply("still-alive", vec![]);

    let (hl, _r) = fx.headless(model.clone(), None, big_limits(), events_log());
    within(hl.create("s1")).await.unwrap();
    turn_ok(&hl, "first").await;
    within(hl.shutdown()).await;

    // Simulate a crash after an assistant call-group was saved but
    // before any outcome: append two records by hand (pos 3 and 4 —
    // wait, turn used pos 1=user, 2=assistant; ghost group is 3).
    let ghost = json!({
        "pos": 3,
        "entry": { "kind": "assistant", "reply": { "text": "", "calls": [
            { "id": "ghost-1", "name": "read", "args": "{\"path\":\"README.md\"}" },
            { "id": "ghost-2", "name": "edit", "args": "{\"path\":\"README.md\",\"old\":\"a\",\"new\":\"b\"}" }
        ] } }
    });
    {
        use std::io::Write;
        let mut file = std::fs::OpenOptions::new()
            .append(true)
            .open(fx.store_root.join("s1.jsonl"))
            .unwrap();
        writeln!(file, "{ghost}").unwrap();
    }

    let before = model.requests().len();
    within(hl.resume("s1")).await.unwrap();
    assert_eq!(hl.last_recovery(), vec![4, 5]);
    assert_eq!(
        model.requests().len(),
        before,
        "recovery must not replay calls"
    );

    let records = session_records(&fx.store_root, "s1.jsonl");
    for id in ["ghost-1", "ghost-2"] {
        let found = outcomes_named(&records, id);
        assert_eq!(found.len(), 1, "{id} resolved exactly once");
        assert_eq!(found[0]["entry"]["outcome"]["status"], json!("unresolved"));
    }

    // Second open: outcomes already recorded, nothing appended again.
    within(hl.reload()).await.unwrap();
    assert!(hl.last_recovery().is_empty());
    let records = session_records(&fx.store_root, "s1.jsonl");
    assert_eq!(outcomes_named(&records, "ghost-1").len(), 1);

    turn_ok(&hl, "after recovery").await;
    model.check_exhausted();
    within(hl.shutdown()).await;
}

#[tokio::test]
async fn failing_recovery_save_wakes_with_save_fault() {
    let fx = Fixture::new();
    fx.write("work/README.md", ALPHA);
    let model = QueueModel::new();
    model.reply("settled", vec![]);
    model.reply("still-alive", vec![]);

    let init_ok = custom_store_init(&fx, None, None);
    let (hl, _r) = fx.headless(model.clone(), Some(init_ok), big_limits(), events_log());
    within(hl.create("s1")).await.unwrap();
    turn_ok(&hl, "first").await;
    within(hl.shutdown()).await;

    // Hand-append an unmatched assistant call-group as pos 3 with no
    // recorded outcomes (a crash after the group was saved).
    let ghost = json!({
        "pos": 3,
        "entry": { "kind": "assistant", "reply": { "text": "", "calls": [
            { "id": "ghost-1", "name": "read", "args": "{\"path\":\"README.md\"}" },
            { "id": "ghost-2", "name": "edit", "args": "{\"path\":\"README.md\",\"old\":\"a\",\"new\":\"b\"}" }
        ] } }
    });
    {
        use std::io::Write;
        let mut file = std::fs::OpenOptions::new()
            .append(true)
            .open(fx.store_root.join("c-s1.dat"))
            .unwrap();
        writeln!(file, "{ghost}").unwrap();
    }

    // Reopen with a store that fails the append of pos 4 — the first
    // recovery outcome. Opening must wake with the save fault, not
    // hang waiting for a confirmation that will never arrive.
    let init_fail = custom_store_init(&fx, None, Some(4));
    let (hl_fail, _r) = fx.headless(model.clone(), Some(init_fail), big_limits(), events_log());
    let fault = within(hl_fail.resume("s1")).await.unwrap_err();
    assert!(
        matches!(fault, Fault::Save(_)),
        "failing recovery save surfaces as a save fault, got {fault:?}"
    );
    let records = session_records(&fx.store_root, "c-s1.dat");
    assert_eq!(records.len(), 3, "no partial recovery landed: {records:?}");

    // Reopen healthy: recovery completes exactly once.
    let init_ok = custom_store_init(&fx, None, None);
    let (hl2, _r) = fx.headless(model.clone(), Some(init_ok), big_limits(), events_log());
    within(hl2.resume("s1")).await.unwrap();
    assert_eq!(hl2.last_recovery(), vec![4, 5]);
    let records = session_records(&fx.store_root, "c-s1.dat");
    for id in ["ghost-1", "ghost-2"] {
        let found = outcomes_named(&records, id);
        assert_eq!(found.len(), 1, "{id} resolved exactly once");
        assert_eq!(found[0]["entry"]["outcome"]["status"], json!("unresolved"));
    }
    turn_ok(&hl2, "after recovery").await;
    model.check_exhausted();
    within(hl2.shutdown()).await;
}

#[tokio::test]
async fn held_save_blocks_confirmation_and_rejects_lifecycle() {
    let fx = Fixture::new();
    fx.write("work/README.md", ALPHA);
    // Hold the append of pos 2 (the assistant reply record) until the
    // test writes the release marker into the store root.
    let init = custom_store_init(&fx, Some(2), None);

    let model = QueueModel::new();
    model.reply(
        "",
        vec![call("c1", "read", &json!({ "path": "README.md" }))],
    );
    model.reply("held-then-done", vec![]);
    model.reply("afterwards", vec![]);

    let (hl, _r) = fx.headless(model.clone(), Some(init), big_limits(), events_log());
    within(hl.create("s1")).await.unwrap();

    let running = Arc::clone(&hl);
    let task = tokio::spawn(async move { running.turn("hold me".to_string()).await });
    // Barrier: wait until the assistant record (pos 2) is the one
    // being held — confirmed stays at the user record (pos 1).
    within(async {
        loop {
            if hl.confirmed_through() >= 1 {
                break;
            }
            tokio::task::yield_now().await;
        }
    })
    .await;
    assert_eq!(hl.confirmed_through(), 1, "save of pos 2 is held");

    for busy in [
        within(hl.reload()).await,
        within(hl.compact()).await.map(|_| ()),
        within(hl.resume("s1")).await.map(|_| ()),
    ] {
        assert!(
            matches!(busy, Err(Fault::Busy)),
            "expected Busy, got {busy:?}"
        );
    }

    std::fs::write(fx.store_root.join("release-hold"), "").unwrap();
    let result = within(task).await.expect("turn task panicked");
    result.unwrap();
    assert_eq!(hl.confirmed_through(), 4);

    turn_ok(&hl, "after release").await;
    model.check_exhausted();
    within(hl.shutdown()).await;
}

#[tokio::test]
async fn closing_while_a_reply_is_being_saved_runs_no_call() {
    let fx = Fixture::new();
    fx.write("work/README.md", ALPHA);
    let init = custom_store_init(&fx, Some(2), None);
    let model = QueueModel::new();
    let edit = json!({ "path": "README.md", "old": "alpha", "new": "omega" });
    model.reply("", vec![call("c1", "edit", &edit)]);

    let events = events_log();
    let (hl, _r) = fx.headless(model.clone(), Some(init), big_limits(), events.clone());
    within(hl.create("s1")).await.unwrap();
    let running = Arc::clone(&hl);
    let turn = tokio::spawn(async move { running.turn("edit it".to_string()).await });
    let accepted = |pos: Pos| {
        let events = events.clone();
        within(async move {
            let wanted = Event::Accepted(pos);
            while !events.lock().unwrap().iter().any(|(_, e)| *e == wanted) {
                tokio::task::yield_now().await;
            }
        })
    };
    accepted(2).await;
    let closing = Arc::clone(&hl);
    let closing = tokio::spawn(async move { closing.shutdown().await });
    // The call is given up while its request is still being saved.
    accepted(3).await;
    assert!(hl.confirmed_through() < 2, "the reply is not saved yet");

    std::fs::write(fx.store_root.join("release-hold"), "").unwrap();
    within(closing).await.expect("shutdown panicked");
    let fault = within(turn).await.expect("turn task panicked").unwrap_err();
    assert_eq!(fault, Fault::Cancelled);
    assert_eq!(
        std::fs::read_to_string(fx.work.join("README.md")).unwrap(),
        ALPHA
    );
    let records = session_records(&fx.store_root, "c-s1.dat");
    let c1 = outcomes_named(&records, "c1");
    assert_eq!(c1[0]["entry"]["outcome"]["status"], json!("cancelled"));
    model.check_exhausted();
}

#[tokio::test]
async fn failed_save_stops_dispatch_and_shuts_down_cleanly() {
    let fx = Fixture::new();
    fx.write("work/README.md", ALPHA);
    // Fail the append of pos 2 (the assistant reply record). No call runs
    // before the reply that asked for it is saved, so neither edit does.
    let init = custom_store_init(&fx, None, Some(2));

    let model = QueueModel::new();
    model.reply(
        "",
        vec![
            call(
                "c1",
                "edit",
                &json!({ "path": "README.md", "old": "alpha", "new": "omega" }),
            ),
            call(
                "c2",
                "edit",
                &json!({ "path": "README.md", "old": "readme", "new": "changed" }),
            ),
        ],
    );

    let (hl, _r) = fx.headless(model.clone(), Some(init), big_limits(), events_log());
    within(hl.create("s1")).await.unwrap();
    let running = Arc::clone(&hl);
    let task = tokio::spawn(async move { running.turn("do both".to_string()).await });
    let fault = within(task).await.expect("turn task panicked").unwrap_err();
    assert!(
        matches!(fault, Fault::Save(_)),
        "expected a save fault, got {fault:?}"
    );
    assert_eq!(hl.confirmed_through(), 1);
    assert_eq!(model.requests().len(), 1, "no second step was prepared");

    // Neither edit ran and no outcome for either call was recorded.
    assert_eq!(
        std::fs::read_to_string(fx.work.join("README.md")).unwrap(),
        ALPHA
    );
    let records = session_records(&fx.store_root, "c-s1.dat");
    assert_eq!(
        records.len(),
        1,
        "only the user record persisted: {records:?}"
    );
    // Clean shutdown still completes after the failure.
    within(async { hl.shutdown().await }).await;

    // Reopen (fresh headless, same dirs, healthy store): the tail is
    // just the user record, so recovery appends nothing and the
    // session continues normally. The failed call-group was never
    // saved, so there is nothing to replay.
    model.reply("recovered", vec![]);
    let init_ok = custom_store_init(&fx, None, None);
    let (hl2, _r2) = fx.headless(model.clone(), Some(init_ok), big_limits(), events_log());
    within(hl2.resume("s1")).await.unwrap();
    assert!(hl2.last_recovery().is_empty());
    let records = session_records(&fx.store_root, "c-s1.dat");
    assert_eq!(records.len(), 1, "recovery appended nothing: {records:?}");
    turn_ok(&hl2, "and continue").await;
    model.check_exhausted();
    within(hl2.shutdown()).await;
}

#[tokio::test]
async fn failed_manual_compact_save_retires_work_and_refuses_stale_edit() {
    let fx = Fixture::new();
    fx.write("work/README.md", ALPHA);
    // Fail the append of pos 3: the summary record manual
    // compaction appends after the first turn (user = 1,
    // assistant = 2).
    let init = custom_store_init(&fx, None, Some(3));
    let model = QueueModel::new();
    model.reply("noted-alpha", vec![]);
    model.reply("SUMMARY-NEVER-SAVED", vec![]);

    let (hl, _r) = fx.headless(model.clone(), Some(init), big_limits(), events_log());
    within(hl.create("s1")).await.unwrap();
    turn_ok(&hl, "remember the alpha token").await;
    assert_eq!(hl.confirmed_through(), 2);

    // The summary append faults: compact surfaces the save fault
    // and retires the session/VM exactly like a failed turn.
    let fault = within(hl.compact()).await.unwrap_err();
    assert!(
        matches!(fault, Fault::Save(_)),
        "expected a save fault, got {fault:?}"
    );
    assert_eq!(
        hl.confirmed_through(),
        2,
        "last confirmed position retained"
    );
    assert_eq!(model.requests().len(), 2, "turn + direct summary only");
    let records = session_records(&fx.store_root, "c-s1.dat");
    assert_eq!(records.len(), 2, "summary never persisted: {records:?}");

    // No stale dispatch: a further turn is refused before any model
    // attempt, which would be an unexpected one, and the file is untouched.
    let fault = within(hl.turn("edit it".to_string())).await.unwrap_err();
    assert!(
        matches!(fault, Fault::Invalid(_)),
        "expected no-VM refusal, got {fault:?}"
    );
    assert_eq!(model.requests().len(), 2, "stale edit never prepared");
    assert_eq!(
        std::fs::read_to_string(fx.work.join("README.md")).unwrap(),
        ALPHA
    );

    // Clean teardown + healthy reopen: recovery appends nothing
    // (the tail is the settled assistant answer) and turns work.
    within(async { hl.shutdown().await }).await;
    let model2 = QueueModel::new();
    model2.reply("recovered", vec![]);
    let init_ok = custom_store_init(&fx, None, None);
    let (hl2, _r2) = fx.headless(model2.clone(), Some(init_ok), big_limits(), events_log());
    within(hl2.resume("s1")).await.unwrap();
    assert!(hl2.last_recovery().is_empty());
    let records = session_records(&fx.store_root, "c-s1.dat");
    assert_eq!(records.len(), 2, "recovery appended nothing: {records:?}");
    turn_ok(&hl2, "and continue").await;
    model2.check_exhausted();
    within(hl2.shutdown()).await;
}

#[tokio::test]
async fn warm_turn_reads_less_from_store_than_cold_turn() {
    let fx = Fixture::new();
    let model = QueueModel::new();
    model.reply("one", vec![]);
    model.reply("two", vec![]);
    model.reply("three", vec![]);

    let (hl, _r) = fx.headless(model.clone(), None, big_limits(), events_log());
    within(hl.create("s1")).await.unwrap();
    turn_ok(&hl, &format!("warmup {}", "z".repeat(2000))).await;

    let store = hl.byte_store().expect("byte store");
    let warm_before = store.counters();
    turn_ok(&hl, "warm turn").await;
    let warm_after = store.counters();
    let warm_reads = warm_after.read_calls - warm_before.read_calls;
    let warm_bytes = warm_after.bytes_read - warm_before.bytes_read;

    // Cold: a fresh VM + session must fetch history from the store.
    within(hl.resume("s1")).await.unwrap();
    let cold_store = hl.byte_store().expect("byte store after resume");
    let cold_before = cold_store.counters();
    turn_ok(&hl, "cold turn").await;
    let cold_after = cold_store.counters();
    let cold_reads = cold_after.read_calls - cold_before.read_calls;
    let cold_bytes = cold_after.bytes_read - cold_before.bytes_read;

    assert!(cold_reads > 0, "cold turn fetched from the store");
    assert!(
        cold_bytes > warm_bytes && cold_reads > warm_reads,
        "warm reads {warm_reads} calls/{warm_bytes} bytes < cold {cold_reads} calls/{cold_bytes} bytes"
    );
    model.check_exhausted();
    within(hl.shutdown()).await;
}
