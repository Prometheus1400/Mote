use super::*;

// ---------------------------------------------------------------------------
// 3. Manual + automatic compaction through the injected direct model.
// ---------------------------------------------------------------------------

#[tokio::test]
async fn manual_compact_appends_summary_and_adopts_warm() {
    let fx = Fixture::new();
    let model = QueueModel::new();
    model.reply("noted-alpha", vec![]);
    model.attempt_with(
        Attempt::reply(reply("SUMMARY-TEXT-42", vec![]))
            .previews([Preview::Text("direct-secret-preview".to_string())]),
    );
    model.reply("after-compact", vec![]);

    let events = events_log();
    let (hl, resolver) = fx.headless(model.clone(), None, big_limits(), events.clone());
    within(hl.create("s1")).await.unwrap();
    turn_ok(&hl, "compact-me-please remember the alpha token").await;

    let pos = within(hl.compact()).await.unwrap();
    assert_eq!(pos, Some(3));
    assert_eq!(hl.confirmed_through(), 3);

    let records = session_records(&fx.store_root, "s1.jsonl");
    assert_eq!(records.len(), 3);
    let summary = &records[2];
    assert_eq!(summary["entry"]["kind"], json!("extension"));
    assert_eq!(summary["entry"]["entry_kind"], json!("summary"));
    assert_eq!(summary["entry"]["owner"], json!("bundled.context"));
    assert_eq!(summary["entry"]["payload"]["covered_through"], json!(1));
    assert_eq!(
        summary["entry"]["payload"]["summary"],
        json!("SUMMARY-TEXT-42")
    );

    // With no configured alias, a direct request keeps model None
    // and the resolver's default resolves it ("scripted" above);
    // direct previews never reach the conversation observer.
    let requests = model.requests();
    assert_eq!(requests.len(), 2);
    let direct = &requests[1];
    assert_eq!(direct.model, "scripted");
    assert_eq!(direct.input.len(), 2);
    assert!(request_texts(direct)[0].contains("Summarize the earlier conversation"));
    assert!(
        resolver.aliases().contains(&None),
        "direct request kept model None for the resolver default: {:?}",
        resolver.aliases()
    );
    assert!(
        !resolver
            .aliases()
            .contains(&Some("conversation".to_string())),
        "no alias configured, so none may be injected: {:?}",
        resolver.aliases()
    );
    let leaked = events
        .lock()
        .unwrap()
        .iter()
        .any(|(_, event)| format!("{event:?}").contains("direct-secret-preview"));
    assert!(
        !leaked,
        "direct preview must not stream to the conversation"
    );

    turn_ok(&hl, "next question").await;
    let requests = model.requests();
    let joined = request_joined(&requests[2]);
    assert!(
        joined.contains("Summary of earlier conversation (through 1):\nSUMMARY-TEXT-42"),
        "warm adoption of appended summary: {joined}"
    );
    assert!(
        !joined.contains("compact-me-please"),
        "covered record pruned: {joined}"
    );
    model.check_exhausted();
    within(hl.shutdown()).await;
}

#[tokio::test]
async fn automatic_compaction_summarizes_older_history() {
    let fx = Fixture::new();
    let user1 = format!("U1TOKEN{}", "x".repeat(4000));
    let user2 = format!("U2TOKEN{}", "y".repeat(4000));
    let model = QueueModel::new();
    model.reply("one", vec![]);
    model.reply("AUTO-SUMMARY-7", vec![]);
    model.reply("two", vec![]);

    // Leave room for bundled guidance, five tool schemas and one
    // large turn; the second turn should trigger compaction.
    let limits = Limits {
        window: 2400,
        reserve: 100,
        framing: 10,
    };
    let (hl, _r) = fx.headless(model.clone(), None, limits, events_log());
    within(hl.create("s1")).await.unwrap();
    turn_ok(&hl, &user1).await;
    turn_ok(&hl, &user2).await;

    let requests = model.requests();
    assert_eq!(requests.len(), 3, "main, direct-summary, main");
    assert_eq!(requests[1].model, "scripted");
    assert!(request_texts(&requests[1])[0].contains("Summarize the earlier conversation"));
    let joined = request_joined(&requests[2]);
    assert!(
        joined.contains("Summary of earlier conversation (through 2):\nAUTO-SUMMARY-7"),
        "compacted request: {joined:.200}"
    );
    assert!(!joined.contains("U1TOKEN"), "older history summarized away");
    assert!(joined.contains("U2TOKEN"), "recent history verbatim");

    let records = session_records(&fx.store_root, "s1.jsonl");
    let summaries: Vec<&Value> = records
        .iter()
        .filter(|r| r["entry"]["entry_kind"] == "summary")
        .collect();
    assert_eq!(summaries.len(), 1);
    assert_eq!(
        summaries[0]["entry"]["payload"]["summary"],
        json!("AUTO-SUMMARY-7")
    );
    model.check_exhausted();
    within(hl.shutdown()).await;
}
