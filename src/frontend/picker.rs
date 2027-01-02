//! Native model picker and masked secret prompt state for the terminal.
//!
//! The picker keeps its own modal state: it never edits or clears the
//! composer draft, so dismissing it or choosing a model leaves typed
//! input intact. Rows are identified by the full [`ModelKey`], which
//! keeps two accounts offering the same provider model id distinct.

use crate::contracts::{Fault, ResultOf};
use crate::providers::catalog::management::{ModelEntry, ModelKey};
use crate::sanitize::sanitize_text;
use anyhow::Context as _;
use serde_json::Value as JsonValue;

use super::composer::clip_styled_line;
use super::styled::{Alignment, Attributes, Caret, SemanticToken, Span, StyledLine, Token, tokens};
use crate::terminal::frontend::render::wrap_line;

/// Snapshot of provider choices shown by `/models` and `/model`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProviderOverview {
    pub entries: Vec<ModelEntry>,
    pub default_model: Option<ModelKey>,
    pub preferred: Vec<ModelKey>,
    pub current_model: Option<ModelKey>,
    /// Connected connections that also take a typed `connection:model-id`.
    pub typed: Vec<String>,
}

/// One row of the `/login` list.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LoginChoice {
    /// The argument `/login` takes for it.
    pub connection: String,
    pub title: String,
    /// How it signs in and bills.
    pub detail: String,
    /// How it is connected already. Names a variable, never a value.
    pub connected: Option<String>,
}

/// Reply from a Rust-owned provider action (`/login`, secret entry).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ProviderActionReply {
    Message(String),
    Secret {
        prompt: String,
    },
    /// `/login` without a provider: what there is to connect.
    Choose(Vec<LoginChoice>),
    /// A sign-in succeeded.
    Connected {
        connection: String,
        message: String,
        /// The model in use afterwards, when there is one.
        model: Option<String>,
    },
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
    typed: Vec<String>,
    /// The last entry is the typed ID, not part of the catalog.
    has_typed_entry: bool,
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
            typed: overview.typed,
            has_typed_entry: false,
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
        self.has_typed_entry = false;
        self.typed = overview.typed;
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

    /// The entry for a `connection:model-id` that no catalog lists.
    fn typed_entry(&self) -> Option<ModelEntry> {
        let (connection, model) = self.query.trim().split_once(':')?;
        let listed = self
            .entries
            .iter()
            .any(|entry| entry.key.connection == connection && entry.key.model == model);
        let usable = !model.is_empty()
            && !model.contains(char::is_whitespace)
            && self.typed.iter().any(|typed| typed == connection);
        (usable && !listed).then(|| ModelEntry {
            key: ModelKey::new(connection, None, model),
            provider: connection.to_string(),
            account_label: None,
            available: true,
        })
    }

    /// What to say instead of an empty list when an ID can be typed.
    fn typing_hint(&self) -> Option<String> {
        if !self.visible.is_empty() {
            return None;
        }
        let query = self.query.trim();
        match query.strip_suffix(':') {
            Some(connection) if self.typed.iter().any(|typed| typed == connection) => {
                Some(format!("type the model ID after {query} and press Enter"))
            }
            _ => {
                let connection = self.typed.first().filter(|_| self.entries.is_empty())?;
                Some(format!("type {connection}:MODEL-ID and press Enter"))
            }
        }
    }

    fn rebuild_keep(&mut self, highlighted: Option<ModelKey>, fallback_index: usize) {
        if self.has_typed_entry {
            self.entries.pop();
            self.has_typed_entry = false;
        }
        if let Some(entry) = self.typed_entry() {
            self.entries.push(entry);
            self.has_typed_entry = true;
        }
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
        if let Some(hint) = self.typing_hint() {
            return wrap_line(&hint, width);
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
                if entry.key.connection != entry.provider {
                    meta.push(entry.key.connection.clone());
                }
                let mut text = format!("{marker} {} — {}", entry.key.model, meta.join(" · "));
                if entry.available {
                    text.push_str(" [available]");
                }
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
    let mut haystack = model_label(&entry.key);
    haystack.push(' ');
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

    /// Number of masked input cells (never exposes the secret value).
    pub fn mask_len(&self) -> usize {
        self.value.0.chars().count()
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
            "{}: {}",
            self.prompt,
            "•".repeat(self.value.0.chars().count())
        )
    }
}

/// Semantic presentation choices returned by the `picker` UI hook
/// callback. Rust owns grouping, filtering, match highlighting, clipping and
/// the scrolling window; Lua chooses markers, labels and semantic tokens.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PickerTokens {
    pub title: SemanticToken,
    pub query_prefix: SemanticToken,
    pub query_text: SemanticToken,
    pub marker_selected: SemanticToken,
    pub marker_unselected: SemanticToken,
    pub group: SemanticToken,
    pub model: SemanticToken,
    /// The name in the selected row. The same as the others when missing.
    pub selected: Option<SemanticToken>,
    pub provider: SemanticToken,
    pub account: SemanticToken,
    pub connection: SemanticToken,
    pub state: SemanticToken,
    pub unavailable: SemanticToken,
    pub badge_current: SemanticToken,
    pub badge_default: SemanticToken,
    pub badge_unavailable: SemanticToken,
    pub highlight: SemanticToken,
    pub empty: SemanticToken,
    pub hint: SemanticToken,
}

impl PickerTokens {
    /// The token of the name in a row.
    pub fn name(&self, selected: bool, available: bool) -> SemanticToken {
        match self.selected {
            _ if !available => self.unavailable,
            Some(token) if selected => token,
            _ => self.model,
        }
    }
}

impl Default for PickerTokens {
    fn default() -> Self {
        PickerTokens {
            title: SemanticToken::TextSecondary,
            query_prefix: SemanticToken::ComposerPrompt,
            query_text: SemanticToken::TextPrimary,
            marker_selected: SemanticToken::Accent,
            marker_unselected: SemanticToken::TextMuted,
            group: SemanticToken::Accent,
            model: SemanticToken::TextPrimary,
            selected: None,
            provider: SemanticToken::TextSecondary,
            account: SemanticToken::TextSecondary,
            connection: SemanticToken::TextMuted,
            state: SemanticToken::Success,
            unavailable: SemanticToken::Error,
            badge_current: SemanticToken::Accent,
            badge_default: SemanticToken::Success,
            badge_unavailable: SemanticToken::Error,
            highlight: SemanticToken::Accent,
            empty: SemanticToken::TextMuted,
            hint: SemanticToken::TextMuted,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PickerPresentation {
    pub title: String,
    pub query_prefix: String,
    pub hint: String,
    pub empty_configured: String,
    pub empty_filtered: String,
    pub marker_selected: String,
    pub marker_unselected: String,
    pub marker_current: String,
    pub marker_default: String,
    pub marker_unavailable: String,
    pub max_rows: usize,
    pub tokens: PickerTokens,
}

impl Default for PickerPresentation {
    fn default() -> Self {
        PickerPresentation {
            title: "Select model".to_string(),
            query_prefix: "models> ".to_string(),
            hint: "Enter/Ctrl+S save default · Ctrl+P cycle · Esc close".to_string(),
            empty_configured: "no models configured — use /login to connect a provider".to_string(),
            empty_filtered: "no models match this filter".to_string(),
            marker_selected: "▌".to_string(),
            marker_unselected: " ".to_string(),
            marker_current: "●".to_string(),
            marker_default: "★".to_string(),
            marker_unavailable: "⊘".to_string(),
            max_rows: 12,
            tokens: PickerTokens::default(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
// There is one at a time, so its size does not matter.
#[expect(
    clippy::large_enum_variant,
    reason = "a style is made once per picker, so boxing would save nothing"
)]
pub enum PickerStyle {
    Structured(PickerPresentation),
    Legacy(Vec<StyledLine>),
}

pub fn parse_picker_style(value: &JsonValue) -> anyhow::Result<PickerStyle> {
    let structured = value.as_object().is_some_and(|object| {
        [
            "title",
            "query_prefix",
            "hint",
            "empty",
            "empty_filtered",
            "markers",
            "tokens",
            "max_rows",
        ]
        .iter()
        .any(|key| object.contains_key(*key))
    });
    if !structured {
        return super::views::parse_ui_lines(value).map(PickerStyle::Legacy);
    }
    PickerPresentation::default()
        .restyled(value)
        .map(PickerStyle::Structured)
}

impl PickerPresentation {
    /// This look with the fields of `value` in place of its own.
    pub fn restyled(self, value: &JsonValue) -> anyhow::Result<PickerPresentation> {
        let object = value
            .as_object()
            .context("picker UI component must be an object")?;
        let mut config = self;
        for (field, target) in [
            ("title", &mut config.title),
            ("query_prefix", &mut config.query_prefix),
            ("hint", &mut config.hint),
            ("empty_filtered", &mut config.empty_filtered),
        ] {
            if let Some(value) = object.get(field) {
                *target = value
                    .as_str()
                    .with_context(|| format!("picker field '{field}' must be a string"))?
                    .to_string();
            }
        }
        if let Some(value) = object.get("empty") {
            config.empty_configured = value
                .as_str()
                .context("picker field 'empty' must be a string")?
                .to_string();
        }
        if let Some(value) = object.get("max_rows") {
            config.max_rows = value
                .as_u64()
                .context("picker field 'max_rows' must be a non-negative integer")?
                .max(1) as usize;
        }
        if let Some(value) = object.get("markers") {
            let markers = value
                .as_object()
                .context("picker field 'markers' must be an object")?;
            for (key, target) in [
                ("selected", &mut config.marker_selected),
                ("unselected", &mut config.marker_unselected),
                ("current", &mut config.marker_current),
                ("default", &mut config.marker_default),
                ("unavailable", &mut config.marker_unavailable),
            ] {
                if let Some(value) = markers.get(key) {
                    *target = value
                        .as_str()
                        .with_context(|| format!("picker marker '{key}' must be a string"))?
                        .to_string();
                }
            }
        }
        if let Some(value) = object.get("tokens") {
            let tokens = value
                .as_object()
                .context("picker field 'tokens' must be an object")?;
            for (key, value) in tokens {
                let token = value
                    .as_str()
                    .with_context(|| format!("picker token '{key}' must be a string"))?;
                let token = SemanticToken::from_name(token).ok_or_else(|| {
                    anyhow::anyhow!("picker token '{key}' references unknown token '{token}'")
                })?;
                let slot = match key.as_str() {
                    "title" => &mut config.tokens.title,
                    "query_prefix" => &mut config.tokens.query_prefix,
                    "query_text" => &mut config.tokens.query_text,
                    "marker_selected" => &mut config.tokens.marker_selected,
                    "marker_unselected" => &mut config.tokens.marker_unselected,
                    "group" => &mut config.tokens.group,
                    "model" => &mut config.tokens.model,
                    "selected" => config.tokens.selected.insert(token),
                    "provider" => &mut config.tokens.provider,
                    "account" => &mut config.tokens.account,
                    "connection" => &mut config.tokens.connection,
                    "state" => &mut config.tokens.state,
                    "unavailable" => &mut config.tokens.unavailable,
                    "badge_current" => &mut config.tokens.badge_current,
                    "badge_default" => &mut config.tokens.badge_default,
                    "badge_unavailable" => &mut config.tokens.badge_unavailable,
                    "highlight" => &mut config.tokens.highlight,
                    "empty" => &mut config.tokens.empty,
                    "hint" => &mut config.tokens.hint,
                    other => anyhow::bail!("picker unknown token role '{other}'"),
                };
                *slot = token;
            }
        }
        Ok(config)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PickerFrame {
    pub title: StyledLine,
    pub query: StyledLine,
    pub rows: Vec<StyledLine>,
    pub hint: StyledLine,
    /// Row index inside `rows` of the highlighted entry, when present.
    pub selected_row: Option<usize>,
    pub total_rows: usize,
    pub scroll: usize,
}

impl PickerFrame {
    pub fn lines(&self) -> Vec<StyledLine> {
        let mut lines = Vec::new();
        if !self.title.spans.is_empty() {
            lines.push(self.title.clone());
        }
        lines.push(self.query.clone());
        lines.extend(self.rows.iter().cloned());
        if !self.hint.spans.is_empty() {
            lines.push(self.hint.clone());
        }
        lines
    }
}

pub(super) fn picker_line(spans: Vec<Span>) -> StyledLine {
    StyledLine::new(spans).with_alignment(Alignment::Left)
}

pub(super) fn highlight_spans(
    spans: Vec<Span>,
    terms: &[String],
    token: SemanticToken,
    attributes: Attributes,
) -> Vec<Span> {
    if terms.is_empty() {
        return spans;
    }
    let lowered_terms: Vec<Vec<char>> = terms
        .iter()
        .filter(|term| !term.is_empty())
        .map(|term| {
            term.chars()
                .map(|c| c.to_lowercase().next().unwrap_or(c))
                .collect()
        })
        .collect();
    let mut out = Vec::new();
    for span in spans {
        let chars: Vec<char> = span.text.chars().collect();
        let lowered: Vec<char> = chars
            .iter()
            .map(|c| c.to_lowercase().next().unwrap_or(*c))
            .collect();
        let mut matched = vec![false; chars.len()];
        for term in &lowered_terms {
            if term.is_empty() || term.len() > chars.len() {
                continue;
            }
            for start in 0..=chars.len() - term.len() {
                if lowered[start..start + term.len()] == term[..] {
                    for slot in &mut matched[start..start + term.len()] {
                        *slot = true;
                    }
                }
            }
        }
        if !matched.iter().any(|m| *m) {
            out.push(span);
            continue;
        }
        let mut index = 0usize;
        while index < chars.len() {
            let is_match = matched[index];
            let start = index;
            while index < chars.len() && matched[index] == is_match {
                index += 1;
            }
            let text: String = chars[start..index].iter().collect();
            if is_match {
                out.push(Span {
                    text,
                    token: Token::from(token),
                    attributes,
                    background: span.background.clone(),
                    url: span.url.clone(),
                });
            } else {
                out.push(Span {
                    text,
                    token: span.token.clone(),
                    attributes: span.attributes,
                    background: span.background.clone(),
                    url: span.url.clone(),
                });
            }
        }
    }
    out
}

impl ModelPicker {
    /// Structured, grouped and match-highlighted picker frame. The legacy
    /// `lines` method remains for plain/footer-free sinks.
    pub fn styled_frame(
        &self,
        width: usize,
        height: usize,
        presentation: &PickerPresentation,
    ) -> PickerFrame {
        let width = width.max(1);
        let title_text = sanitize_text(&presentation.title);
        let title = picker_line(vec![Span::new(
            title_text.clone(),
            Token::from(presentation.tokens.title),
        )]);
        let title = clip_styled_line(&title, width);
        let query_prefix = truncate_tail(
            &sanitize_text(&presentation.query_prefix),
            width.saturating_sub(1),
        );
        // The cursor has a cell after the query.
        let query_budget = width
            .saturating_sub(super::styled::display_width(&query_prefix))
            .saturating_sub(1);
        let query_text = truncate_tail(&sanitize_text(self.query()), query_budget);
        let query = picker_line(vec![
            Span::new(query_prefix, Token::from(presentation.tokens.query_prefix)),
            Span::new(query_text, Token::from(presentation.tokens.query_text)),
            Span::new(" ", Token::from(presentation.tokens.query_text))
                .with_attributes(Attributes::caret(Caret::Default)),
        ]);
        let hint = picker_line(vec![Span::new(
            sanitize_text(&presentation.hint),
            Token::from(presentation.tokens.hint),
        )]);
        let hint = clip_styled_line(&hint, width);

        // Prioritize the focused query and the highlighted entry when
        // crowded. Title and hint are only added when the frame has room for
        // them without hiding every choice.
        let (title, hint, budget) = if height >= 4 {
            (
                title,
                hint,
                height.saturating_sub(3).min(presentation.max_rows),
            )
        } else {
            (
                picker_line(Vec::new()),
                picker_line(Vec::new()),
                height.saturating_sub(1).min(presentation.max_rows),
            )
        };
        if budget == 0 {
            return PickerFrame {
                title,
                query,
                rows: Vec::new(),
                hint,
                selected_row: None,
                total_rows: 0,
                scroll: 0,
            };
        }
        if self.entries.is_empty() || self.visible.is_empty() {
            let typing = self.typing_hint();
            let message = match &typing {
                Some(hint) => hint,
                None if self.entries.is_empty() => &presentation.empty_configured,
                None => &presentation.empty_filtered,
            };
            let row = clip_styled_line(
                &picker_line(vec![Span::new(
                    sanitize_text(message),
                    Token::from(presentation.tokens.empty),
                )]),
                width,
            );
            return PickerFrame {
                title,
                query,
                rows: vec![row],
                hint,
                selected_row: None,
                total_rows: 1,
                scroll: 0,
            };
        }

        struct ModelGroup<'a> {
            provider: &'a str,
            account_label: &'a str,
            entries: Vec<(usize, &'a ModelEntry)>,
        }

        // Keep group order and membership without allocating owned group keys.
        // Empty account labels intentionally share a group with no account.
        let mut groups = Vec::<ModelGroup<'_>>::new();
        for (visible_index, entry) in self.visible_entries().into_iter().enumerate() {
            let provider = entry.provider.as_str();
            let account_label = entry.account_label.as_deref().unwrap_or("");
            if let Some(group) = groups
                .iter_mut()
                .find(|group| group.provider == provider && group.account_label == account_label)
            {
                group.entries.push((visible_index, entry));
            } else {
                groups.push(ModelGroup {
                    provider,
                    account_label,
                    entries: vec![(visible_index, entry)],
                });
            }
        }
        let terms: Vec<String> = self
            .query
            .split_whitespace()
            .map(|term| term.to_lowercase())
            .collect();
        let highlight_attrs = Attributes {
            bold: true,
            underline: true,
            ..Attributes::default()
        };
        let mut group_rows = Vec::with_capacity(groups.len());
        let mut total_rows = 0;
        let mut selected_row = None;
        for group in &groups {
            let entries = &group.entries;
            let header_row = total_rows;
            total_rows += 1;
            if let Some(position) = entries
                .iter()
                .position(|(visible_index, _)| *visible_index == self.selected_index())
            {
                selected_row = Some(header_row + 1 + position);
            }
            total_rows += entries.len();
            group_rows.push(header_row);
        }
        let scroll = match selected_row {
            Some(selected) if total_rows > budget => {
                selected.saturating_sub(budget / 2).min(total_rows - budget)
            }
            _ => 0,
        };
        let end = scroll + budget.min(total_rows - scroll);
        let mut rows = Vec::with_capacity(end - scroll);
        for (group, header_row) in groups.iter().zip(group_rows) {
            let entries = &group.entries;
            if (scroll..end).contains(&header_row) {
                let first = entries[0].1;
                let mut header_spans = vec![
                    Span::new("▸ ", Token::from(presentation.tokens.group)),
                    Span::new(
                        sanitize_text(&first.provider),
                        Token::from(presentation.tokens.provider),
                    ),
                ];
                if let Some(account) = &first.account_label {
                    header_spans.push(Span::new(
                        " · ",
                        Token::from(presentation.tokens.connection),
                    ));
                    header_spans.push(Span::new(
                        sanitize_text(account),
                        Token::from(presentation.tokens.account),
                    ));
                }
                let header_spans = highlight_spans(
                    header_spans,
                    &terms,
                    presentation.tokens.highlight,
                    highlight_attrs,
                );
                rows.push(clip_styled_line(&picker_line(header_spans), width));
            }
            for (offset, (visible_index, entry)) in entries.iter().enumerate() {
                let row_index = header_row + 1 + offset;
                if !(scroll..end).contains(&row_index) {
                    continue;
                }
                let selected = *visible_index == self.selected_index();
                let marker = if selected {
                    &presentation.marker_selected
                } else {
                    &presentation.marker_unselected
                };
                let marker_token = if selected {
                    presentation.tokens.marker_selected
                } else {
                    presentation.tokens.marker_unselected
                };
                let mut spans = vec![
                    Span::new(
                        format!("{} ", sanitize_text(marker)),
                        Token::from(marker_token),
                    ),
                    Span::new(
                        sanitize_text(&entry.key.model),
                        Token::from(presentation.tokens.name(selected, entry.available)),
                    ),
                    Span::new(" — ", Token::from(presentation.tokens.connection)),
                    Span::new(
                        sanitize_text(&entry.provider),
                        Token::from(presentation.tokens.provider),
                    ),
                ];
                if let Some(account) = &entry.account_label {
                    spans.push(Span::new(
                        " · ",
                        Token::from(presentation.tokens.connection),
                    ));
                    spans.push(Span::new(
                        sanitize_text(account),
                        Token::from(presentation.tokens.account),
                    ));
                }
                if entry.key.connection != entry.provider {
                    spans.push(Span::new(
                        " · ",
                        Token::from(presentation.tokens.connection),
                    ));
                    spans.push(Span::new(
                        sanitize_text(&entry.key.connection),
                        Token::from(presentation.tokens.connection),
                    ));
                }
                if entry.available {
                    spans.push(Span::new(
                        " [available]",
                        Token::from(presentation.tokens.state),
                    ));
                }
                if self.current_model.as_ref() == Some(&entry.key) {
                    spans.push(Span::new(
                        format!(" {} current", sanitize_text(&presentation.marker_current)),
                        Token::from(presentation.tokens.badge_current),
                    ));
                }
                if self.default_model.as_ref() == Some(&entry.key) {
                    spans.push(Span::new(
                        format!(" {} default", sanitize_text(&presentation.marker_default)),
                        Token::from(presentation.tokens.badge_default),
                    ));
                }
                if !entry.available {
                    spans.push(Span::new(
                        format!(
                            " {} unavailable",
                            sanitize_text(&presentation.marker_unavailable)
                        ),
                        Token::from(presentation.tokens.badge_unavailable),
                    ));
                }
                let spans = highlight_spans(
                    spans,
                    &terms,
                    presentation.tokens.highlight,
                    highlight_attrs,
                );
                rows.push(clip_styled_line(&picker_line(spans), width));
            }
        }
        PickerFrame {
            title,
            query,
            rows,
            hint,
            selected_row: selected_row.map(|row| row.saturating_sub(scroll)),
            total_rows,
            scroll,
        }
    }
}

pub(super) fn truncate_tail(text: &str, width: usize) -> String {
    let mut kept: Vec<char> = Vec::new();
    let mut used = 0usize;
    for ch in text.chars().rev() {
        use unicode_width::UnicodeWidthChar as _;
        let w = if ch.is_control() {
            1
        } else {
            ch.width().unwrap_or(0)
        };
        if w > 0 && used + w > width {
            break;
        }
        used += w;
        kept.push(ch);
    }
    kept.into_iter().rev().collect()
}

/// Structured masked-secret frame. It renders only bullets and the prompt
/// supplied by Rust; the secret value never enters a callback or styled span.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MaskedPromptFrame {
    pub lines: Vec<StyledLine>,
    pub cursor: Option<(usize, usize)>,
}

pub fn masked_prompt_frame(
    prompt: &MaskedPrompt,
    width: usize,
    height: usize,
) -> MaskedPromptFrame {
    let width = width.max(1);
    let raw_prefix = format!("{}: ", sanitize_text(prompt.prompt()));
    let prefix = super::composer::truncate_width(&raw_prefix, width.saturating_sub(1));
    let prefix_width = super::styled::display_width(&prefix);
    let bullet_budget = width.saturating_sub(prefix_width + 1);
    let bullets = "•".repeat(prompt.mask_len().min(bullet_budget));
    let bullets_width = super::styled::display_width(&bullets);
    let column = (prefix_width + bullets_width).min(width.saturating_sub(1));
    let line = picker_line(vec![
        Span::new(prefix, Token::new(tokens::TEXT_SECONDARY)),
        Span::new(bullets, Token::new(tokens::TEXT_PRIMARY)),
        Span::new(" ", Token::new(tokens::COMPOSER_PROMPT))
            .with_attributes(Attributes::caret(Caret::Default)),
    ]);
    let mut lines = vec![line];
    if height > 1 {
        let hint = picker_line(vec![Span::new(
            "input hidden — Enter submit · Esc cancel",
            Token::new(tokens::TEXT_MUTED),
        )]);
        lines.push(clip_styled_line(&hint, width));
    }
    if lines.len() > height.max(1) {
        lines.truncate(height.max(1));
    }
    MaskedPromptFrame {
        lines,
        cursor: Some((0, column)),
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
            typed: Vec::new(),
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
    fn styled_frame_groups_rows_and_windows_before_rendering() {
        let mut first = entry("one", None, "first", true);
        first.provider = "alpha".to_string();
        let mut other = entry("two", None, "other", true);
        other.provider = "beta".to_string();
        let mut selected = entry("three", None, "selected", true);
        selected.provider = "alpha".to_string();
        let mut picker = ModelPicker::new(
            overview(vec![first, other, selected], None, None),
            String::new(),
        );
        picker.move_selection(2);

        let frame = picker.styled_frame(80, 5, &PickerPresentation::default());
        assert_eq!(frame.total_rows, 5);
        assert_eq!(frame.scroll, 1);
        assert_eq!(frame.selected_row, Some(1));
        assert_eq!(
            frame
                .rows
                .iter()
                .map(StyledLine::plain_text)
                .collect::<Vec<_>>(),
            [
                "  first — alpha · one [available]",
                "▌ selected — alpha · three [available]",
            ]
        );
    }

    #[test]
    fn styled_frame_constructs_only_the_viewport_rows() {
        let entries = (0..500)
            .map(|index| {
                entry(
                    "connection",
                    Some("account"),
                    &format!("model-{index}"),
                    true,
                )
            })
            .collect();
        let mut picker = ModelPicker::new(overview(entries, None, None), String::new());
        picker.select_last();
        let frame = picker.styled_frame(80, 5, &PickerPresentation::default());

        assert_eq!(frame.total_rows, 501);
        assert_eq!(frame.rows.len(), 2);
        assert_eq!(frame.selected_row, Some(1));
        assert!(frame.rows[1].plain_text().contains("model-499"));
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
