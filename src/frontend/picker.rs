//! Native model picker and masked secret prompt state for the terminal.
//!
//! The picker keeps its own modal state: it never edits or clears the
//! composer draft, so dismissing it or choosing a model leaves typed
//! input intact. Rows are identified by the full [`ModelKey`], which
//! keeps two accounts offering the same provider model id distinct.

use crate::contracts::{Fault, ResultOf};
use crate::providers::catalog::management::{ModelEntry, ModelKey};
use crate::terminal::frontend::render::wrap_line;

/// Snapshot of provider choices shown by `/models` and `/model`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProviderOverview {
    pub entries: Vec<ModelEntry>,
    pub default_model: Option<ModelKey>,
    pub preferred: Vec<ModelKey>,
    pub current_model: Option<ModelKey>,
}

/// Reply from a Rust-owned provider action (`/login`, secret entry).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ProviderActionReply {
    Message(String),
    Secret { prompt: String },
}

/// Short human-readable identity of one model, including the account
/// qualifier when present so colliding model ids stay unambiguous.
pub fn model_label(key: &ModelKey) -> String {
    match &key.account {
        Some(account) => format!("{}:{}:{}", key.connection, account, key.model),
        None => format!("{}:{}", key.connection, key.model),
    }
}

/// State of the open model picker.
#[derive(Clone, Debug)]
pub struct ModelPicker {
    entries: Vec<ModelEntry>,
    query: String,
    /// Indices into `entries` matching the current filter.
    visible: Vec<usize>,
    /// Index into `visible` of the highlighted row.
    selected: usize,
    default_model: Option<ModelKey>,
    preferred: Vec<ModelKey>,
    current_model: Option<ModelKey>,
}

impl ModelPicker {
    pub fn new(overview: ProviderOverview, query: String) -> ModelPicker {
        let mut picker = ModelPicker {
            entries: overview.entries,
            query,
            visible: Vec::new(),
            selected: 0,
            default_model: overview.default_model,
            preferred: overview.preferred,
            current_model: overview.current_model,
        };
        picker.rebuild();
        picker
    }

    /// Replace the catalog snapshot while keeping the typed filter and
    /// following the highlighted model if a refresh reorders rows.
    pub fn update(&mut self, overview: ProviderOverview) {
        let highlighted = self.selected_key();
        let previous_index = self.selected;
        self.entries = overview.entries;
        self.default_model = overview.default_model;
        self.preferred = overview.preferred;
        self.current_model = overview.current_model;
        self.rebuild_keep(highlighted, previous_index);
    }

    pub fn query(&self) -> &str {
        &self.query
    }

    pub fn query_mut(&mut self) -> &mut String {
        &mut self.query
    }

    pub fn set_query(&mut self, query: String) {
        self.query = query;
        self.rebuild();
    }

    pub fn refilter(&mut self) {
        self.rebuild();
    }

    pub fn visible_entries(&self) -> Vec<&ModelEntry> {
        self.visible
            .iter()
            .filter_map(|index| self.entries.get(*index))
            .collect()
    }

    pub fn selected_index(&self) -> usize {
        self.selected
    }

    pub fn selected_entry(&self) -> Option<&ModelEntry> {
        self.visible
            .get(self.selected)
            .and_then(|index| self.entries.get(*index))
    }

    pub fn selected_key(&self) -> Option<ModelKey> {
        self.selected_entry().map(|entry| entry.key.clone())
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    pub fn move_selection(&mut self, delta: isize) {
        if self.visible.is_empty() {
            self.selected = 0;
            return;
        }
        let len = self.visible.len() as isize;
        let next = (self.selected as isize + delta).rem_euclid(len);
        self.selected = next as usize;
    }

    pub fn select_first(&mut self) {
        self.selected = 0;
    }

    pub fn select_last(&mut self) {
        self.selected = self.visible.len().saturating_sub(1);
    }

    fn rebuild(&mut self) {
        self.rebuild_keep(self.selected_key(), 0);
    }

    fn rebuild_keep(&mut self, highlighted: Option<ModelKey>, fallback_index: usize) {
        let query = self.query.to_lowercase();
        let terms: Vec<&str> = query.split_whitespace().collect();
        self.visible = self
            .entries
            .iter()
            .enumerate()
            .filter(|(_, entry)| entry_matches(entry, &terms))
            .map(|(index, _)| index)
            .collect();
        if self.visible.is_empty() {
            self.selected = 0;
            return;
        }
        let by_key = highlighted.and_then(|key| {
            self.visible
                .iter()
                .position(|index| self.entries[*index].key == key)
        });
        self.selected = by_key
            .unwrap_or(fallback_index)
            .min(self.visible.len().saturating_sub(1));
    }

    /// Rows under the picker prompt, wrapped to `width` and windowed so
    /// the highlighted row stays visible within `budget` lines.
    pub fn lines(&self, width: usize, budget: usize) -> Vec<String> {
        if budget == 0 {
            return Vec::new();
        }
        if self.entries.is_empty() {
            return vec!["no models configured — use /login to connect a provider".to_string()];
        }
        if self.visible.is_empty() {
            return vec!["no models match this filter".to_string()];
        }
        let groups: Vec<Vec<String>> = self
            .visible
            .iter()
            .enumerate()
            .filter_map(|(visible_index, entry_index)| {
                let entry = self.entries.get(*entry_index)?;
                let marker = if visible_index == self.selected {
                    "▌"
                } else {
                    " "
                };
                let mut badges = Vec::new();
                if self.current_model.as_ref() == Some(&entry.key) {
                    badges.push("current");
                }
                if self.default_model.as_ref() == Some(&entry.key) {
                    badges.push("default");
                }
                if !entry.available {
                    badges.push("unavailable");
                }
                let mut meta = vec![entry.provider.clone()];
                if let Some(label) = &entry.account_label {
                    meta.push(label.clone());
                }
                meta.push(entry.key.connection.clone());
                let state = if entry.available {
                    "available"
                } else {
                    "unavailable"
                };
                let mut text = format!(
                    "{marker} {} — {} [{}]",
                    entry.key.model,
                    meta.join(" · "),
                    state
                );
                if !badges.is_empty() {
                    text.push_str(&format!(" ({})", badges.join(", ")));
                }
                Some(wrap_line(&text, width))
            })
            .collect();
        let total: usize = groups.iter().map(Vec::len).sum();
        if total <= budget {
            return groups.into_iter().flatten().collect();
        }
        let selected = self.selected.min(groups.len().saturating_sub(1));
        let sel_start: usize = groups[..selected].iter().map(Vec::len).sum();
        let sel_len = groups[selected].len();
        let mut start = sel_start.min(total - budget);
        if sel_len <= budget && sel_start + sel_len > start + budget {
            start = sel_start + sel_len - budget;
        }
        groups
            .into_iter()
            .flatten()
            .skip(start)
            .take(budget)
            .collect()
    }
}

fn entry_matches(entry: &ModelEntry, terms: &[&str]) -> bool {
    if terms.is_empty() {
        return true;
    }
    let mut haystack = String::new();
    haystack.push_str(&entry.provider);
    haystack.push(' ');
    haystack.push_str(&entry.key.connection);
    haystack.push(' ');
    haystack.push_str(&entry.key.model);
    if let Some(account) = &entry.key.account {
        haystack.push(' ');
        haystack.push_str(account);
    }
    if let Some(label) = &entry.account_label {
        haystack.push(' ');
        haystack.push_str(label);
    }
    if entry.available {
        haystack.push_str(" available");
    } else {
        haystack.push_str(" unavailable");
    }
    let haystack = haystack.to_lowercase();
    terms.iter().all(|term| haystack.contains(term))
}

/// Secret material held in Rust. Its `Debug` output is redacted so
/// diagnostics and effects can never expose credentials.
#[derive(Clone, PartialEq, Eq, Default)]
pub struct SecretInput(String);

impl SecretInput {
    pub fn new(value: String) -> SecretInput {
        SecretInput(value)
    }

    pub fn expose(&self) -> &str {
        &self.0
    }

    pub fn into_string(self) -> String {
        self.0
    }
}

impl std::fmt::Debug for SecretInput {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str("SecretInput([redacted])")
    }
}

/// Masked Rust-owned secret entry (`/login`). The secret never enters
/// the composer draft or an extension callback.
#[derive(Clone, Debug)]
pub struct MaskedPrompt {
    prompt: String,
    value: SecretInput,
}

impl MaskedPrompt {
    pub fn new(prompt: String) -> MaskedPrompt {
        MaskedPrompt {
            prompt,
            value: SecretInput::default(),
        }
    }

    pub fn prompt(&self) -> &str {
        &self.prompt
    }

    pub fn push(&mut self, text: &str) {
        self.value.0.push_str(text);
    }

    pub fn backspace(&mut self) {
        self.value.0.pop();
    }

    pub fn value(&self) -> &str {
        &self.value.0
    }

    pub fn take_value(&mut self) -> String {
        std::mem::take(&mut self.value.0)
    }

    pub fn rendered(&self) -> String {
        format!(
            "{}: {}▌",
            self.prompt,
            "•".repeat(self.value.0.chars().count())
        )
    }
}

/// Default provider-port result when a session has no provider actions
/// wired (legacy/fake ports keep compiling and report a clear error).
pub fn provider_unavailable<T>() -> ResultOf<T> {
    Err(Fault::Invalid(
        "provider management is not available in this session".to_string(),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(connection: &str, account: Option<&str>, model: &str, available: bool) -> ModelEntry {
        ModelEntry {
            key: ModelKey::new(connection, account.map(str::to_string), model),
            provider: "openai".to_string(),
            account_label: account.map(|value| format!("Account {value}")),
            available,
        }
    }

    fn overview(
        entries: Vec<ModelEntry>,
        current: Option<&str>,
        default: Option<&str>,
    ) -> ProviderOverview {
        let find = |entries: &[ModelEntry], model: &str| {
            entries
                .iter()
                .find(|entry| entry.key.model == model)
                .map(|entry| entry.key.clone())
        };
        let current_model = current.and_then(|model| find(&entries, model));
        let default_model = default.and_then(|model| find(&entries, model));
        ProviderOverview {
            entries,
            default_model,
            preferred: Vec::new(),
            current_model,
        }
    }

    #[test]
    fn filter_matches_provider_account_model_and_availability() {
        let entries = vec![
            entry("chatgpt", Some("acct-a"), "gpt-shared", true),
            entry("chatgpt", Some("acct-b"), "gpt-shared", false),
            entry("api-key", None, "gpt-mini", true),
        ];
        let mut picker = ModelPicker::new(overview(entries, None, None), String::new());
        assert_eq!(picker.visible_entries().len(), 3);

        picker.set_query("shared acct-b".to_string());
        assert_eq!(picker.visible_entries().len(), 1);
        assert_eq!(
            picker.selected_key().unwrap().account.as_deref(),
            Some("acct-b")
        );

        picker.set_query("unavailable".to_string());
        assert_eq!(picker.visible_entries().len(), 1);
        assert!(!picker.selected_entry().unwrap().available);

        picker.set_query("api-key".to_string());
        assert_eq!(picker.selected_key().unwrap().model, "gpt-mini");

        picker.set_query("does-not-exist".to_string());
        assert!(picker.visible_entries().is_empty());
        assert!(picker.lines(80, 4)[0].contains("no models match"));
    }

    #[test]
    fn duplicate_model_ids_stay_distinct_and_navigation_wraps() {
        let entries = vec![
            entry("chatgpt", Some("acct-a"), "gpt-shared", true),
            entry("chatgpt", Some("acct-b"), "gpt-shared", true),
            entry("api-key", None, "gpt-mini", true),
        ];
        let mut picker = ModelPicker::new(overview(entries, None, None), String::new());
        picker.move_selection(1);
        assert_eq!(
            picker.selected_key().unwrap().account.as_deref(),
            Some("acct-b")
        );
        picker.move_selection(1);
        assert_eq!(picker.selected_key().unwrap().model, "gpt-mini");
        picker.move_selection(1);
        assert_eq!(
            picker.selected_key().unwrap().account.as_deref(),
            Some("acct-a")
        );
        picker.move_selection(-1);
        assert_eq!(picker.selected_key().unwrap().model, "gpt-mini");
    }

    #[test]
    fn refresh_reordering_keeps_highlighted_key() {
        let first = vec![
            entry("chatgpt", Some("a"), "gpt-a", true),
            entry("chatgpt", Some("b"), "gpt-b", true),
            entry("chatgpt", Some("c"), "gpt-c", true),
        ];
        let reordered = vec![first[2].clone(), first[0].clone(), first[1].clone()];
        let mut picker = ModelPicker::new(overview(first.clone(), None, None), String::new());
        picker.move_selection(1);
        assert_eq!(picker.selected_key().unwrap(), first[1].key);

        picker.update(overview(reordered, None, None));
        assert_eq!(picker.selected_index(), 2);
        assert_eq!(picker.selected_key().unwrap(), first[1].key);
    }

    #[test]
    fn rows_show_provider_account_model_availability_and_markers() {
        let entries = vec![
            entry("chatgpt", Some("acct-a"), "gpt-shared", true),
            entry("api-key", None, "gpt-mini", false),
        ];
        let picker = ModelPicker::new(
            overview(entries, Some("gpt-shared"), Some("gpt-shared")),
            "shared".to_string(),
        );
        let lines = picker.lines(120, 4);
        let row = lines.join("\n");
        assert!(row.contains("gpt-shared"));
        assert!(row.contains("openai"));
        assert!(row.contains("Account acct-a"));
        assert!(row.contains("[available]"));
        assert!(row.contains("(current, default)"));
    }

    #[test]
    fn masked_prompt_never_renders_secret_characters() {
        let mut prompt = MaskedPrompt::new("API key".to_string());
        prompt.push("sk-secret");
        assert_eq!(prompt.value(), "sk-secret");
        let rendered = prompt.rendered();
        assert!(!rendered.contains("sk-secret"));
        assert!(rendered.contains("•••••••••"));
        let debug = format!("{prompt:?}");
        assert!(!debug.contains("sk-secret"));
        let effect = crate::terminal::frontend::core::Effect::ProviderSecret {
            secret: SecretInput::new("sk-secret".to_string()),
        };
        let debug = format!("{effect:?}");
        assert!(!debug.contains("sk-secret"));
        assert!(debug.contains("redacted"));
        assert_eq!(prompt.take_value(), "sk-secret");
        assert_eq!(prompt.value(), "");
    }
}
