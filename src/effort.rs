//! Typed reasoning-effort choices, capabilities, and request resolution.

use serde::{Deserialize, Deserializer, Serialize, Serializer};
use std::collections::HashSet;
use std::fmt;

pub const OPENAI_RESPONSES_API_KEY: &str = "openai-responses-api-key";
pub const OPENAI_RESPONSES_CHATGPT: &str = "openai-responses-chatgpt";
pub const OPENCODE_GO_COMPLETIONS: &str = "openai-completions-opencode-go";
pub const ANTHROPIC_GENAI_MESSAGES: &str = "anthropic-messages-genai";

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EffortLevel {
    Off,
    Minimal,
    Low,
    Medium,
    High,
    #[serde(rename = "xhigh")]
    XHigh,
    Max,
}

impl EffortLevel {
    pub const ORDERED: [EffortLevel; 7] = [
        Self::Off,
        Self::Minimal,
        Self::Low,
        Self::Medium,
        Self::High,
        Self::XHigh,
        Self::Max,
    ];
    const fn order(self) -> usize {
        match self {
            Self::Off => 0,
            Self::Minimal => 1,
            Self::Low => 2,
            Self::Medium => 3,
            Self::High => 4,
            Self::XHigh => 5,
            Self::Max => 6,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum EffortChoice {
    #[default]
    ProviderDefault,
    Level(EffortLevel),
}
impl fmt::Display for EffortChoice {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::ProviderDefault => f.write_str("default"),
            Self::Level(level) => f.write_str(match level {
                EffortLevel::Off => "off",
                EffortLevel::Minimal => "minimal",
                EffortLevel::Low => "low",
                EffortLevel::Medium => "medium",
                EffortLevel::High => "high",
                EffortLevel::XHigh => "xhigh",
                EffortLevel::Max => "max",
            }),
        }
    }
}
impl Serialize for EffortChoice {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        s.serialize_str(&self.to_string())
    }
}
impl<'de> Deserialize<'de> for EffortChoice {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let value = String::deserialize(d)?;
        if value == "default" {
            return Ok(Self::ProviderDefault);
        }
        let level = match value.as_str() {
            "off" => EffortLevel::Off,
            "minimal" => EffortLevel::Minimal,
            "low" => EffortLevel::Low,
            "medium" => EffortLevel::Medium,
            "high" => EffortLevel::High,
            "xhigh" => EffortLevel::XHigh,
            "max" => EffortLevel::Max,
            _ => {
                return Err(serde::de::Error::custom(format!(
                    "unknown effort choice `{value}`"
                )));
            }
        };
        Ok(Self::Level(level))
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SupportedEfforts(Vec<EffortLevel>);
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum SupportedEffortsError {
    #[error("no effort levels are listed")]
    Empty,
    #[error("effort level {0:?} is listed twice")]
    Duplicate(EffortLevel),
    #[error("the effort levels are out of order")]
    OutOfOrder,
}
impl Serialize for SupportedEfforts {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        self.0.serialize(s)
    }
}
impl<'de> Deserialize<'de> for SupportedEfforts {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        Self::new(Vec::<EffortLevel>::deserialize(d)?).map_err(serde::de::Error::custom)
    }
}
impl SupportedEfforts {
    pub fn new(levels: Vec<EffortLevel>) -> Result<Self, SupportedEffortsError> {
        if levels.is_empty() {
            return Err(SupportedEffortsError::Empty);
        }
        let mut seen = HashSet::new();
        for level in &levels {
            if !seen.insert(*level) {
                return Err(SupportedEffortsError::Duplicate(*level));
            }
        }
        if levels
            .windows(2)
            .any(|pair| pair[0].order() >= pair[1].order())
        {
            return Err(SupportedEffortsError::OutOfOrder);
        }
        Ok(Self(levels))
    }
    pub fn levels(&self) -> &[EffortLevel] {
        &self.0
    }
    pub fn contains(&self, level: EffortLevel) -> bool {
        self.0.contains(&level)
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", content = "levels", rename_all = "snake_case")]
#[derive(Default)]
pub enum EffortSupport {
    #[default]
    Unknown,
    Unsupported,
    Levels(SupportedEfforts),
}
impl EffortSupport {
    pub fn validated(levels: Vec<EffortLevel>) -> Result<Self, SupportedEffortsError> {
        SupportedEfforts::new(levels).map(Self::Levels)
    }
    pub fn levels(&self) -> Option<&SupportedEfforts> {
        match self {
            Self::Levels(v) => Some(v),
            Self::Unknown | Self::Unsupported => None,
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", content = "value", rename_all = "snake_case")]
pub enum NativeEffort {
    #[default]
    Omitted,
    Boolean(bool),
    Level(EffortLevel),
    Budget(u64),
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ResolvedEffort {
    pub requested: EffortChoice,
    /// Unset for the provider default.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effective: Option<EffortLevel>,
    pub native: NativeEffort,
    pub output_reserve: usize,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub adjustment: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ResolveMode {
    Explicit,
    Restored,
}
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum EffortResolveError {
    #[error("it is not known which effort levels the model has")]
    UnknownSupport,
    #[error("the model has no effort levels")]
    Unsupported,
    #[error("the model has no effort level {0:?}")]
    UnsupportedLevel(EffortLevel),
}

/// Resolve an explicit effort choice against what a route supports.
///
/// # Examples
///
/// ```
/// use mote::effort::{EffortChoice, EffortLevel, EffortSupport, resolve_explicit};
///
/// let support = EffortSupport::validated(vec![EffortLevel::Low, EffortLevel::High]).unwrap();
/// let resolved = resolve_explicit(EffortChoice::Level(EffortLevel::High), &support).unwrap();
/// assert_eq!(resolved.effective, Some(EffortLevel::High));
///
/// let unsupported = EffortChoice::Level(EffortLevel::Max);
/// assert!(resolve_explicit(unsupported, &support).is_err());
/// ```
pub fn resolve_explicit(
    choice: EffortChoice,
    support: &EffortSupport,
) -> Result<ResolvedEffort, EffortResolveError> {
    resolve(choice, support, ResolveMode::Explicit)
}
pub fn resolve_restored(
    choice: EffortChoice,
    support: &EffortSupport,
) -> Result<ResolvedEffort, EffortResolveError> {
    resolve(choice, support, ResolveMode::Restored)
}

fn resolve(
    choice: EffortChoice,
    support: &EffortSupport,
    mode: ResolveMode,
) -> Result<ResolvedEffort, EffortResolveError> {
    let levels = match support {
        EffortSupport::Unknown | EffortSupport::Unsupported
            if choice == EffortChoice::ProviderDefault =>
        {
            return Ok(ResolvedEffort {
                requested: choice,
                ..ResolvedEffort::default()
            });
        }
        EffortSupport::Unknown if mode == ResolveMode::Restored => {
            return Ok(unavailable_retained(
                choice,
                "route capability is unknown; provider default is used",
            ));
        }
        EffortSupport::Unsupported if mode == ResolveMode::Restored => {
            return Ok(unavailable_retained(
                choice,
                "route does not support an effort setting; provider default is used",
            ));
        }
        EffortSupport::Unknown => return Err(EffortResolveError::UnknownSupport),
        EffortSupport::Unsupported => return Err(EffortResolveError::Unsupported),
        EffortSupport::Levels(levels) => levels,
    };
    let (effective, adjustment) = match choice {
        EffortChoice::ProviderDefault => (None, None),
        EffortChoice::Level(level) if levels.contains(level) => (Some(level), None),
        EffortChoice::Level(level) if mode == ResolveMode::Explicit => {
            return Err(EffortResolveError::UnsupportedLevel(level));
        }
        EffortChoice::Level(level) => {
            let replacement = levels
                .levels()
                .iter()
                .copied()
                .filter(|v| v.order() >= level.order())
                .min_by_key(|v| v.order())
                .or_else(|| {
                    levels
                        .levels()
                        .iter()
                        .copied()
                        .filter(|v| v.order() < level.order())
                        .max_by_key(|v| v.order())
                })
                .expect("validated support is nonempty");
            (
                Some(replacement),
                Some(format!("{level:?} is unavailable; using {replacement:?}")),
            )
        }
    };
    Ok(ResolvedEffort {
        requested: choice,
        effective,
        native: effective.map(NativeEffort::Level).unwrap_or_default(),
        output_reserve: 0,
        adjustment,
    })
}

fn unavailable_retained(choice: EffortChoice, adjustment: &str) -> ResolvedEffort {
    ResolvedEffort {
        requested: choice,
        effective: None,
        native: NativeEffort::Omitted,
        output_reserve: 0,
        adjustment: Some(adjustment.to_string()),
    }
}

/// Resolve a concrete provider protocol and exact model, including its native wire representation and output reserve.
pub fn resolve_for_route(
    provider: &str,
    protocol: &str,
    model: &str,
    choice: EffortChoice,
    mode: ResolveMode,
) -> Result<ResolvedEffort, EffortResolveError> {
    let support = capability(provider, protocol, model);
    let mut resolved = resolve(choice, &support, mode)?;
    let Some(level) = resolved.effective else {
        return Ok(resolved);
    };
    match (protocol, model, level) {
        (OPENAI_RESPONSES_API_KEY | OPENAI_RESPONSES_CHATGPT, _, EffortLevel::Off) => {
            resolved.native = NativeEffort::Level(EffortLevel::Off)
        }
        (OPENAI_RESPONSES_API_KEY | OPENAI_RESPONSES_CHATGPT, _, level) => {
            resolved.native = NativeEffort::Level(level)
        }
        (OPENCODE_GO_COMPLETIONS, _, EffortLevel::Off) => {
            resolved.native = NativeEffort::Boolean(false)
        }
        (OPENCODE_GO_COMPLETIONS, _, level) => resolved.native = NativeEffort::Level(level),
        (
            ANTHROPIC_GENAI_MESSAGES,
            "claude-opus-4-5"
            | "claude-opus-4-5-20251101"
            | "claude-sonnet-4-5"
            | "claude-sonnet-4-5-20250929",
            EffortLevel::Off,
        ) => resolved.native = NativeEffort::Boolean(false),
        (
            ANTHROPIC_GENAI_MESSAGES,
            "claude-opus-4-5"
            | "claude-opus-4-5-20251101"
            | "claude-sonnet-4-5"
            | "claude-sonnet-4-5-20250929",
            level,
        ) => {
            let budget = match level {
                EffortLevel::Minimal => 1024,
                EffortLevel::Low => 2048,
                EffortLevel::Medium => 8192,
                EffortLevel::High => 16384,
                _ => 16384,
            };
            resolved.native = NativeEffort::Budget(budget);
            resolved.output_reserve = budget as usize + 1024;
        }
        (ANTHROPIC_GENAI_MESSAGES, _, EffortLevel::Off) => {
            resolved.native = NativeEffort::Boolean(false)
        }
        (ANTHROPIC_GENAI_MESSAGES, _, level) => resolved.native = NativeEffort::Level(level),
        _ => {}
    }
    Ok(resolved)
}

/// Exact route capability table. Unknown routes remain usable only at provider default.
pub fn capability(provider: &str, protocol: &str, model: &str) -> EffortSupport {
    let levels: &[EffortLevel] = match (provider, protocol, model) {
        ("openai", OPENAI_RESPONSES_API_KEY, "gpt-5.1")
        | ("openai", OPENAI_RESPONSES_CHATGPT, "gpt-5.1") => &[
            EffortLevel::Off,
            EffortLevel::Low,
            EffortLevel::Medium,
            EffortLevel::High,
        ],
        ("openai", OPENAI_RESPONSES_API_KEY | OPENAI_RESPONSES_CHATGPT, "gpt-5.2" | "gpt-5.4") => {
            &[
                EffortLevel::Off,
                EffortLevel::Low,
                EffortLevel::Medium,
                EffortLevel::High,
                EffortLevel::XHigh,
            ]
        }
        (
            "openai",
            OPENAI_RESPONSES_API_KEY | OPENAI_RESPONSES_CHATGPT,
            "gpt-6-luna" | "gpt-6-sol",
        ) => &[
            EffortLevel::Off,
            EffortLevel::Low,
            EffortLevel::Medium,
            EffortLevel::High,
            EffortLevel::XHigh,
            EffortLevel::Max,
        ],
        (
            "openai",
            OPENAI_RESPONSES_API_KEY | OPENAI_RESPONSES_CHATGPT,
            "gpt-6.1-sol" | "gpt-6.3-astra",
        ) => &[
            EffortLevel::Low,
            EffortLevel::Medium,
            EffortLevel::High,
            EffortLevel::XHigh,
            EffortLevel::Max,
        ],
        ("opencode-go", OPENCODE_GO_COMPLETIONS, "deepseek-v4.1-flash") => &[
            EffortLevel::Off,
            EffortLevel::Low,
            EffortLevel::High,
            EffortLevel::Max,
        ],
        (
            "anthropic",
            ANTHROPIC_GENAI_MESSAGES,
            "claude-opus-4-5"
            | "claude-opus-4-5-20251101"
            | "claude-sonnet-4-5"
            | "claude-sonnet-4-5-20250929",
        ) => &[
            EffortLevel::Off,
            EffortLevel::Minimal,
            EffortLevel::Low,
            EffortLevel::Medium,
            EffortLevel::High,
        ],
        ("anthropic", ANTHROPIC_GENAI_MESSAGES, "claude-opus-4-6" | "claude-sonnet-4-6") => &[
            EffortLevel::Off,
            EffortLevel::Low,
            EffortLevel::Medium,
            EffortLevel::High,
            EffortLevel::Max,
        ],
        _ => return EffortSupport::Unknown,
    };
    EffortSupport::validated(levels.to_vec()).expect("static effort levels are ordered and unique")
}

#[cfg(test)]
mod tests {
    use super::*;

    // Lua gets JSON null as `mote.null`, which is truthy, so a plugin would take
    // it for a level.
    #[test]
    fn the_provider_default_leaves_the_effective_level_out() {
        let value = serde_json::to_value(ResolvedEffort::default()).unwrap();
        assert_eq!(value.get("effective"), None);
        let read: ResolvedEffort = serde_json::from_value(value).unwrap();
        assert_eq!(read, ResolvedEffort::default());
    }

    #[test]
    fn route_resolution_assigns_native_budget_and_output_room() {
        let resolved = resolve_for_route(
            "anthropic",
            ANTHROPIC_GENAI_MESSAGES,
            "claude-opus-4-5",
            EffortChoice::Level(EffortLevel::Low),
            ResolveMode::Explicit,
        )
        .unwrap();
        assert_eq!(resolved.native, NativeEffort::Budget(2048));
        assert_eq!(resolved.output_reserve, 3072);
        let go = resolve_for_route(
            "opencode-go",
            OPENCODE_GO_COMPLETIONS,
            "deepseek-v4.1-flash",
            EffortChoice::Level(EffortLevel::Off),
            ResolveMode::Explicit,
        )
        .unwrap();
        assert_eq!(go.native, NativeEffort::Boolean(false));
    }
}
