use super::*;

#[test]
fn commands_invoke_and_missing_args_collect_before_retry() {
    let mut core = TerminalCore::new(60, 12);
    let _ = core.on_attached(idle_snapshot(0));
    for c in "/goal".chars() {
        let _ = core.on_input(InputEvent::Char(c));
    }
    let effects = core.on_input(InputEvent::Enter);
    assert!(effects.iter().any(|e| matches!(
        e,
        Effect::Invoke { name, args } if name == "goal" && args.is_empty()
    )));
    assert!(
        !effects.iter().any(|e| matches!(e, Effect::Prompt(_))),
        "command path must not submit a prompt"
    );
    let _ = core.on_invoke_reply("goal", Ok(InvokeOutcome::MissingArgs));
    assert!(core.live_frame().iter().any(|l| l.contains("/goal›")));
    for c in "fix tests".chars() {
        let _ = core.on_input(InputEvent::Char(c));
    }
    let effects = core.on_input(InputEvent::Enter);
    assert!(effects.iter().any(|e| matches!(
        e,
        Effect::Invoke { name, args } if name == "goal" && args == &vec!["fix tests".to_string()]
    )));
    // Follow-up queue management builtins.
    let _ = core.on_pending_input(vec![
        PendingInput {
            id: 1,
            kind: PendingKind::Steering,
            text: "steer".to_string(),
            chips: Vec::new(),
        },
        PendingInput {
            id: 1,
            kind: PendingKind::FollowUp { held: false },
            text: "first".to_string(),
            chips: Vec::new(),
        },
        PendingInput {
            id: 1,
            kind: PendingKind::FollowUp { held: false },
            text: "second".to_string(),
            chips: Vec::new(),
        },
    ]);
    for c in "/remove-followup 2".chars() {
        let _ = core.on_input(InputEvent::Char(c));
    }
    let effects = core.on_input(InputEvent::Enter);
    assert!(effects.contains(&Effect::RemoveFollowUp { number: 2, id: 1 }));
}

#[test]
fn provider_commands_dispatch_empty_and_nonempty_arguments() {
    let mut core = TerminalCore::new(60, 12);
    let _ = core.on_attached(idle_snapshot(0));

    let effects = type_text(&mut core, "/models local query");
    assert!(effects.contains(&Effect::ProviderOverview {
        query: Some("local query".to_string()),
    }));
    let effects = type_text(&mut core, "/model");
    assert!(effects.contains(&Effect::ProviderOverview {
        query: Some(String::new()),
    }));
    let effects = type_text(&mut core, "/model openai:gpt-test");
    assert!(effects.contains(&Effect::ProviderModel {
        arguments: vec!["openai:gpt-test".to_string()],
    }));
    let effects = type_text(&mut core, "/login openai");
    assert!(effects.contains(&Effect::ProviderLogin {
        arguments: vec!["openai".to_string()],
    }));
    let effects = type_text(&mut core, "/logout openai");
    assert!(effects.contains(&Effect::ProviderLogout {
        arguments: vec!["openai".to_string()],
    }));
    let effects = type_text(&mut core, "/effort high");
    assert!(effects.contains(&Effect::Effort {
        arguments: vec!["high".to_string()],
    }));
}

#[test]
fn provider_command_plugin_override_and_shown_session_restriction() {
    let mut core = TerminalCore::new(60, 12);
    let _ = core.on_attached(idle_snapshot(0));
    let _ = core.on_definitions(Ok(vec![definition("model", CommandTarget::Session, 0)]));
    let effects = type_text(&mut core, "/model openai:gpt-test");
    assert!(effects.contains(&Effect::ProviderModel {
        arguments: vec!["openai:gpt-test".to_string()],
    }));

    let mut plugin_override = definition("model", CommandTarget::Session, 0);
    plugin_override.builtin = false;
    plugin_override.owner = "model-plugin".to_string();
    let _ = core.on_definitions(Ok(vec![plugin_override]));
    let effects = type_text(&mut core, "/model plugin-route");
    assert!(effects.iter().any(|effect| matches!(
        effect,
        Effect::Invoke { name, args }
            if name == "model" && args == &["plugin-route".to_string()]
    )));
    assert!(!effects.iter().any(|effect| matches!(
        effect,
        Effect::ProviderModel { .. } | Effect::ProviderOverview { .. }
    )));

    let _ = core.on_definitions(Ok(vec![definition("model", CommandTarget::Session, 0)]));
    core.show(Some(ShownAs {
        title: "helper".into(),
        ..ShownAs::default()
    }));
    let effects = type_text(&mut core, "/model");
    assert!(!effects.iter().any(|effect| matches!(
        effect,
        Effect::ProviderModel { .. } | Effect::ProviderOverview { .. }
    )));
    assert_eq!(core.draft(), "/model");
    let _ = core.take_draft();
    let effects = type_text(&mut core, "/model openai:gpt-test");
    assert!(!effects.iter().any(|effect| matches!(
        effect,
        Effect::ProviderModel { .. } | Effect::ProviderOverview { .. } | Effect::Invoke { .. }
    )));
    assert_eq!(core.draft(), "/model openai:gpt-test");
}

#[test]
fn unknown_command_stays_on_the_registry_path() {
    let mut core = TerminalCore::new(60, 12);
    let _ = core.on_attached(idle_snapshot(0));
    let effects = type_text(&mut core, "/unknown arg");
    assert!(effects.iter().any(|effect| matches!(
        effect,
        Effect::Invoke { name, args }
            if name == "unknown" && args == &["arg".to_string()]
    )));
    assert!(!effects.iter().any(|effect| matches!(
        effect,
        Effect::ProviderModel { .. }
            | Effect::ProviderOverview { .. }
            | Effect::ProviderLogin { .. }
            | Effect::ProviderLogout { .. }
            | Effect::Effort { .. }
    )));
}

#[test]
fn credentials_never_reach_prompt_history() {
    let mut core = TerminalCore::new(60, 20);
    let _ = core.on_attached(idle_snapshot(0));
    type_text(&mut core, "a prompt");
    type_text(&mut core, "/logout openai");
    type_text(&mut core, "/login openai typed-after-the-command");
    let _ = core.on_provider_login(Ok(ProviderActionReply::Secret {
        prompt: "API key".to_string(),
    }));
    type_text(&mut core, "sk-masked-secret");
    assert!(core.masked_prompt().is_none(), "the secret was submitted");

    let _ = core.open_prompt_search();
    let frame = core.live_frame().join("\n");
    assert!(frame.contains("a prompt"), "{frame}");
    assert!(
        !frame.contains("secret") && !frame.contains("log"),
        "{frame}"
    );
    let _ = core.on_input(InputEvent::Escape);
    for _ in 0..3 {
        let _ = core.on_input(InputEvent::Up);
        assert_eq!(core.draft(), "a prompt");
    }
}

#[test]
fn definitions_route_by_target_and_shadow_local_shortcuts() {
    let mut core = TerminalCore::new(60, 12);
    let _ = core.on_attached(idle_snapshot(0));
    let effects = core.on_definitions(Ok(vec![
        definition("view", CommandTarget::Frontend, 0),
        definition("goal", CommandTarget::Session, 1),
        definition("editor", CommandTarget::Session, 0),
    ]));
    assert!(effects.iter().any(|e| matches!(e, Effect::Live(_))));
    // Frontend target: UiCommand with the submitted draft.
    let effects = type_text(&mut core, "/view");
    assert!(effects.iter().any(|e| matches!(
        e,
        Effect::UiCommand { name, draft, .. } if name == "view" && draft == "/view"
    )));
    // Session target with a missing required argument collects
    // locally instead of invoking.
    let effects = type_text(&mut core, "/goal");
    assert!(!effects.iter().any(|e| matches!(e, Effect::Invoke { .. })));
    assert!(core.live_frame().iter().any(|l| l.contains("/goal›")));
    let effects = type_text(&mut core, "fix tests");
    assert!(effects.iter().any(|e| matches!(
        e,
        Effect::Invoke { name, args } if name == "goal" && args == &["fix tests".to_string()]
    )));
    // A registered "editor" shadows the local /editor shortcut.
    let effects = type_text(&mut core, "/editor");
    assert!(effects.iter().any(|e| matches!(
        e,
        Effect::Invoke { name, .. } if name == "editor"
    )));
    assert!(
        !effects
            .iter()
            .any(|e| matches!(e, Effect::OpenExternalEditor))
    );
    // /commands lists the selected registrations.
    let effects = type_text(&mut core, "/commands");
    let listed = commits(&effects).join("\n");
    assert!(listed.contains("/goal"), "listing: {listed}");
    assert!(listed.contains("/view"));
}

#[test]
fn ui_reply_replaces_draft_on_success_and_restores_on_error() {
    let mut core = TerminalCore::new(60, 12);
    let _ = core.on_attached(idle_snapshot(0));
    let _ = core.on_definitions(Ok(vec![definition("view", CommandTarget::Frontend, 0)]));
    let _ = type_text(&mut core, "/view");
    let _ = core.on_ui_reply("view", Ok(Some("replacement".to_string())));
    assert_eq!(core.draft(), "replacement");
    let _ = type_text(&mut core, "");
    // Error path: the submitted text comes back.
    let _ = core.on_input(InputEvent::Paste("/view".to_string()));
    let _ = core.on_input(InputEvent::Enter);
    let _ = core.on_ui_reply("view", Err(Fault::Invalid("nope".to_string())));
    assert_eq!(core.draft(), "/view");
}

#[test]
fn tab_completes_command_names_then_cycles() {
    let mut core = TerminalCore::new(60, 12);
    let _ = core.on_attached(idle_snapshot(0));
    let _ = core.on_definitions(Ok(vec![
        definition("goal", CommandTarget::Session, 1),
        definition("greet", CommandTarget::Session, 0),
    ]));
    let _ = core.on_input(InputEvent::Paste("/g".to_string()));
    let _ = core.on_input(InputEvent::Tab);
    assert_eq!(core.draft(), "/goal");
    let _ = core.on_input(InputEvent::Tab);
    assert_eq!(core.draft(), "/greet");
    // An edit ends the cycle but completion still works from scratch.
    let _ = core.on_input(InputEvent::Char('x'));
    let _ = core.on_input(InputEvent::Tab);
    assert_eq!(core.draft(), "/greetx");
}

#[test]
fn tab_after_command_name_requests_argument_completions() {
    let mut core = TerminalCore::new(60, 12);
    let _ = core.on_attached(idle_snapshot(0));
    let _ = core.on_definitions(Ok(vec![definition("goal", CommandTarget::Session, 1)]));
    let _ = core.on_input(InputEvent::Paste("/goal fi".to_string()));
    let effects = core.on_input(InputEvent::Tab);
    assert!(effects.iter().any(|e| matches!(
        e,
        Effect::CompleteArgument { name, prefix, preceding }
            if name == "goal" && prefix == "fi" && preceding.is_empty()
    )));
    let _ = core.on_completions(Ok(vec!["fix".to_string(), "file".to_string()]));
    assert_eq!(core.draft(), "/goal fix");
    let _ = core.on_input(InputEvent::Tab);
    assert_eq!(core.draft(), "/goal file");
}

#[test]
fn stale_argument_completion_does_not_replace_the_current_draft() {
    let mut core = TerminalCore::new(60, 12);
    let _ = core.on_attached(idle_snapshot(0));
    let _ = core.on_definitions(Ok(vec![definition("goal", CommandTarget::Session, 1)]));
    let _ = core.on_input(InputEvent::Paste("/goal fi".to_string()));
    let _ = core.on_input(InputEvent::Tab);
    let _ = core.submit_composer(false);
    let _ = core.on_input(InputEvent::Paste("new draft".to_string()));

    let _ = core.on_completions(Ok(vec!["fix".to_string()]));

    assert_eq!(core.draft(), "new draft");
}

#[test]
fn late_completion_after_cursor_selection_change_is_ignored() {
    let mut core = TerminalCore::new(60, 12);
    let _ = core.on_attached(idle_snapshot(0));
    let _ = core.on_definitions(Ok(vec![definition("goal", CommandTarget::Session, 1)]));
    let _ = core.on_input(InputEvent::Paste("/goal fi".to_string()));
    let _ = core.on_input(InputEvent::Tab);

    core.composer_mut().set_selection(6, 8);
    let _ = core.on_input(InputEvent::Left);
    let _ = core.on_completions(Ok(vec!["fix".to_string()]));

    assert_eq!(core.draft(), "/goal fi");
    assert_eq!(core.composer().selection(), None);
}

#[test]
fn late_completion_after_clearing_draft_is_ignored() {
    let mut core = TerminalCore::new(60, 12);
    let _ = core.on_attached(idle_snapshot(0));
    let _ = core.on_definitions(Ok(vec![definition("goal", CommandTarget::Session, 1)]));
    let _ = core.on_input(InputEvent::Paste("/goal fi".to_string()));
    let _ = core.on_input(InputEvent::Tab);
    let _ = core.on_input(InputEvent::Escape);

    let _ = core.on_completions(Ok(vec!["fix".to_string()]));

    assert_eq!(core.draft(), "");
}

#[test]
fn resetting_completion_keeps_collection_and_composer_selection() {
    let mut core = TerminalCore::new(60, 12);
    core.collecting = Some(Collecting {
        name: "goal".to_string(),
        args: vec!["first".to_string()],
    });
    core.composer_mut().load_draft("select me", 9);
    core.composer_mut().set_selection(0, 6);
    core.completion = Some(Completion {
        candidates: vec!["one".to_string(), "two".to_string()],
        index: 0,
        token_start: 0,
    });
    core.pending_completion = Some(PendingCompletion { token_start: 0 });

    core.reset_completion();

    assert!(core.completion.is_none());
    assert!(core.pending_completion.is_none());
    assert_eq!(
        core.collecting.as_ref().map(|value| value.name.as_str()),
        Some("goal")
    );
    assert_eq!(core.composer().selection(), Some((0, 6)));
}

#[test]
fn missing_args_resume_keeps_arguments_already_given() {
    let mut core = TerminalCore::new(60, 12);
    let _ = core.on_attached(idle_snapshot(0));
    let _ = type_text(&mut core, "/goal one");
    let _ = core.on_invoke_reply("goal", Ok(InvokeOutcome::MissingArgs));
    let effects = type_text(&mut core, "two");
    assert!(effects.iter().any(|e| matches!(
        e,
        Effect::Invoke { name, args }
            if name == "goal" && args == &["one".to_string(), "two".to_string()]
    )));
}

#[test]
fn large_menu_is_bounded_and_keeps_prompt_and_selection_visible() {
    use crate::terminal::frontend::composer::Suggestion;
    // Height 4: prompt + at most 3 menu rows can be visible.
    let mut core = TerminalCore::new(40, 4);
    core.composer_mut().load_draft("/", 1);
    let suggestions: Vec<Suggestion> = (0..20)
        .map(|index| Suggestion::new(format!("cmd{index}"), "test"))
        .collect();
    core.composer_mut().set_suggestions(suggestions, true);
    // Move the selection deep into the list.
    for _ in 0..15 {
        core.composer_mut().menu_next();
    }
    let frame = core.live_frame();
    assert!(frame.len() <= 4, "frame fits the height: {frame:?}");
    assert!(
        styled::plain_with_caret(&core.live_frame_styled())
            .iter()
            .any(|line| line == "/‸ "),
        "draft and cursor stay visible under a large menu: {frame:?}"
    );
    assert!(
        frame.iter().any(|line| line.starts_with("▌ cmd15")),
        "selected suggestion stays visible: {frame:?}"
    );
}

#[test]
fn picker_escape_consumes_submitted_provider_command_and_preserves_unrelated_draft() {
    let overview = || ProviderOverview {
        typed: Vec::new(),
        entries: Vec::new(),
        default_model: None,
        preferred: Vec::new(),
        current_model: None,
    };
    // Dismissing a picker opened by `/models` consumes the submitted
    // command instead of restoring it into the composer.
    let mut core = TerminalCore::new(80, 24);
    let _ = core.on_attached(idle_snapshot(0));
    for c in "/models".chars() {
        let _ = core.on_input(InputEvent::Char(c));
    }
    let effects = core.on_input(InputEvent::Enter);
    assert!(effects.iter().any(|effect| matches!(
        effect,
        Effect::ProviderOverview { query: Some(query) } if query.is_empty()
    )));
    let _ = core.on_provider_overview(Ok(overview()), Some(String::new()));
    assert!(core.provider_picker().is_some());
    let effects = core.on_input(InputEvent::Escape);
    assert!(core.provider_picker().is_none());
    assert!(core.draft().is_empty(), "submitted /models is not restored");
    assert!(
        effects
            .iter()
            .any(|effect| matches!(effect, Effect::Live(_)))
    );

    // The same dismissal leaves an unrelated draft typed while the
    // overview request was in flight untouched.
    let mut core = TerminalCore::new(80, 24);
    let _ = core.on_attached(idle_snapshot(0));
    for c in "/model".chars() {
        let _ = core.on_input(InputEvent::Char(c));
    }
    let effects = core.on_input(InputEvent::Enter);
    assert!(effects.iter().any(|effect| matches!(
        effect,
        Effect::ProviderOverview { query: Some(query) } if query.is_empty()
    )));
    for c in "keep this draft".chars() {
        let _ = core.on_input(InputEvent::Char(c));
    }
    assert_eq!(core.draft(), "keep this draft");
    let _ = core.on_provider_overview(Ok(overview()), Some(String::new()));
    assert!(core.provider_picker().is_some());
    let _ = core.on_input(InputEvent::Escape);
    assert!(core.provider_picker().is_none());
    assert_eq!(core.draft(), "keep this draft");
    // The submitted `/model` was consumed; a later provider error
    // must not restore it over or after the unrelated draft.
    for _ in 0..core.draft().chars().count() {
        let _ = core.on_input(InputEvent::Backspace);
    }
    assert!(core.draft().is_empty());
    let _ = core.on_provider_overview(
        Err(Fault::Invalid("offline".to_string())),
        Some(String::new()),
    );
    assert!(core.draft().is_empty(), "dismissed command is not restored");
}

/// A look without a composer of its own asks for the argument in Mote's.
#[test]
fn the_argument_of_a_command_is_typed_after_its_name_with_the_cursor_there() {
    for style in [None, Some(ComposerStyle::Legacy(Vec::new()))] {
        let mut core = TerminalCore::new(40, 10);
        let _ = core.on_attached(idle_snapshot(0));
        let _ = core.on_definitions(Ok(vec![definition("goal", CommandTarget::Session, 1)]));
        core.set_composer_style(style);
        type_text(&mut core, "/goal");
        let rows = caret_rows(&core);
        assert!(rows.contains(&"/goal› ‸ ".to_string()), "{rows:?}");
        let _ = core.on_input(InputEvent::Char('a'));
        let _ = core.on_input(InputEvent::Char('b'));
        let _ = core.on_input(InputEvent::Left);
        let rows = caret_rows(&core);
        assert!(rows.contains(&"/goal› a‸b".to_string()), "{rows:?}");
    }
}
