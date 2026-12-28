use mote::contracts::{Call, ProviderReplay, Reply, ReplyData};
use mote::effort::{
    EffortChoice, EffortLevel, EffortResolveError, EffortSupport, NativeEffort, SupportedEfforts,
    SupportedEffortsError, resolve_explicit, resolve_restored,
};
use serde_json::json;

#[test]
fn effort_choice_uses_strings_and_rejects_unknown_values() {
    assert_eq!(
        serde_json::to_value(EffortChoice::Level(EffortLevel::High)).unwrap(),
        json!("high")
    );
    assert_eq!(
        serde_json::to_value(EffortChoice::ProviderDefault).unwrap(),
        json!("default")
    );
    assert_eq!(
        serde_json::from_value::<EffortChoice>(json!("xhigh")).unwrap(),
        EffortChoice::Level(EffortLevel::XHigh)
    );
    assert!(serde_json::from_value::<EffortChoice>(json!("turbo")).is_err());
}

#[test]
fn supported_levels_enforce_nonempty_unique_order_on_construction_and_decode() {
    assert_eq!(
        SupportedEfforts::new(vec![]),
        Err(SupportedEffortsError::Empty)
    );
    assert!(matches!(
        SupportedEfforts::new(vec![EffortLevel::Low, EffortLevel::Low]),
        Err(SupportedEffortsError::Duplicate(_))
    ));
    assert_eq!(
        SupportedEfforts::new(vec![EffortLevel::High, EffortLevel::Low]),
        Err(SupportedEffortsError::OutOfOrder)
    );
    assert!(serde_json::from_value::<SupportedEfforts>(json!([])).is_err());
    assert!(
        serde_json::from_value::<EffortSupport>(json!({"kind":"levels","levels":["high","low"]}))
            .is_err()
    );
}

#[test]
fn explicit_resolution_is_strict_and_restoration_falls_up_then_down() {
    let support = EffortSupport::validated(vec![EffortLevel::Low, EffortLevel::High]).unwrap();
    assert_eq!(
        resolve_explicit(EffortChoice::Level(EffortLevel::Medium), &support),
        Err(EffortResolveError::UnsupportedLevel(EffortLevel::Medium))
    );
    assert_eq!(
        resolve_restored(EffortChoice::Level(EffortLevel::Medium), &support)
            .unwrap()
            .effective,
        Some(EffortLevel::High)
    );
    assert_eq!(
        resolve_restored(EffortChoice::Level(EffortLevel::Max), &support)
            .unwrap()
            .effective,
        Some(EffortLevel::High)
    );
    // A route with unknown support keeps the saved choice but sends nothing for it.
    let unknown = resolve_restored(
        EffortChoice::Level(EffortLevel::High),
        &EffortSupport::Unknown,
    )
    .unwrap();
    assert_eq!(unknown.requested, EffortChoice::Level(EffortLevel::High));
    assert_eq!(unknown.native, NativeEffort::Omitted);
    assert!(unknown.adjustment.is_some());
    assert_eq!(
        resolve_explicit(
            EffortChoice::Level(EffortLevel::Low),
            &EffortSupport::Unknown
        ),
        Err(EffortResolveError::UnknownSupport)
    );
    assert_eq!(
        resolve_explicit(
            EffortChoice::Level(EffortLevel::Low),
            &EffortSupport::Unsupported
        ),
        Err(EffortResolveError::Unsupported)
    );
}

#[test]
fn replay_round_trips_through_reply_data_and_rejects_invalid_envelopes() {
    let replay = ProviderReplay {
        version: 1,
        provider: "openai".into(),
        connection: "api-key".into(),
        model: "model-a".into(),
        payload: vec![
            json!({"type":"opaque","sequence":2}),
            json!({"type":"opaque","sequence":3}),
        ],
    };
    replay.validate_for("openai", "api-key", "model-a").unwrap();
    let reply = Reply {
        thinking: String::new(),
        sources: Vec::new(),
        text: "answer".into(),
        effort: None,
        replay: Some(Box::new(replay.clone())),
        calls: vec![Call {
            id: "c".into(),
            name: "tool".into(),
            args: "{}".into(),
        }],
        usage: None,
        metadata: None,
    };
    let wire = serde_json::to_value(ReplyData::from(&reply)).unwrap();
    let decoded: Reply = serde_json::from_value(wire).unwrap();
    assert_eq!(decoded, reply);
    assert_eq!(
        replay.validate_for("other", "api-key", "model-a"),
        Err(mote::contracts::ReplayValidationError::OriginMismatch)
    );
    let mut invalid = replay;
    invalid.version = 2;
    assert_eq!(
        invalid.validate_for("openai", "api-key", "model-a"),
        Err(mote::contracts::ReplayValidationError::UnsupportedVersion(
            2
        ))
    );
}
