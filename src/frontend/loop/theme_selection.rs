//! Theme picker selection and preference rollback. The loop owns drawing
//! and decides when to rebuild the transcript for a confirmed palette.

use std::path::Path;

use crate::contracts::NoticeLevel;
use crate::terminal::frontend::theme::{ThemeSession, save_preference};

pub(super) struct Selection {
    /// The choice that survives a host reload, even without a settings root.
    confirmed: Option<String>,
    /// The palette to restore after previewing in the picker.
    before_picker: Option<String>,
}

#[derive(Default)]
pub(super) struct Change {
    pub(super) apply_palette: bool,
    pub(super) rebuild: bool,
    pub(super) notices: Vec<(NoticeLevel, String)>,
}

impl Change {
    fn error(message: String) -> Self {
        Self {
            notices: vec![(NoticeLevel::Error, message)],
            ..Self::default()
        }
    }
}

impl Selection {
    pub(super) fn new(confirmed: Option<String>) -> Self {
        Self {
            confirmed,
            before_picker: None,
        }
    }

    pub(super) fn confirmed(&self) -> Option<&str> {
        self.confirmed.as_deref()
    }

    pub(super) fn open(&mut self, theme: &ThemeSession) {
        self.before_picker = Some(theme.active().to_string());
    }

    fn previous(&mut self, theme: &ThemeSession) -> String {
        self.before_picker
            .take()
            .unwrap_or_else(|| theme.active().to_string())
    }

    pub(super) fn cancel(&mut self, theme: &mut ThemeSession) -> Change {
        let previous = self.previous(theme);
        let mut change = match theme.restore(&previous) {
            Ok(()) => Change::default(),
            Err(error) => Change::error(format!("{error:#}")),
        };
        change.apply_palette = true;
        change
    }

    pub(super) fn confirm(
        &mut self,
        theme: &mut ThemeSession,
        name: &str,
        settings_root: Option<&Path>,
    ) -> Change {
        let previous = self.previous(theme);
        if let Err(error) = theme.preview(name) {
            return Change::error(format!("{error:#}"));
        }
        if let Some(root) = settings_root
            && let Err(error) = save_preference(root, theme.active())
        {
            let mut change = Change::error(format!("{error:#}"));
            if let Err(error) = theme.restore(&previous) {
                change.notices.push((
                    NoticeLevel::Error,
                    format!("save failed; restore failed: {error:#}"),
                ));
            }
            change.apply_palette = true;
            return change;
        }

        self.confirmed = Some(theme.active().to_string());
        Change {
            apply_palette: true,
            rebuild: theme.active() != previous,
            ..Change::default()
        }
    }
}

pub(super) fn preview(theme: &mut ThemeSession, name: &str) -> Change {
    let result = theme.preview(name);
    let diagnostics = theme.take_diagnostics();
    match result {
        Ok(()) => Change {
            apply_palette: true,
            notices: if diagnostics.is_empty() {
                Vec::new()
            } else {
                vec![(NoticeLevel::Warning, diagnostics.join("; "))]
            },
            ..Change::default()
        },
        Err(error) => Change::error(if diagnostics.is_empty() {
            format!("{error:#}")
        } else {
            format!("{error:#}; {}", diagnostics.join("; "))
        }),
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use serde_json::json;

    use super::*;
    use crate::terminal::frontend::theme::{ColorCapability, DEFAULT_THEME};

    fn theme() -> ThemeSession {
        ThemeSession::load(
            BTreeMap::from([
                (
                    DEFAULT_THEME.to_string(),
                    json!({"colors": {"text": "#101010"}}),
                ),
                (
                    "preview".to_string(),
                    json!({"colors": {"text": "#ffffff"}}),
                ),
            ]),
            None,
            None,
            ColorCapability::TrueColor,
        )
    }

    #[test]
    fn preference_failure_restores_the_picker_entry_palette() {
        let mut theme = theme();
        let mut selection = Selection::new(Some(DEFAULT_THEME.to_string()));
        let dir = tempfile::tempdir().unwrap();
        let file_in_place_of_root = dir.path().join("not-a-directory");
        std::fs::write(&file_in_place_of_root, "").unwrap();

        selection.open(&theme);
        assert!(preview(&mut theme, "preview").apply_palette);
        assert_eq!(theme.active(), "preview");

        let change = selection.confirm(&mut theme, "preview", Some(&file_in_place_of_root));
        assert!(change.apply_palette);
        assert!(!change.rebuild);
        assert_eq!(change.notices.len(), 1);
        assert_eq!(change.notices[0].0, NoticeLevel::Error);
        assert_eq!(theme.active(), DEFAULT_THEME);
        assert_eq!(selection.confirmed(), Some(DEFAULT_THEME));
    }

    #[test]
    fn confirming_a_preview_compares_with_the_theme_before_the_picker() {
        let mut theme = theme();
        let mut selection = Selection::new(None);

        selection.open(&theme);
        assert!(preview(&mut theme, "preview").apply_palette);
        let change = selection.confirm(&mut theme, "preview", None);
        assert!(change.apply_palette);
        assert!(change.rebuild);
        assert!(change.notices.is_empty());
        assert_eq!(selection.confirmed(), Some("preview"));

        selection.open(&theme);
        assert!(!selection.confirm(&mut theme, "preview", None).rebuild);
    }
}
