use super::*;

#[tokio::test]
async fn request_refresh_delay_is_validated_and_queued_as_a_timer() {
    let loaded = load(
        None,
        bundled(&[(
            "timer",
            r#"return { setup = function()
                    mote.ui.request_refresh("<status>", 250)
                    assert(not pcall(mote.ui.request_refresh, "<status>", -1))
                end }"#,
        )]),
    )
    .await
    .unwrap();
    let timers = loaded.take_refresh_timers();
    assert_eq!(timers.len(), 1, "{timers:?}");
    assert_eq!(timers[0].owner, "timer");
    assert_eq!(timers[0].view_id, "<status>");
    assert_eq!(timers[0].delay_ms, 250);
}

/// `mote.ui.after` callbacks belong to their owner: the same key
/// replaces, each owner is limited, nothing shows up as an action or an
/// export, and a retired generation never runs.
#[tokio::test]
async fn after_callbacks_replace_by_key_are_limited_and_stay_private() {
    let source = r#"return { setup = function()
            mote.ui.after("same", 10, function() mote.ui.notify("old") end)
            mote.ui.after("same", 20, function() mote.ui.notify("new") end)
            mote.ui.after("broken", 0, function() error("boom") end)
            for i = 1, 30 do mote.ui.after("k" .. i, 1, function() end) end
            local over = pcall(mote.ui.after, "one too many", 1, function() end)
            local replaced = pcall(mote.ui.after, "k1", 1, function() end)
            assert(not over and replaced, "the limit counts keys")
            assert(not pcall(mote.ui.after, "far", 1e30, function() end))
            assert(not pcall(mote.ui.request_refresh, "<status>", 1e30))
        end }"#;
    let other = r#"return { setup = function()
            mote.ui.after("same", 1, function() mote.ui.notify("other owner") end)
        end }"#;
    let loaded = load(None, bundled(&[("timed", source), ("other", other)]))
        .await
        .unwrap();
    assert!(loaded.action_registrations().is_empty());
    let requests = loaded.take_after_requests();
    let mine: Vec<&AfterRequest> = requests.iter().filter(|r| r.owner == "timed").collect();
    assert_eq!(mine.len(), AFTER_LIMIT, "{mine:?}");
    let same: Vec<&&AfterRequest> = mine.iter().filter(|r| r.key == "same").collect();
    assert_eq!(same.len(), 1, "one pending per key");
    assert_eq!(same[0].delay_ms, 20, "the later time");

    // A request for the replaced registration does nothing.
    let stale = AfterRequest {
        id: same[0].id - 1,
        ..(*same[0]).clone()
    };
    loaded.run_after(&stale).await.unwrap();
    assert!(loaded.take_notices().is_empty());
    for request in requests.iter().filter(|r| r.key == "same") {
        loaded.run_after(request).await.unwrap();
    }
    let texts: Vec<String> = loaded.take_notices().into_iter().map(|n| n.text).collect();
    assert_eq!(texts.len(), 2, "{texts:?}");
    assert!(texts.contains(&"new".to_string()), "{texts:?}");
    assert!(texts.contains(&"other owner".to_string()), "{texts:?}");
    // It ran once; running it again does nothing.
    loaded.run_after(same[0]).await.unwrap();
    assert!(loaded.take_notices().is_empty());

    let broken = mine.iter().find(|r| r.key == "broken").unwrap();
    let fault = loaded.run_after(broken).await.unwrap_err();
    assert!(format!("{fault:?}").contains("boom"), "{fault:?}");

    // A reload or shutdown retires the generation.
    let pending = mine.iter().find(|r| r.key == "k2").unwrap();
    loaded.host.bump_generation();
    assert_eq!(loaded.run_after(pending).await, Err(Fault::Cancelled));
}

/// `mote.timers.after` runs without a frontend. The clock is virtual:
/// waiting moves it.
#[tokio::test(start_paused = true)]
async fn runtime_timers_fire_by_owner_and_key_without_a_frontend() {
    let source = r#"return { setup = function()
            mote.timers.after("same", 10, function() mote.ui.notify("old") end)
            mote.timers.after("same", 20, function() mote.ui.notify("new") end)
            mote.ui.after("same", 5, function() mote.ui.notify("other clock") end)
            mote.timers.after("broken", 0, function() error("boom") end)
            local count = 0
            local function again()
                count = count + 1
                mote.json.array()
                mote.ui.notify("again " .. count)
                if count < 3 then mote.timers.after("again", 100, again) end
                mote.promise():wait(1)
                mote.ui.notify("rest " .. count)
            end
            mote.timers.after("again", 100, again)
            for i = 1, 29 do mote.timers.after("k" .. i, 5000, function() end) end
            local over = pcall(mote.timers.after, "one too many", 1, function() end)
            assert(not over and pcall(mote.timers.after, "k1", 5000, function() end), "the limit counts keys")
            for _, wrong in ipairs({ { "", 1 }, { "x", -1 }, { "x", 1e30 }, { 7, 1 } }) do
                assert(not pcall(mote.timers.after, wrong[1], wrong[2], function() end))
            end
            assert(not pcall(mote.timers.after, "x", 1, "no function"))
        end }"#;
    let other = r#"return { setup = function()
            mote.timers.after("same", 15, function() mote.ui.notify("other owner") end)
        end }"#;
    let failing = r#"return { setup = function()
            mote.timers.after("never", 1, function() mote.ui.notify("leaked") end)
            mote.ui.after("never", 1, function() mote.ui.notify("leaked") end)
            error("no")
        end }"#;
    let plugins = [("timed", source), ("other", other), ("failing", failing)];
    let loaded = load(None, bundled(&plugins)).await.unwrap();
    let frontend = loaded.take_after_requests();
    assert_eq!(
        frontend.len(),
        1,
        "a failed setup leaves none: {frontend:?}"
    );

    tokio::time::sleep(Duration::from_millis(12)).await;
    assert!(notice_texts(&loaded).is_empty());
    tokio::time::sleep(Duration::from_millis(5)).await;
    assert_eq!(notice_texts(&loaded), ["other owner"]);
    tokio::time::sleep(Duration::from_millis(5)).await;
    assert_eq!(notice_texts(&loaded), ["new"]);
    loaded.run_after(&frontend[0]).await.unwrap();
    assert_eq!(notice_texts(&loaded), ["other clock"]);

    // A callback may use its own key again, and still finish.
    tokio::time::sleep(Duration::from_millis(400)).await;
    assert_eq!(
        notice_texts(&loaded),
        [
            "again 1", "rest 1", "again 2", "rest 2", "again 3", "rest 3"
        ]
    );
    let failures = loaded.live_diagnostics();
    assert!(
        failures.iter().any(|problem| {
            problem.owner.as_deref() == Some("timed")
                && problem.message.contains("callback for 'broken' failed")
        }),
        "{failures:?}"
    );
}

#[tokio::test(start_paused = true)]
async fn runtime_timers_end_with_their_generation() {
    let source = r#"
mote.extensions.export("probe", {
    arm = function() mote.timers.after("late", 50, function() mote.ui.notify("late") end) end,
})
"#;
    let loaded = load(None, bundled(&[("probe", source)])).await.unwrap();
    probe(&loaded, "arm", vec![]).await;
    assert_eq!(loaded.shared.timers.lock().unwrap().waiting.len(), 1);
    loaded.host.bump_generation();
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert!(notice_texts(&loaded).is_empty());

    // Nothing a timer holds keeps closed plugins loaded.
    let loaded = load(None, bundled(&[("probe", source)])).await.unwrap();
    probe(&loaded, "arm", vec![]).await;
    let shared = Arc::downgrade(&loaded.shared);
    drop(loaded);
    for _ in 0..20 {
        tokio::task::yield_now().await;
    }
    assert!(shared.upgrade().is_none());
}
