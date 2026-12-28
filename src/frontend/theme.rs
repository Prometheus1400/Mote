//! Semantic themes, inheritance and terminal color resolution (Phase 8B).
//!
//! Color quantization and the perceptual distance are adapted from OpenAI
//! Codex, pinned at revision 16dc7ef1e1e334790a685683969d64c4190d66e7:
//! - codex-rs/tui/src/color.rs (`perceptual_distance`, CIE76 Lab distance)
//! - codex-rs/tui/src/terminal_palette.rs (`best_color_for_color_level`,
//!   skipping the terminal-dependent first 16 xterm indices)
//! - codex-rs/tui/src/diff_render.rs (`quantize_rgb_to_ansi256`)
//!   Copyright OpenAI; Apache License 2.0; see third_party/codex/{LICENSE,NOTICE}.
//!   Changes for Mote: driven by an explicit [`ColorCapability`] instead of
//!   process-global terminal probing, adds a basic-ANSI nearest-color mapping
//!   and a no-color mode, and returns Mote's own [`Color`] type.

use anyhow::Context as _;
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::{Path, PathBuf};

use serde_json::Value;

use crate::terminal::frontend::styled::{Attributes, Color, Palette, ResolvedStyle, Token, tokens};

/// Named theme files shipped under `bundled/themes/` (owners `bundled.theme.*`).
pub const BUNDLED_THEME_NAMES: [&str; 14] = [
    "default-dark",
    "default-light",
    "terminal",
    "catppuccin-latte",
    "catppuccin-frappe",
    "catppuccin-macchiato",
    "catppuccin-mocha",
    "tokyo-night",
    "tokyo-night-storm",
    "tokyo-night-moon",
    "tokyo-night-day",
    "rose-pine-main",
    "rose-pine-moon",
    "rose-pine-dawn",
];
pub const DEFAULT_THEME: &str = "default-dark";
pub const PREFERENCE_FILE: &str = "theme.json";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ColorCapability {
    TrueColor,
    Ansi256,
    Ansi16,
    NoColor,
}

impl ColorCapability {
    /// Production terminal capability detection. Tests should inject a
    /// capability explicitly instead of reading process environment.
    pub fn from_env() -> ColorCapability {
        if std::env::var_os("NO_COLOR").is_some()
            || std::env::var("CLICOLOR").is_ok_and(|value| value == "0")
        {
            return ColorCapability::NoColor;
        }
        let term = std::env::var("TERM")
            .unwrap_or_default()
            .to_ascii_lowercase();
        if term == "dumb" {
            return ColorCapability::NoColor;
        }
        let color_term = std::env::var("COLORTERM")
            .unwrap_or_default()
            .to_ascii_lowercase();
        if color_term.contains("truecolor") || color_term.contains("24bit") {
            return ColorCapability::TrueColor;
        }
        if term.contains("truecolor") || term.contains("24bit") {
            return ColorCapability::TrueColor;
        }
        if term.contains("256color") {
            return ColorCapability::Ansi256;
        }
        ColorCapability::Ansi16
    }
}

/// Resolved palette for one theme at a specific terminal capability.
#[derive(Clone, Debug)]
pub struct ThemePalette {
    styles: HashMap<String, ResolvedStyle>,
}

impl ThemePalette {
    pub fn from_styles(
        styles: BTreeMap<String, ResolvedStyle>,
        capability: ColorCapability,
    ) -> ThemePalette {
        let styles = styles
            .into_iter()
            .map(|(token, mut style)| {
                if is_background_token(&token) && style.background == Color::Default {
                    style.background = style.foreground;
                    style.foreground = Color::Default;
                }
                (token, adapt_style(style, capability))
            })
            .collect();
        ThemePalette { styles }
    }

    pub fn empty() -> ThemePalette {
        ThemePalette {
            styles: HashMap::new(),
        }
    }
}

impl Palette for ThemePalette {
    fn resolve(&self, token: &Token) -> ResolvedStyle {
        self.styles
            .get(token.as_str())
            .or_else(|| match token.as_str() {
                tokens::MARKDOWN_INLINE_CODE => self.styles.get(tokens::MARKDOWN_CODE),
                tokens::MESSAGE_THINKING => self.styles.get(tokens::TEXT_MUTED),
                _ => None,
            })
            .copied()
            .unwrap_or_default()
    }
}

fn adapt_style(style: ResolvedStyle, capability: ColorCapability) -> ResolvedStyle {
    match capability {
        ColorCapability::TrueColor => style,
        ColorCapability::NoColor => ResolvedStyle {
            foreground: Color::Default,
            background: Color::Default,
            attributes: style.attributes,
        },
        ColorCapability::Ansi256 => ResolvedStyle {
            foreground: to_ansi256(style.foreground),
            background: to_ansi256(style.background),
            attributes: style.attributes,
        },
        ColorCapability::Ansi16 => ResolvedStyle {
            foreground: to_ansi16(style.foreground),
            background: to_ansi16(style.background),
            attributes: style.attributes,
        },
    }
}

fn to_ansi256(color: Color) -> Color {
    match color {
        Color::Default | Color::Indexed(_) => color,
        Color::Rgb(r, g, b) => Color::Indexed(nearest_xterm_index((r, g, b))),
    }
}

fn to_ansi16(color: Color) -> Color {
    match color {
        Color::Default => Color::Default,
        Color::Indexed(index) if index < 16 => Color::Indexed(index),
        Color::Indexed(index) => Color::Indexed(nearest_ansi16_index(xterm_fixed_color(index))),
        Color::Rgb(r, g, b) => Color::Indexed(nearest_ansi16_index((r, g, b))),
    }
}

const ANSI16: [(u8, u8, u8); 16] = [
    (0, 0, 0),
    (128, 0, 0),
    (0, 128, 0),
    (128, 128, 0),
    (0, 0, 128),
    (128, 0, 128),
    (0, 128, 128),
    (192, 192, 192),
    (128, 128, 128),
    (255, 0, 0),
    (0, 255, 0),
    (255, 255, 0),
    (0, 0, 255),
    (255, 0, 255),
    (0, 255, 255),
    (255, 255, 255),
];

fn nearest_ansi16_index(target: (u8, u8, u8)) -> u8 {
    ANSI16
        .iter()
        .enumerate()
        .min_by(|(_, a), (_, b)| {
            perceptual_distance(**a, target).total_cmp(&perceptual_distance(**b, target))
        })
        .map(|(index, _)| index as u8)
        .unwrap_or(0)
}

/// The fixed xterm palette entries 16..=255. Entries 0..15 depend on the
/// user's terminal configuration and are intentionally skipped.
fn xterm_fixed_color(index: u8) -> (u8, u8, u8) {
    debug_assert!(index >= 16);
    if index >= 232 {
        let level = 8 + 10 * (index as u16 - 232) as u8;
        (level, level, level)
    } else {
        const LEVELS: [u8; 6] = [0, 95, 135, 175, 215, 255];
        let n = index as usize - 16;
        (LEVELS[n / 36], LEVELS[(n / 6) % 6], LEVELS[n % 6])
    }
}

fn nearest_xterm_index(target: (u8, u8, u8)) -> u8 {
    (16u8..=255)
        .min_by(|a, b| {
            perceptual_distance(xterm_fixed_color(*a), target)
                .total_cmp(&perceptual_distance(xterm_fixed_color(*b), target))
        })
        .unwrap_or(16)
}

/// CIE76 distance in CIE Lab space (D65 white).
fn perceptual_distance(a: (u8, u8, u8), b: (u8, u8, u8)) -> f32 {
    fn srgb_to_linear(c: u8) -> f32 {
        let c = c as f32 / 255.0;
        if c <= 0.04045 {
            c / 12.92
        } else {
            ((c + 0.055) / 1.055).powf(2.4)
        }
    }
    fn rgb_to_xyz(r: u8, g: u8, b: u8) -> (f32, f32, f32) {
        let r = srgb_to_linear(r);
        let g = srgb_to_linear(g);
        let b = srgb_to_linear(b);
        (
            r * 0.4124 + g * 0.3576 + b * 0.1805,
            r * 0.2126 + g * 0.7152 + b * 0.0722,
            r * 0.0193 + g * 0.1192 + b * 0.9505,
        )
    }
    fn xyz_to_lab(x: f32, y: f32, z: f32) -> (f32, f32, f32) {
        let xr = x / 0.95047;
        let yr = y;
        let zr = z / 1.08883;
        fn f(t: f32) -> f32 {
            if t > 0.008856 {
                t.powf(1.0 / 3.0)
            } else {
                7.787 * t + 16.0 / 116.0
            }
        }
        let (fx, fy, fz) = (f(xr), f(yr), f(zr));
        (116.0 * fy - 16.0, 500.0 * (fx - fy), 200.0 * (fy - fz))
    }
    let (x1, y1, z1) = rgb_to_xyz(a.0, a.1, a.2);
    let (x2, y2, z2) = rgb_to_xyz(b.0, b.1, b.2);
    let (l1, a1, b1) = xyz_to_lab(x1, y1, z1);
    let (l2, a2, b2) = xyz_to_lab(x2, y2, z2);
    let (dl, da, db) = (l1 - l2, a1 - a2, b1 - b2);
    (dl * dl + da * da + db * db).sqrt()
}

/// A registry of structured theme definitions with resolution diagnostics.
#[derive(Clone, Debug)]
pub struct ThemeCatalog {
    definitions: BTreeMap<String, Value>,
    diagnostics: Vec<String>,
}

impl ThemeCatalog {
    pub fn new(definitions: BTreeMap<String, Value>) -> ThemeCatalog {
        ThemeCatalog {
            definitions,
            diagnostics: Vec::new(),
        }
    }

    pub fn names(&self) -> Vec<String> {
        self.definitions.keys().cloned().collect()
    }

    pub fn contains(&self, name: &str) -> bool {
        self.definitions.contains_key(name)
    }

    pub fn diagnostics(&self) -> &[String] {
        &self.diagnostics
    }

    pub fn take_diagnostics(&mut self) -> Vec<String> {
        std::mem::take(&mut self.diagnostics)
    }

    fn diagnose(&mut self, message: String) {
        if !self.diagnostics.contains(&message) {
            self.diagnostics.push(message);
        }
    }

    /// Resolve inheritance and parse every color into semantic token styles.
    pub fn resolve(&mut self, name: &str) -> anyhow::Result<BTreeMap<String, ResolvedStyle>> {
        let mut stack = Vec::new();
        self.resolve_inner(name, &mut stack)
    }

    fn resolve_inner(
        &mut self,
        name: &str,
        stack: &mut Vec<String>,
    ) -> anyhow::Result<BTreeMap<String, ResolvedStyle>> {
        if stack.iter().any(|item| item == name) {
            let mut chain = stack.clone();
            chain.push(name.to_string());
            anyhow::bail!("theme inheritance cycle: {}", chain.join(" -> "));
        }
        if stack.len() > 64 {
            anyhow::bail!("theme '{name}' inheritance is too deep");
        }
        let Some(definition) = self.definitions.get(name).cloned() else {
            anyhow::bail!("theme '{name}' is not registered");
        };
        let Some(object) = definition.as_object() else {
            anyhow::bail!("theme '{name}' definition must be a table");
        };
        stack.push(name.to_string());
        let mut styles = match object.get("extends") {
            None => BTreeMap::new(),
            Some(Value::String(parent)) => self.resolve_inner(parent, stack)?,
            Some(_) => {
                stack.pop();
                anyhow::bail!("theme '{name}' extends must be a string");
            }
        };
        if let Some(colors) = object.get("colors") {
            let Some(colors) = colors.as_object() else {
                stack.pop();
                anyhow::bail!("theme '{name}' colors must be a table");
            };
            for (token, value) in colors {
                match parse_color_spec(value) {
                    Ok(style) => {
                        styles.insert(token.clone(), style);
                    }
                    Err(error) => {
                        self.diagnose(format!("theme '{name}' ignored token '{token}': {error:#}"));
                    }
                }
            }
        }
        stack.pop();
        Ok(styles)
    }
}

fn parse_color_spec(value: &Value) -> anyhow::Result<ResolvedStyle> {
    match value {
        Value::String(spec) => Ok(ResolvedStyle {
            foreground: parse_color(spec)?,
            background: Color::Default,
            attributes: Attributes::NONE,
        }),
        Value::Object(object) => {
            let mut style = ResolvedStyle::default();
            for (key, value) in object {
                match key.as_str() {
                    "color" | "fg" | "foreground" => {
                        style.foreground =
                            parse_color(value.as_str().context("color must be a string")?)?;
                    }
                    "bg" | "background" => {
                        style.background =
                            parse_color(value.as_str().context("background must be a string")?)?;
                    }
                    "bold" | "dim" | "italic" | "underline" => {
                        let enabled = value.as_bool().context("attribute must be boolean")?;
                        match key.as_str() {
                            "bold" => style.attributes.bold = enabled,
                            "dim" => style.attributes.dim = enabled,
                            "italic" => style.attributes.italic = enabled,
                            "underline" => style.attributes.underline = enabled,
                            _ => {}
                        }
                    }
                    other => anyhow::bail!("unknown color field '{other}'"),
                }
            }
            Ok(style)
        }
        _ => Err(anyhow::anyhow!("color must be a string or table")),
    }
}

/// Parse `#rgb`, `#rrggbb`, `default`/`reset`, the 16 ANSI names, or a
/// numeric ANSI-256 index for compatibility.
pub fn parse_color(spec: &str) -> anyhow::Result<Color> {
    let raw = spec.trim();
    let lower = raw.to_ascii_lowercase();
    match lower.as_str() {
        "default" | "reset" | "none" => return Ok(Color::Default),
        _ => {}
    }
    if let Some(hex) = lower.strip_prefix('#') {
        if hex.len() == 3 {
            let values = hex
                .chars()
                .map(|c| c.to_digit(16).map(|v| (v * 17) as u8))
                .collect::<Option<Vec<_>>>()
                .with_context(|| format!("invalid hex color '{spec}'"))?;
            return Ok(Color::Rgb(values[0], values[1], values[2]));
        }
        if hex.len() == 6 {
            let r = u8::from_str_radix(&hex[0..2], 16)
                .map_err(|_| anyhow::anyhow!("invalid hex color '{spec}'"))?;
            let g = u8::from_str_radix(&hex[2..4], 16)
                .map_err(|_| anyhow::anyhow!("invalid hex color '{spec}'"))?;
            let b = u8::from_str_radix(&hex[4..6], 16)
                .map_err(|_| anyhow::anyhow!("invalid hex color '{spec}'"))?;
            return Ok(Color::Rgb(r, g, b));
        }
        anyhow::bail!("invalid hex color '{spec}'");
    }
    if let Ok(index) = lower.parse::<u8>() {
        return Ok(Color::Indexed(index));
    }
    let normalized = lower.replace('_', "-");
    let index = match normalized.as_str() {
        "black" => 0,
        "red" => 1,
        "green" => 2,
        "yellow" => 3,
        "blue" => 4,
        "magenta" | "purple" => 5,
        "cyan" => 6,
        "white" => 7,
        "bright-black" | "gray" | "grey" => 8,
        "bright-red" => 9,
        "bright-green" => 10,
        "bright-yellow" => 11,
        "bright-blue" => 12,
        "bright-magenta" => 13,
        "bright-cyan" => 14,
        "bright-white" => 15,
        _ => anyhow::bail!("unknown color '{spec}'"),
    };
    Ok(Color::Indexed(index))
}

/// Preference path under an explicitly supplied settings root.
pub fn preference_path(settings_root: &Path) -> PathBuf {
    settings_root.join(PREFERENCE_FILE)
}

/// Load the saved `/theme` selection. Malformed files return the diagnostic
/// and are left untouched; tests always pass an explicit directory.
pub fn load_preference(settings_root: &Path) -> (Option<String>, Option<String>) {
    let path = preference_path(settings_root);
    let text = match std::fs::read_to_string(&path) {
        Ok(text) => text,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return (None, None),
        Err(error) => {
            return (
                None,
                Some(format!("theme preference '{}': {error}", path.display())),
            );
        }
    };
    match serde_json::from_str::<Value>(&text) {
        Ok(Value::Object(object)) => match object.get("theme") {
            Some(Value::String(name)) if !name.trim().is_empty() => (Some(name.clone()), None),
            _ => (
                None,
                Some(format!(
                    "theme preference '{}' has no valid theme name",
                    path.display()
                )),
            ),
        },
        Ok(Value::String(name)) if !name.trim().is_empty() => (Some(name.clone()), None),
        Ok(_) => (
            None,
            Some(format!(
                "theme preference '{}' is malformed",
                path.display()
            )),
        ),
        Err(error) => (
            None,
            Some(format!(
                "theme preference '{}' is malformed: {error}",
                path.display()
            )),
        ),
    }
}

/// Atomically persist the selected theme under the explicit settings root.
pub fn save_preference(settings_root: &Path, name: &str) -> anyhow::Result<()> {
    std::fs::create_dir_all(settings_root)
        .with_context(|| format!("create '{}'", settings_root.display()))?;
    let path = preference_path(settings_root);
    let temporary = settings_root.join(format!(".{PREFERENCE_FILE}.tmp.{}", std::process::id()));
    let body = serde_json::json!({ "theme": name }).to_string() + "\n";
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create(true).truncate(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut file = options
        .open(&temporary)
        .with_context(|| format!("write '{}'", temporary.display()))?;
    std::io::Write::write_all(&mut file, body.as_bytes())
        .with_context(|| format!("write '{}'", temporary.display()))?;
    file.sync_all()
        .with_context(|| format!("write '{}'", temporary.display()))?;
    drop(file);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&temporary, std::fs::Permissions::from_mode(0o600))
            .with_context(|| format!("write '{}'", temporary.display()))?;
    }
    std::fs::rename(&temporary, &path).map_err(|error| {
        let _ = std::fs::remove_file(&temporary);
        anyhow::Error::new(error).context(format!("replace '{}'", path.display()))
    })
}

/// One resolved startup selection with diagnostics and full catalog access
/// for `/theme`.
#[derive(Clone, Debug)]
pub struct ThemeSession {
    catalog: ThemeCatalog,
    active: String,
    palette: ThemePalette,
    capability: ColorCapability,
    diagnostics: Vec<String>,
}

impl ThemeSession {
    /// Saved explicit selection wins over the init.lua choice, then
    /// `default-dark`. Invalid choices diagnose and fall back in that order.
    pub fn load(
        definitions: BTreeMap<String, Value>,
        saved: Option<String>,
        init_selection: Option<String>,
        capability: ColorCapability,
    ) -> ThemeSession {
        let mut catalog = ThemeCatalog::new(definitions);
        let mut diagnostics = Vec::new();
        let mut candidates = Vec::new();
        if let Some(saved) = saved {
            candidates.push((saved, "saved selection"));
        }
        if let Some(init) = init_selection {
            candidates.push((init, "init.lua selection"));
        }
        candidates.push((DEFAULT_THEME.to_string(), "default theme"));

        let mut chosen = None;
        for (candidate, source) in candidates {
            match catalog.resolve(&candidate) {
                Ok(styles) => {
                    let palette = ThemePalette::from_styles(styles, capability);
                    chosen = Some((candidate, palette));
                    break;
                }
                Err(error) => diagnostics.push(format!(
                    "theme from {source} '{candidate}': {error:#}; falling back"
                )),
            }
        }
        let (active, palette) = chosen.unwrap_or_else(|| {
            diagnostics.push("no usable theme definition; using terminal defaults".to_string());
            (DEFAULT_THEME.to_string(), ThemePalette::empty())
        });
        diagnostics.extend(catalog.take_diagnostics());
        ThemeSession {
            catalog,
            active,
            palette,
            capability,
            diagnostics,
        }
    }

    pub fn active(&self) -> &str {
        &self.active
    }

    pub fn palette(&self) -> &ThemePalette {
        &self.palette
    }

    pub fn capability(&self) -> ColorCapability {
        self.capability
    }

    pub fn names(&self) -> Vec<String> {
        self.catalog.names()
    }

    pub fn diagnostics(&self) -> &[String] {
        &self.diagnostics
    }

    pub fn take_diagnostics(&mut self) -> Vec<String> {
        std::mem::take(&mut self.diagnostics)
    }

    /// Resolve and switch the live palette without persisting. On failure
    /// leave the active theme untouched and return the diagnostic.
    pub fn preview(&mut self, name: &str) -> anyhow::Result<()> {
        let styles = self
            .catalog
            .resolve(name)
            .with_context(|| format!("theme '{name}'"))?;
        self.diagnostics.extend(self.catalog.take_diagnostics());
        self.palette = ThemePalette::from_styles(styles, self.capability);
        self.active = name.to_string();
        Ok(())
    }

    /// Restore a previously active theme name (used by picker cancel).
    pub fn restore(&mut self, name: &str) -> anyhow::Result<()> {
        self.preview(name)
    }
}

/// Filterable list for the interactive `/theme` picker.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ThemePicker {
    names: Vec<String>,
    query: String,
    selected: usize,
    highlighted: String,
}

impl ThemePicker {
    pub fn new(names: Vec<String>, current: &str) -> ThemePicker {
        let names: Vec<String> = names
            .into_iter()
            .collect::<BTreeSet<_>>()
            .into_iter()
            .collect();
        let selected = names.iter().position(|name| name == current).unwrap_or(0);
        let highlighted = names.get(selected).cloned().unwrap_or_default();
        ThemePicker {
            names,
            query: String::new(),
            selected,
            highlighted,
        }
    }

    pub fn names(&self) -> &[String] {
        &self.names
    }

    pub fn query(&self) -> &str {
        &self.query
    }

    pub fn query_mut(&mut self) -> &mut String {
        &mut self.query
    }

    /// Recompute the highlighted position after a query edit. Keep the
    /// highlighted theme when it still matches; otherwise highlight the first
    /// match so typing a complete theme name selects that theme.
    pub fn refilter(&mut self) {
        let visible = self.visible_indices();
        if visible.is_empty() {
            self.selected = 0;
            self.highlighted.clear();
            return;
        }
        self.selected = visible
            .iter()
            .position(|index| self.names[*index] == self.highlighted)
            .unwrap_or(0);
        self.highlighted = self.names[visible[self.selected]].clone();
    }

    fn sync_highlight(&mut self) {
        self.highlighted = self.selected_name().map(str::to_string).unwrap_or_default();
    }

    fn visible_indices(&self) -> Vec<usize> {
        let needle = self.query.to_ascii_lowercase();
        self.names
            .iter()
            .enumerate()
            .filter(|(_, name)| needle.is_empty() || name.to_ascii_lowercase().contains(&needle))
            .map(|(index, _)| index)
            .collect()
    }

    pub fn visible(&self) -> Vec<(&str, bool)> {
        let visible = self.visible_indices();
        let selected_visible = self.selected;
        visible
            .into_iter()
            .enumerate()
            .map(|(position, index)| (self.names[index].as_str(), position == selected_visible))
            .collect()
    }

    /// A bounded slice of the filtered theme list containing the selected
    /// entry. Both plain and styled picker renderers use this so a short
    /// terminal never cuts the highlighted option off.
    pub fn visible_window(&self, budget: usize) -> Vec<(&str, bool)> {
        let visible = self.visible_indices();
        if budget == 0 || visible.is_empty() {
            return Vec::new();
        }
        let selected = self.selected.min(visible.len() - 1);
        let start = if selected < budget {
            0
        } else {
            selected + 1 - budget
        };
        let end = (start + budget).min(visible.len());
        visible[start..end]
            .iter()
            .enumerate()
            .map(|(offset, index)| (self.names[*index].as_str(), start + offset == selected))
            .collect()
    }

    pub fn selected_name(&self) -> Option<&str> {
        let visible = self.visible_indices();
        visible
            .get(self.selected)
            .and_then(|index| self.names.get(*index))
            .map(String::as_str)
    }

    pub fn move_selection(&mut self, delta: isize) {
        let len = self.visible_indices().len();
        if len == 0 {
            self.selected = 0;
            self.highlighted.clear();
            return;
        }
        let next = self.selected as isize + delta;
        self.selected = next.clamp(0, len as isize - 1) as usize;
        self.sync_highlight();
    }

    pub fn select_first(&mut self) {
        self.selected = 0;
        self.sync_highlight();
    }

    pub fn select_last(&mut self) {
        self.selected = self.visible_indices().len().saturating_sub(1);
        self.sync_highlight();
    }
}

/// All semantic tokens expected from a complete bundled theme.
pub const SEMANTIC_TOKENS: [&str; 38] = [
    tokens::TEXT_PRIMARY,
    tokens::TEXT_SECONDARY,
    tokens::TEXT_MUTED,
    tokens::ACCENT,
    tokens::SUCCESS,
    tokens::WARNING,
    tokens::ERROR,
    tokens::COMPOSER_BORDER,
    tokens::COMPOSER_PROMPT,
    tokens::COMPOSER_PLACEHOLDER,
    tokens::MESSAGE_USER,
    tokens::MESSAGE_ASSISTANT,
    tokens::MESSAGE_THINKING,
    tokens::TOOL_NAME,
    tokens::TOOL_ARGUMENT,
    tokens::TOOL_RUNNING,
    tokens::TOOL_SUCCESS,
    tokens::TOOL_ERROR,
    tokens::TOOL_READ,
    tokens::TOOL_SHELL,
    tokens::TOOL_EDIT,
    tokens::TOOL_WRITE,
    tokens::TOOL_CODEMODE,
    tokens::DIFF_ADDED,
    tokens::DIFF_REMOVED,
    tokens::DIFF_ADDED_BACKGROUND,
    tokens::DIFF_REMOVED_BACKGROUND,
    tokens::DIFF_ADDED_EMPHASIS,
    tokens::DIFF_REMOVED_EMPHASIS,
    tokens::MARKDOWN_HEADING,
    tokens::MARKDOWN_LINK,
    tokens::MARKDOWN_CODE,
    tokens::MARKDOWN_INLINE_CODE,
    tokens::SYNTAX_KEYWORD,
    tokens::SYNTAX_STRING,
    tokens::SYNTAX_COMMENT,
    tokens::SYNTAX_FUNCTION,
    tokens::SYNTAX_TYPE,
];

/// Whether a token names a background role rather than a foreground role.
pub fn is_background_token(token: &str) -> bool {
    token.ends_with("Background")
        || token.ends_with(".background")
        || token.ends_with("Emphasis")
        || token.ends_with(".emphasis")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn xterm_fixed_colors_match_cube_and_gray_ramp() {
        assert_eq!(xterm_fixed_color(16), (0, 0, 0));
        assert_eq!(xterm_fixed_color(255), (238, 238, 238));
        assert_eq!(xterm_fixed_color(232), (8, 8, 8));
    }

    #[test]
    fn parses_hex_and_ansi_names() {
        assert_eq!(parse_color("#abc").unwrap(), Color::Rgb(170, 187, 204));
        assert_eq!(parse_color("#89b4fa").unwrap(), Color::Rgb(137, 180, 250));
        assert_eq!(parse_color("bright-black").unwrap(), Color::Indexed(8));
        assert_eq!(parse_color("default").unwrap(), Color::Default);
    }
}
