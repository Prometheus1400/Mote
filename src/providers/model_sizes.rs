//! How much context the models of the built-in connections hold, and how much
//! of it Mote uses.
//!
//! Most sizes come from [models.dev](https://models.dev), through
//! `third_party/models.dev/update.py`. Mote never fetches them itself.

use std::collections::BTreeMap;
use std::sync::LazyLock;

use serde::Deserialize;

use crate::contracts::Limits;
use crate::providers::catalog::CHATGPT_CONNECTION_ID;
use crate::session::usage::WindowSource;

/// Budget for a model of unknown size.
pub const UNLISTED_LIMITS: Limits = Limits {
    window: 100_000,
    reserve: 1_000,
    framing: 100,
};

/// Most context Mote uses without being told to. A longer request costs more
/// each time, whatever the model can hold.
pub const DEFAULT_CAP: usize = 272_000;

/// Reply room kept free in a window of known size.
const REPLY_ROOM: usize = 8_000;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
struct ModelSize {
    context: usize,
    /// Prompt size above which the provider charges a higher rate.
    price_step: Option<usize>,
}

/// Connection, then model.
static LISTED: LazyLock<BTreeMap<String, BTreeMap<String, ModelSize>>> = LazyLock::new(|| {
    serde_json::from_str(include_str!("model_sizes.json")).expect("model_sizes.json is valid")
});

/// models.dev does not cover ChatGPT accounts. These are the sizes Pi lists,
/// as its backend reported them in November and December 2026; see
/// `third_party/models.dev/README.md`.
const CHATGPT: [(&str, usize); 11] = [
    ("gpt-5.6-luna", 272_000),
    ("gpt-5.6-sol", 272_000),
    ("gpt-5.6-terra", 272_000),
    ("gpt-6-astra", 272_000),
    ("gpt-6-luna", 272_000),
    ("gpt-6-sol", 272_000),
    ("gpt-6.1-sol", 500_000),
    ("gpt-6.1-terra", 500_000),
    ("gpt-6.2-astra", 272_000),
    ("gpt-6.2-sol", 500_000),
    ("gpt-6.3-astra", 272_000),
];

fn listed(connection: &str, model: &str) -> Option<ModelSize> {
    if connection == CHATGPT_CONNECTION_ID {
        let (_, context) = CHATGPT.iter().find(|(id, _)| *id == model)?;
        return Some(ModelSize {
            context: *context,
            price_step: None,
        });
    }
    LISTED.get(connection)?.get(model).copied()
}

/// models.dev context window for a model on any known connection, used
/// before the unlisted default when a provider has no size for it.
pub(super) fn window_for(connection: &str, model: &str) -> Option<usize> {
    listed(connection, model)
        .or_else(|| {
            LISTED
                .values()
                .find_map(|models| models.get(model).copied())
        })
        .map(|size| size.context)
}

/// Limits for a window of known size.
pub(super) fn sized(window: usize) -> Limits {
    Limits {
        window,
        reserve: REPLY_ROOM.min(window / 4),
        framing: UNLISTED_LIMITS.framing,
    }
}

/// Budget for a model on a built-in connection, and what its window stands for.
pub(super) fn default_budget(connection: &str, model: &str) -> (Limits, WindowSource) {
    let Some(size) = listed(connection, model) else {
        return (UNLISTED_LIMITS, WindowSource::Budget);
    };
    let window = size
        .context
        .min(size.price_step.unwrap_or(DEFAULT_CAP))
        .min(DEFAULT_CAP);
    let source = if window == size.context {
        WindowSource::Stated
    } else {
        WindowSource::Budget
    };
    (sized(window), source)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::providers::ANTHROPIC_CONNECTION_ID;
    use crate::providers::catalog::{API_KEY_CONNECTION_ID, OPENCODE_GO_CONNECTION_ID};
    use crate::providers::opencode_go::DEEPSEEK_V4_1_FLASH_MODEL_ID;

    #[test]
    fn a_go_model_without_discovered_limits_can_use_another_connections_size() {
        assert_eq!(
            window_for(OPENCODE_GO_CONNECTION_ID, "claude-opus-5-6"),
            listed(ANTHROPIC_CONNECTION_ID, "claude-opus-5-6").map(|size| size.context)
        );
        assert!(window_for(OPENCODE_GO_CONNECTION_ID, "claude-opus-5-6").is_some());
    }

    #[test]
    fn a_window_is_the_model_size_up_to_the_cap_and_the_price_step() {
        use WindowSource::{Budget, Stated};
        for (connection, model, window, source) in [
            (ANTHROPIC_CONNECTION_ID, "claude-haiku-4-5", 200_000, Stated),
            (ANTHROPIC_CONNECTION_ID, "claude-opus-5-6", 272_000, Budget),
            // Five times the price above 100,000 tokens.
            (ANTHROPIC_CONNECTION_ID, "claude-haiku-5-5", 100_000, Budget),
            (API_KEY_CONNECTION_ID, "gpt-4o", 128_000, Stated),
            (API_KEY_CONNECTION_ID, "gpt-6.3-astra", 272_000, Budget),
            (CHATGPT_CONNECTION_ID, "gpt-6.3-astra", 272_000, Stated),
            (CHATGPT_CONNECTION_ID, "gpt-6.2-sol", 272_000, Budget),
            (API_KEY_CONNECTION_ID, "made-up", 100_000, Budget),
            // Listed for another connection only.
            (CHATGPT_CONNECTION_ID, "gpt-4o", 100_000, Budget),
        ] {
            let (limits, found) = default_budget(connection, model);
            assert_eq!((limits.window, found), (window, source), "{model}");
        }
    }

    #[test]
    fn the_shipped_list_covers_each_connection_with_usable_sizes() {
        assert_eq!(
            LISTED.keys().collect::<Vec<_>>(),
            [
                ANTHROPIC_CONNECTION_ID,
                API_KEY_CONNECTION_ID,
                OPENCODE_GO_CONNECTION_ID
            ]
        );
        assert!(listed(OPENCODE_GO_CONNECTION_ID, DEEPSEEK_V4_1_FLASH_MODEL_ID).is_some());
        for (model, size) in LISTED.values().flatten() {
            assert!(size.context > REPLY_ROOM, "{model}");
            assert!(
                size.price_step.is_none_or(|step| step > REPLY_ROOM),
                "{model}"
            );
        }
    }
}
