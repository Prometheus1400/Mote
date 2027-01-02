//! The regex API as called by a plugin during setup and from callbacks.

use mote::extensions::host;
use serde_json::Value;

#[tokio::test]
async fn regex_functions_and_limits() {
    let loaded = host::load_with_home(
        None,
        vec![(
            "fixture.regex".into(),
            include_str!("fixtures/regex.lua").into(),
        )],
        None,
    )
    .await
    .unwrap();
    let diagnostics = loaded.live_diagnostics();
    assert!(diagnostics.is_empty(), "{diagnostics:?}");

    for event in ["test.regex.match", "test.regex.limits"] {
        let results = loaded.dispatch_event(event, Value::Null, None).await;
        assert_eq!(results, vec![Ok(Value::Null)], "{event}");
    }
}
