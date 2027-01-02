//! Typed loading and failure handling for UI style hooks.
//!
//! The caller owns when these hooks are loaded. This module owns invoking
//! them, validating their output, and choosing the same native fallback on
//! missing or failed registrations.

use serde_json::{Value, json};

use crate::extensions::host::{Loaded, UiComponent, UiSurface};
use crate::terminal::frontend::composer::{ComposerStyle, parse_composer_style};
use crate::terminal::frontend::picker::{PickerStyle, parse_picker_style};
use crate::terminal::frontend::render::MessagePrefixes;
use crate::terminal::frontend::render::markdown::{self, MarkdownStyle};
use crate::terminal::frontend::spacing::{TranscriptStyle, parse_transcript_style};
use crate::terminal::frontend::styled::StyledLine;
use crate::terminal::frontend::views::parse_ui_lines;

#[derive(Default)]
pub(super) struct Styles {
    pub(super) markdown: MarkdownStyle,
    pub(super) messages: MessagePrefixes,
    pub(super) composer: Option<ComposerStyle>,
    pub(super) picker: Option<PickerStyle>,
    pub(super) transcript: TranscriptStyle,
    pub(super) warnings: Vec<String>,
}

#[derive(Debug, thiserror::Error)]
#[error("{message}")]
struct HookFailure {
    owner: Option<String>,
    message: String,
}

fn invalid_output(surface: UiSurface, owner: Option<&str>, error: &anyhow::Error) -> HookFailure {
    HookFailure {
        owner: owner.map(str::to_string),
        message: format!(
            "ui.{} callback returned invalid data: {error:#}",
            surface.as_str()
        ),
    }
}

async fn invoke(
    host: &Loaded,
    surface: UiSurface,
    component: &UiComponent,
    args: Vec<Value>,
) -> Result<Value, HookFailure> {
    let owner = component.owner().map(str::to_string);
    host.invoke_ui_component(component, args, None)
        .await
        .map_err(|fault| HookFailure {
            owner,
            message: format!("ui.{} callback failed: {fault:?}", surface.as_str()),
        })
}

fn report<T>(
    host: &Loaded,
    result: Result<Option<T>, HookFailure>,
    fallback: Option<T>,
    warnings: &mut Vec<String>,
) -> Option<T> {
    match result {
        Ok(value) => value.or(fallback),
        Err(failure) => {
            host.report_diagnostic(failure.owner.as_deref(), failure.message.clone());
            warnings.push(failure.message);
            fallback
        }
    }
}

async fn load_markdown(host: &Loaded) -> Result<Option<MarkdownStyle>, HookFailure> {
    let surface = UiSurface::Markdown;
    let Some(component) = host.ui_component(surface) else {
        return Ok(None);
    };
    let owner = component.owner().map(str::to_string);
    let value = invoke(
        host,
        surface,
        &component,
        vec![json!({ "surface": surface.as_str() })],
    )
    .await?;
    markdown::parse_style_choices(&value)
        .map(Some)
        .map_err(|error| invalid_output(surface, owner.as_deref(), &error))
}

async fn load_transcript(host: &Loaded) -> Result<Option<TranscriptStyle>, HookFailure> {
    let surface = UiSurface::Transcript;
    let Some(component) = host.ui_component(surface) else {
        return Ok(None);
    };
    let owner = component.owner().map(str::to_string);
    let value = invoke(
        host,
        surface,
        &component,
        vec![json!({ "surface": surface.as_str() })],
    )
    .await?;
    parse_transcript_style(&value)
        .map(Some)
        .map_err(|error| invalid_output(surface, owner.as_deref(), &error))
}

async fn load_messages(host: &Loaded) -> Result<Option<MessagePrefixes>, HookFailure> {
    let surface = UiSurface::Messages;
    let Some(component) = host.ui_component(surface) else {
        return Ok(None);
    };
    let owner = component.owner().map(str::to_string);
    let mut prefixes = Vec::new();
    for role in ["user", "assistant", "message"] {
        let value = invoke(host, surface, &component, vec![json!({ "role": role })]).await?;
        let lines = parse_ui_lines(&value)
            .map_err(|error| invalid_output(surface, owner.as_deref(), &error))?;
        prefixes.push(lines);
    }
    // A look may not know this role, and an unmarked message would pass for
    // an answer.
    let message = prefixes
        .pop()
        .filter(|lines| !lines.is_empty())
        .unwrap_or_else(super::super::render::agent_message_prefix);
    let assistant = prefixes.pop().unwrap_or_default();
    let user = prefixes.pop().unwrap_or_default();
    Ok(Some(MessagePrefixes {
        user,
        assistant,
        message,
    }))
}

async fn load_composer(host: &Loaded) -> Result<Option<ComposerStyle>, HookFailure> {
    let surface = UiSurface::Composer;
    let Some(component) = host.ui_component(surface) else {
        return Ok(None);
    };
    let owner = component.owner().map(str::to_string);
    let value = invoke(
        host,
        surface,
        &component,
        vec![json!({ "surface": surface.as_str() })],
    )
    .await?;
    parse_composer_style(&value)
        .map(Some)
        .map_err(|error| invalid_output(surface, owner.as_deref(), &error))
}

async fn load_picker(host: &Loaded) -> Result<Option<PickerStyle>, HookFailure> {
    let surface = UiSurface::Picker;
    let Some(component) = host.ui_component(surface) else {
        return Ok(None);
    };
    let owner = component.owner().map(str::to_string);
    let value = invoke(
        host,
        surface,
        &component,
        vec![json!({ "surface": surface.as_str() })],
    )
    .await?;
    parse_picker_style(&value)
        .map(Some)
        .map_err(|error| invalid_output(surface, owner.as_deref(), &error))
}

/// Load the synchronous UI styles in the established callback order.
pub(super) async fn load(host: Option<&Loaded>) -> Styles {
    let Some(host) = host else {
        return Styles::default();
    };
    let mut warnings = Vec::new();
    let transcript = report(
        host,
        load_transcript(host).await,
        Some(TranscriptStyle::default()),
        &mut warnings,
    )
    .unwrap_or_default();
    let markdown = report(
        host,
        load_markdown(host).await,
        Some(MarkdownStyle::default()),
        &mut warnings,
    )
    .unwrap_or_default();
    let messages = report(
        host,
        load_messages(host).await,
        Some(MessagePrefixes::default()),
        &mut warnings,
    )
    .unwrap_or_default();
    let composer = report(host, load_composer(host).await, None, &mut warnings);
    let picker = report(host, load_picker(host).await, None, &mut warnings);
    Styles {
        markdown,
        messages,
        composer,
        picker,
        transcript,
        warnings,
    }
}

/// Load the thinking label only when the caller decides it is needed.
pub(super) async fn thinking_prefix(host: Option<&Loaded>) -> (Vec<StyledLine>, Vec<String>) {
    let fallback = super::super::render::thinking_prefix();
    let Some(host) = host else {
        return (fallback, Vec::new());
    };
    let surface = UiSurface::Messages;
    let Some(component) = host.ui_component(surface) else {
        return (fallback, Vec::new());
    };
    let owner = component.owner().map(str::to_string);
    let result = async {
        let value = invoke(
            host,
            surface,
            &component,
            vec![json!({ "role": "thinking" })],
        )
        .await?;
        if value.is_null() {
            return Ok(None);
        }
        let lines = parse_ui_lines(&value)
            .map_err(|error| invalid_output(surface, owner.as_deref(), &error))?;
        Ok((!lines.is_empty()).then_some(lines))
    }
    .await;
    let mut warnings = Vec::new();
    let prefix = report(host, result, Some(fallback), &mut warnings).unwrap_or_default();
    (prefix, warnings)
}
