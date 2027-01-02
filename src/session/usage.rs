//! How full the context is, and what a session has used. Both come from the
//! token counts providers send with their replies, which history keeps.
//! Nothing here estimates: without a count, the answer is "unknown".

use std::sync::Arc;

use crate::contracts::{Entry, HistoryView, Pos, Reply, ResultOf, SUMMARY_KIND};

/// Share of the window from which Mote says that the context is filling up.
pub const FILLING_PERCENT: u64 = 80;
/// Share of the window from which the footer suggests `/compact`.
pub const NEARLY_FULL_PERCENT: u64 = 90;

/// Where the window a route is budgeted against comes from.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum WindowSource {
    /// Someone said how big this model's context is.
    #[default]
    Stated,
    /// Mote's own budget for a built-in model: its size is not known, or Mote
    /// uses less than all of it. Mote compacts against the budget, so the share
    /// of it is real, but the model may hold more.
    Budget,
    /// A configured endpoint's model with no `context_window`. Its server may
    /// hold far less than Mote budgets, so there is no share to show.
    Unknown,
}

/// What is known about the size of the context.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum ContextUse {
    /// The conversation has no reply yet.
    #[default]
    Empty,
    /// The newest request and its reply, as their provider counted them.
    Counted {
        tokens: u64,
        /// The model that answered, when the reply says.
        model: Option<String>,
    },
    /// The provider sent no usable count with the newest reply.
    Uncounted,
    /// History was summarised after the newest reply, so its count describes
    /// a request that will not be sent again.
    Compacted,
}

impl ContextUse {
    /// What `entry` says about the context, if it says anything.
    pub fn after(entry: &Entry) -> Option<ContextUse> {
        match entry {
            Entry::Assistant(reply) => Some(ContextUse::from_reply(reply)),
            Entry::Extension(extension) if extension.kind == SUMMARY_KIND => {
                Some(ContextUse::Compacted)
            }
            _ => None,
        }
    }

    fn from_reply(reply: &Reply) -> ContextUse {
        match reply
            .usage
            .as_ref()
            .and_then(|usage| usage.context_tokens())
        {
            Some(tokens) => ContextUse::Counted {
                tokens,
                model: reply
                    .metadata
                    .as_ref()
                    .map(|metadata| metadata.model.clone()),
            },
            None => ContextUse::Uncounted,
        }
    }

    /// Read it from saved history, newest entry first. This normally ends in
    /// the first page, because a turn ends with a reply.
    pub async fn read(view: &Arc<dyn HistoryView>) -> ResultOf<ContextUse> {
        const PAGE: u64 = 16;
        let mut end = view.bound();
        while end > 0 {
            let start = end.saturating_sub(PAGE - 1).max(1);
            let records = view.read(start, end).await?;
            if let Some(found) = records
                .iter()
                .rev()
                .find_map(|record| ContextUse::after(&record.entry))
            {
                return Ok(found);
            }
            end = start - 1;
        }
        Ok(ContextUse::Empty)
    }

    pub fn tokens(&self) -> Option<u64> {
        match self {
            ContextUse::Counted { tokens, .. } => Some(*tokens),
            _ => None,
        }
    }

    /// Why a conversation with replies has no current number.
    pub fn unknown(&self) -> Option<&'static str> {
        match self {
            ContextUse::Uncounted => Some("uncounted"),
            ContextUse::Compacted => Some("compacted"),
            ContextUse::Empty | ContextUse::Counted { .. } => None,
        }
    }

    /// The `/session` line, for a model with a window of `window` tokens that
    /// is asked for as `model`.
    pub fn describe(
        &self,
        window: Option<u64>,
        source: WindowSource,
        model: Option<&str>,
    ) -> String {
        let of_window = window
            .map(|window| format!(" · {} window", short_count(window)))
            .unwrap_or_default();
        let mut text = match self {
            ContextUse::Empty => format!("no reply yet{of_window}"),
            ContextUse::Uncounted => {
                format!("unknown · the provider sent no token count with the last reply{of_window}")
            }
            ContextUse::Compacted => {
                format!("unknown until the next reply · history was compacted{of_window}")
            }
            ContextUse::Counted {
                tokens,
                model: counted_by,
            } => {
                let used = short_count(*tokens);
                let mut text =
                    match window.and_then(|window| Some((window, percent(*tokens, window)?))) {
                        Some((window, percent)) => {
                            format!("{used} of {} ({percent}%)", short_count(window))
                        }
                        None => format!("{used} · window unknown"),
                    };
                // Models split text into tokens differently, so say whose
                // count this is when it is not the model now asked.
                if let (Some(counted_by), Some(model)) = (counted_by, model)
                    && counted_by != model
                {
                    text.push_str(&format!(" · counted by {counted_by}"));
                }
                text
            }
        };
        if source == WindowSource::Budget && window.is_some() {
            text.push_str(" · Mote's budget, not the model's own window");
        }
        text
    }
}

/// Tokens of the replies in a session's history. Requests that are not part of
/// the conversation, such as summaries, failed attempts and those a plugin
/// makes, are not saved there and so are not counted.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct UsageTotals {
    pub input: u64,
    /// Part of `input` that the provider read from its cache.
    pub cached: u64,
    pub output: u64,
    pub replies: u64,
    /// Replies that came without a usable count.
    pub uncounted: u64,
}

impl UsageTotals {
    /// Add up the replies recorded after `after`.
    pub async fn read(view: &Arc<dyn HistoryView>, after: Pos) -> ResultOf<UsageTotals> {
        let mut totals = UsageTotals::default();
        let mut next = Some(after + 1).filter(|first| *first <= view.bound());
        while let Some(first) = next {
            let page = view.read_page(first, view.bound(), 64).await?;
            for record in &page.records {
                if let Entry::Assistant(reply) = &record.entry {
                    totals.add(reply);
                }
            }
            next = page.next.filter(|next| *next > first);
        }
        Ok(totals)
    }

    fn add(&mut self, reply: &Reply) {
        self.replies += 1;
        let Some(usage) = reply
            .usage
            .as_ref()
            .filter(|usage| usage.context_tokens().is_some())
        else {
            self.uncounted += 1;
            return;
        };
        self.input = self.input.saturating_add(usage.input_tokens.unwrap_or(0));
        self.cached = self.cached.saturating_add(usage.cached_tokens.unwrap_or(0));
        self.output = self.output.saturating_add(usage.output_tokens.unwrap_or(0));
    }

    /// `1.2M in (1M cached) · 48k out · 37 replies`
    pub fn describe(&self) -> String {
        let replies = match self.replies {
            0 => return "none yet".to_string(),
            1 => "1 reply".to_string(),
            count => format!("{count} replies"),
        };
        if self.uncounted == self.replies {
            return format!("unknown · {replies} without a count from the provider");
        }
        let mut text = format!("{} in", short_count(self.input));
        if self.cached > 0 {
            text.push_str(&format!(" ({} cached)", short_count(self.cached)));
        }
        text.push_str(&format!(" · {} out · {replies}", short_count(self.output)));
        if self.uncounted > 0 {
            text.push_str(&format!(", {} of them not counted", self.uncounted));
        }
        text
    }
}

/// `used` as a share of `window`, rounded down. Above 100 when it does not
/// fit.
pub fn percent(used: u64, window: u64) -> Option<u64> {
    (window > 0).then(|| used.saturating_mul(100) / window)
}

/// `950`, `84.2k` or `1.2M`, rounded down.
pub fn short_count(value: u64) -> String {
    let (unit, suffix) = match value {
        1_000_000.. => (1_000_000, "M"),
        1_000.. => (1_000, "k"),
        _ => return value.to_string(),
    };
    match value / (unit / 10) % 10 {
        0 => format!("{}{suffix}", value / unit),
        tenths => format!("{}.{tenths}{suffix}", value / unit),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::contracts::{ExtensionEntry, ProviderMetadata, Usage};

    fn reply(usage: Option<(u64, u64)>) -> Reply {
        Reply {
            thinking: String::new(),
            sources: Vec::new(),
            text: String::new(),
            effort: None,
            replay: None,
            calls: Vec::new(),
            usage: usage.map(|(input, output)| Usage {
                input_tokens: Some(input),
                output_tokens: Some(output),
                cached_tokens: Some(input / 2),
                ..Usage::default()
            }),
            metadata: Some(Box::new(ProviderMetadata {
                provider: "p".into(),
                model: "m".into(),
                connection: "c".into(),
                response_id: None,
            })),
        }
    }

    fn counted(tokens: u64) -> ContextUse {
        ContextUse::Counted {
            tokens,
            model: Some("m".into()),
        }
    }

    #[test]
    fn entries_say_what_they_know() {
        let after = |entry| ContextUse::after(&entry);
        assert_eq!(after(Entry::User("hi".into())), None);
        assert_eq!(
            after(Entry::Assistant(reply(Some((900, 100))))),
            Some(counted(1000))
        );
        // No count, and a count of nothing for the prompt, are both unknown.
        for unusable in [None, Some((0, 5))] {
            assert_eq!(
                after(Entry::Assistant(reply(unusable))),
                Some(ContextUse::Uncounted),
                "{unusable:?}"
            );
        }
        let extension = |kind: &str| {
            Entry::Extension(ExtensionEntry {
                owner: "any.manager".into(),
                kind: kind.into(),
                payload: serde_json::json!({}),
            })
        };
        assert_eq!(after(extension(SUMMARY_KIND)), Some(ContextUse::Compacted));
        assert_eq!(after(extension("fold")), None);
    }

    #[test]
    fn session_line_says_what_is_not_known() {
        let line = |used: ContextUse| used.describe(Some(200_000), WindowSource::Stated, Some("m"));
        assert_eq!(line(ContextUse::Empty), "no reply yet · 200k window");
        assert_eq!(line(counted(84_000)), "84k of 200k (42%)");
        assert_eq!(
            line(ContextUse::Compacted),
            "unknown until the next reply · history was compacted · 200k window"
        );
        assert_eq!(
            line(ContextUse::Uncounted),
            "unknown · the provider sent no token count with the last reply · 200k window"
        );
        assert_eq!(
            counted(84_000).describe(Some(64_000), WindowSource::Stated, Some("small")),
            "84k of 64k (131%) · counted by m"
        );
        assert_eq!(
            counted(84_000).describe(Some(100_000), WindowSource::Budget, Some("m")),
            "84k of 100k (84%) · Mote's budget, not the model's own window"
        );
        assert_eq!(
            counted(84_000).describe(None, WindowSource::Unknown, Some("m")),
            "84k · window unknown"
        );
    }

    #[test]
    fn totals_describe_what_was_counted() {
        let mut totals = UsageTotals::default();
        assert_eq!(totals.describe(), "none yet");
        totals.add(&reply(None));
        assert_eq!(
            totals.describe(),
            "unknown · 1 reply without a count from the provider"
        );
        totals.add(&reply(Some((84_000, 1_250))));
        assert_eq!(
            totals.describe(),
            "84k in (42k cached) · 1.2k out · 2 replies, 1 of them not counted"
        );
    }

    #[test]
    fn numbers_round_down() {
        assert_eq!(short_count(999), "999");
        assert_eq!(short_count(84_999), "84.9k");
        assert_eq!(short_count(2_000_000), "2M");
        assert_eq!(percent(69_999, 100_000), Some(69));
        assert_eq!(percent(210, 100), Some(210));
        assert_eq!(percent(1, 0), None);
    }
}
