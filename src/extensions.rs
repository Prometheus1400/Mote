//! Plugin loading root: shared, pure resolution logic. The Luau host
//! (`src/extensions/host.rs`) drives the VM and calls these helpers so
//! replacement/conflict rules are settled centrally.

pub mod assets;
pub mod host;

pub use assets::{AssetMode, BUNDLED_ASSETS, BundledAsset, BundledSources};

use std::collections::BTreeSet;

use crate::contracts::{CallbackFailure, Feedback};

/// Outcome of resolving who fills one role (context manager, store, prompt
/// builder, or a replaced tool). Load order is never a tiebreak.
#[derive(Clone, Debug, PartialEq)]
pub enum RoleChoice {
    /// Explicit choice named this owner.
    Selected(String),
    /// Exactly one candidate replaced the role; use it automatically.
    SoleAuto(String),
    /// Multiple unselected candidates: warn and retain the built-in (if
    /// any). `owners` is sorted, independent of declaration order.
    Ambiguous {
        owners: Vec<String>,
        retain_builtin: bool,
    },
    /// An explicit choice named an owner that did not register.
    MissingExplicit { owner: String },
    /// No replacement; the built-in (if any) stays.
    None,
}

/// Resolve a role from the owners that registered `replaces` for it.
/// `explicit` is the owner's explicit choice from configuration, if any.
pub fn resolve_role(
    explicit: Option<&str>,
    candidate_owners: &[String],
    builtin_present: bool,
) -> RoleChoice {
    let mut unique: Vec<String> = BTreeSet::from_iter(candidate_owners.iter().cloned())
        .into_iter()
        .collect();
    unique.dedup();
    if let Some(owner) = explicit {
        if unique.iter().any(|candidate| candidate == owner) {
            return RoleChoice::Selected(owner.to_string());
        }
        return RoleChoice::MissingExplicit {
            owner: owner.to_string(),
        };
    }
    match unique.len() {
        0 => RoleChoice::None,
        1 => RoleChoice::SoleAuto(unique.remove(0)),
        _ => RoleChoice::Ambiguous {
            owners: unique,
            retain_builtin: builtin_present,
        },
    }
}

/// Resolve one exclusive command name (`command.<name>`, see
/// `crate::commands::command_role`). This is [`resolve_role`] under the
/// command vocabulary: `builtin_present` is true for `/fork`, `/compact`
/// and `/reload`, whose Rust built-ins are retained when replacements
/// conflict or an explicit owner is missing.
pub fn resolve_command(
    explicit: Option<&str>,
    candidate_owners: &[String],
    builtin_present: bool,
) -> RoleChoice {
    resolve_role(explicit, candidate_owners, builtin_present)
}

/// One completion-check result from the host's per-owner collection.
#[derive(Clone, Debug, PartialEq)]
pub struct CallbackOutcome {
    pub owner: String,
    pub source: String,
    /// `Ok(Some(text))` contributes feedback, `Ok(None)` is silent,
    /// `Err(message)` is a failure attributed to `owner`/`source`.
    pub result: Result<Option<String>, String>,
}

#[derive(Clone, Debug, PartialEq, Default)]
pub struct FeedbackBatch {
    pub feedback: Vec<Feedback>,
    pub failures: Vec<CallbackFailure>,
}

/// Reduce independent completion checks to one batch: every non-silent
/// answer becomes feedback for one continuation, every failure is reported
/// by owner, and one failure never suppresses the others.
pub fn collect_feedback(outcomes: Vec<CallbackOutcome>) -> FeedbackBatch {
    let mut batch = FeedbackBatch::default();
    for outcome in outcomes {
        match outcome.result {
            Ok(Some(text)) => batch.feedback.push(Feedback {
                owner: outcome.owner,
                source: outcome.source,
                text,
            }),
            Ok(None) => {}
            Err(message) => batch.failures.push(CallbackFailure {
                owner: outcome.owner,
                source: outcome.source,
                message,
            }),
        }
    }
    batch
}

#[cfg(test)]
mod tests {
    use super::*;

    fn owners(values: &[&str]) -> Vec<String> {
        values.iter().map(|v| v.to_string()).collect()
    }

    #[test]
    fn explicit_choice_wins_and_missing_is_reported() {
        assert_eq!(
            resolve_role(Some("b"), &owners(&["a", "b"]), true),
            RoleChoice::Selected("b".into())
        );
        assert_eq!(
            resolve_role(Some("ghost"), &owners(&["a"]), true),
            RoleChoice::MissingExplicit {
                owner: "ghost".into()
            }
        );
    }

    #[test]
    fn sole_candidate_is_automatic_and_none_stays_builtin() {
        assert_eq!(
            resolve_role(None, &owners(&["only"]), true),
            RoleChoice::SoleAuto("only".into())
        );
        assert_eq!(resolve_role(None, &[], true), RoleChoice::None);
    }

    #[test]
    fn ambiguity_is_order_independent_and_retains_builtin() {
        let forward = resolve_role(None, &owners(&["zeta", "alpha"]), true);
        let reverse = resolve_role(None, &owners(&["alpha", "zeta"]), true);
        assert_eq!(forward, reverse);
        assert_eq!(
            forward,
            RoleChoice::Ambiguous {
                owners: owners(&["alpha", "zeta"]),
                retain_builtin: true,
            }
        );
        // Duplicates do not create a false ambiguity.
        assert_eq!(
            resolve_role(None, &owners(&["solo", "solo"]), false),
            RoleChoice::SoleAuto("solo".into())
        );
        assert_eq!(
            resolve_role(None, &owners(&["a", "b"]), false),
            RoleChoice::Ambiguous {
                owners: owners(&["a", "b"]),
                retain_builtin: false,
            }
        );
    }

    #[test]
    fn command_resolution_retains_builtin_on_conflict() {
        // `/fork` has a built-in; `/goal` does not.
        assert_eq!(
            resolve_command(None, &owners(&["zeta", "alpha"]), true),
            RoleChoice::Ambiguous {
                owners: owners(&["alpha", "zeta"]),
                retain_builtin: true,
            }
        );
        assert_eq!(
            resolve_command(None, &owners(&["zeta", "alpha"]), false),
            RoleChoice::Ambiguous {
                owners: owners(&["alpha", "zeta"]),
                retain_builtin: false,
            }
        );
        assert_eq!(
            resolve_command(Some("alpha"), &owners(&["alpha", "zeta"]), true),
            RoleChoice::Selected("alpha".into())
        );
    }

    #[test]
    fn feedback_collection_keeps_all_sources_and_failures() {
        let batch = collect_feedback(vec![
            CallbackOutcome {
                owner: "reviewer".into(),
                source: "cite-files".into(),
                result: Ok(Some("cite README.md".into())),
            },
            CallbackOutcome {
                owner: "reviewer".into(),
                source: "silent".into(),
                result: Ok(None),
            },
            CallbackOutcome {
                owner: "linter".into(),
                source: "rust".into(),
                result: Err("tool unavailable".into()),
            },
            CallbackOutcome {
                owner: "linter".into(),
                source: "fmt".into(),
                result: Ok(Some("run cargo fmt".into())),
            },
        ]);
        assert_eq!(batch.feedback.len(), 2);
        assert_eq!(batch.feedback[0].owner, "reviewer");
        assert_eq!(batch.feedback[1].text, "run cargo fmt");
        assert_eq!(
            batch.failures,
            vec![CallbackFailure {
                owner: "linter".into(),
                source: "rust".into(),
                message: "tool unavailable".into(),
            }]
        );
    }
}
