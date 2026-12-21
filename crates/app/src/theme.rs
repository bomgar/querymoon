//! The app's theme: tokens (CSS colors) derived from Neovim highlight groups, with
//! user overrides from `config.toml` `[theme]`.

use serde::Serialize;
use std::collections::{BTreeMap, HashMap};

/// Theme tokens, as named in `[theme]` (the frontend uses `--color-<token>` with
/// `_` written as `-`).
pub const TOKENS: &[&str] = &[
    "bg",
    "surface",
    "fg",
    "muted",
    "border",
    "accent",
    "selection",
    "error",
    "warning_fg",
    "warning_bg",
    "menu",
    "menu_selection",
    "search_bg",
    "search_fg",
    "search_current_bg",
    "search_current_fg",
];

/// Tauri event carrying the current [`Theme`].
pub const THEME_EVENT: &str = "theme";

/// Light or dark.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(rename_all = "lowercase")]
pub enum Scheme {
    Light,
    #[default]
    Dark,
}

/// Colors of a highlight group (24-bit RGB), already resolved by the plugin
/// (links followed, `reverse` applied).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Highlight {
    pub fg: Option<u32>,
    pub bg: Option<u32>,
}

/// What the plugin reports about the colorscheme.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct NvimColors {
    pub scheme: Scheme,
    pub groups: HashMap<String, Highlight>,
}

/// The theme handed to the frontend: `None` tokens keep the stylesheet's defaults.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(rename_all = "camelCase")]
pub struct Theme {
    /// `None` until Neovim reported (the OS preference applies until then).
    pub scheme: Option<Scheme>,
    pub tokens: BTreeMap<String, String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Rgb(u8, u8, u8);

impl Rgb {
    fn from_u32(c: u32) -> Self {
        let [_, r, g, b] = c.to_be_bytes();
        Self(r, g, b)
    }

    /// `self` moved towards `other` by `amount` (0 = self, 1 = other).
    fn mix(self, other: Self, amount: f32) -> Self {
        let channel = |a: u8, b: u8| {
            let value = f32::from(a) + (f32::from(b) - f32::from(a)) * amount;
            // In 0..=255 by construction.
            #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
            let rounded = value.round().clamp(0.0, 255.0) as u8;
            rounded
        };
        Self(
            channel(self.0, other.0),
            channel(self.1, other.1),
            channel(self.2, other.2),
        )
    }

    fn hex(self) -> String {
        format!("#{:02x}{:02x}{:02x}", self.0, self.1, self.2)
    }
}

/// Tokens derived from the colorscheme; colors a scheme does not define are mixed
/// from its foreground and background.
#[must_use]
pub fn derive(colors: &NvimColors) -> Theme {
    let group = |name: &str| colors.groups.get(name).copied().unwrap_or_default();
    let (text_default, background_default) = match colors.scheme {
        Scheme::Dark => (Rgb(0xe0, 0xe0, 0xe0), Rgb(0x1c, 0x1c, 0x1c)),
        Scheme::Light => (Rgb(0x1c, 0x1c, 0x1c), Rgb(0xfa, 0xfa, 0xfa)),
    };
    let fg = group("Normal").fg.map_or(text_default, Rgb::from_u32);
    let surface = group("Normal").bg.map_or(background_default, Rgb::from_u32);
    let fg_of = |name: &str| group(name).fg.map(Rgb::from_u32);
    let bg_of = |name: &str| group(name).bg.map(Rgb::from_u32);
    let bg = bg_of("NormalFloat")
        .filter(|&b| b != surface)
        .unwrap_or_else(|| surface.mix(fg, 0.05));
    let selection = bg_of("Visual")
        .or_else(|| bg_of("CursorLine"))
        .unwrap_or_else(|| surface.mix(fg, 0.15));
    let warning = fg_of("DiagnosticWarn").unwrap_or(Rgb(0xd9, 0xa4, 0x41));
    let accent = fg_of("Title").unwrap_or_else(|| surface.mix(fg, 0.7));
    let tokens = [
        ("bg", bg),
        ("surface", surface),
        ("fg", fg),
        (
            "muted",
            fg_of("Comment").unwrap_or_else(|| surface.mix(fg, 0.5)),
        ),
        (
            "border",
            fg_of("WinSeparator").unwrap_or_else(|| surface.mix(fg, 0.2)),
        ),
        ("accent", accent),
        ("selection", selection),
        (
            "error",
            fg_of("DiagnosticError").unwrap_or(Rgb(0xe0, 0x5a, 0x5a)),
        ),
        ("warning_fg", warning),
        ("warning_bg", surface.mix(warning, 0.18)),
        ("menu", bg_of("Pmenu").unwrap_or(bg)),
        ("menu_selection", bg_of("PmenuSel").unwrap_or(selection)),
        // Search matches look like Neovim's (`Search`).
        (
            "search_bg",
            bg_of("Search").unwrap_or_else(|| surface.mix(accent, 0.35)),
        ),
        ("search_fg", fg_of("Search").unwrap_or(fg)),
        // The current match (the selected row), like `CurSearch` (older
        // schemes: `IncSearch`).
        (
            "search_current_bg",
            bg_of("CurSearch")
                .or_else(|| bg_of("IncSearch"))
                .unwrap_or_else(|| surface.mix(accent, 0.6)),
        ),
        (
            "search_current_fg",
            fg_of("CurSearch")
                .or_else(|| fg_of("IncSearch"))
                .unwrap_or(fg),
        ),
    ];
    Theme {
        scheme: Some(colors.scheme),
        tokens: tokens
            .into_iter()
            .map(|(name, color)| (name.to_owned(), color.hex()))
            .collect(),
    }
}

/// `theme` with the user's overrides on top.
#[must_use]
pub fn with_overrides(mut theme: Theme, overrides: &BTreeMap<String, String>) -> Theme {
    for (token, color) in overrides {
        theme.tokens.insert(token.clone(), color.clone());
    }
    theme
}

/// The current theme: the user's overrides, on top of the last colorscheme Neovim
/// reported.
pub struct ThemeState {
    overrides: BTreeMap<String, String>,
    current: std::sync::Mutex<Theme>,
}

impl ThemeState {
    #[must_use]
    pub fn new(overrides: BTreeMap<String, String>) -> Self {
        let current = with_overrides(Theme::default(), &overrides);
        Self {
            overrides,
            current: std::sync::Mutex::new(current),
        }
    }

    /// Takes a reported colorscheme; returns the resulting theme.
    pub fn update(&self, colors: &NvimColors) -> Theme {
        let theme = with_overrides(derive(colors), &self.overrides);
        *self
            .current
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = theme.clone();
        theme
    }

    #[must_use]
    pub fn current(&self) -> Theme {
        self.current
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }
}

/// Checks `[theme]` overrides: known tokens, `#rgb` or `#rrggbb` colors.
///
/// # Errors
///
/// Describes the first invalid entry.
pub fn validate(overrides: &BTreeMap<String, String>) -> Result<(), String> {
    for (token, color) in overrides {
        if !TOKENS.contains(&token.as_str()) {
            return Err(format!(
                "[theme] has an unknown token `{token}` (known: {})",
                TOKENS.join(", ")
            ));
        }
        let hex = color.strip_prefix('#').unwrap_or_default();
        if !matches!(hex.len(), 3 | 6) || !hex.chars().all(|c| c.is_ascii_hexdigit()) {
            return Err(format!(
                "[theme] {token} = \"{color}\" is not a color like \"#c4a7e7\""
            ));
        }
    }
    Ok(())
}

#[cfg(test)]
#[allow(clippy::unreadable_literal)] // Colors read as #rrggbb.
mod tests {
    use super::*;

    fn colors(scheme: Scheme, groups: &[(&str, Option<u32>, Option<u32>)]) -> NvimColors {
        NvimColors {
            scheme,
            groups: groups
                .iter()
                .map(|&(name, fg, bg)| (name.to_owned(), Highlight { fg, bg }))
                .collect(),
        }
    }

    #[test]
    fn takes_colors_from_highlight_groups() {
        let theme = derive(&colors(
            Scheme::Dark,
            &[
                ("Normal", Some(0xe0def4), Some(0x191724)),
                ("NormalFloat", None, Some(0x1f1d2e)),
                ("Comment", Some(0x6e6a86), None),
                ("WinSeparator", Some(0x26233a), None),
                ("Title", Some(0xc4a7e7), None),
                ("Visual", None, Some(0x403d52)),
                ("Pmenu", None, Some(0x1f1d2e)),
                ("PmenuSel", None, Some(0x26233a)),
                ("DiagnosticError", Some(0xeb6f92), None),
                ("DiagnosticWarn", Some(0xf6c177), None),
                ("Search", Some(0x191724), Some(0xf6c177)),
                ("CurSearch", Some(0x191724), Some(0xebbcba)),
            ],
        ));
        assert_eq!(theme.scheme, Some(Scheme::Dark));
        let token = |t: &str| theme.tokens[t].as_str();
        assert_eq!(token("fg"), "#e0def4");
        assert_eq!(token("surface"), "#191724");
        assert_eq!(token("bg"), "#1f1d2e");
        assert_eq!(token("muted"), "#6e6a86");
        assert_eq!(token("border"), "#26233a");
        assert_eq!(token("accent"), "#c4a7e7");
        assert_eq!(token("selection"), "#403d52");
        assert_eq!(token("menu"), "#1f1d2e");
        assert_eq!(token("menu_selection"), "#26233a");
        assert_eq!(token("search_bg"), "#f6c177");
        assert_eq!(token("search_fg"), "#191724");
        assert_eq!(token("search_current_bg"), "#ebbcba");
        assert_eq!(token("search_current_fg"), "#191724");
        assert_eq!(token("error"), "#eb6f92");
        assert_eq!(token("warning_fg"), "#f6c177");
        assert_eq!(theme.tokens.len(), TOKENS.len());
        assert!(TOKENS.iter().all(|t| theme.tokens.contains_key(*t)));
    }

    #[test]
    fn mixes_what_a_scheme_leaves_out() {
        let theme = derive(&colors(
            Scheme::Light,
            &[("Normal", Some(0x000000), Some(0xffffff))],
        ));
        assert_eq!(theme.scheme, Some(Scheme::Light));
        let token = |t: &str| theme.tokens[t].as_str();
        // NormalFloat missing: the background is slightly towards the text color.
        assert_eq!(token("bg"), "#f2f2f2");
        assert_eq!(token("muted"), "#808080");
        assert_eq!(token("selection"), "#d9d9d9");
        assert_eq!(token("menu"), token("bg"));
        assert_eq!(token("menu_selection"), token("selection"));
        assert_eq!(token("search_fg"), "#000000");
        assert_ne!(token("search_bg"), token("surface"));
        assert_ne!(token("search_current_bg"), token("search_bg"));
        assert_eq!(token("search_current_fg"), "#000000");
        // Without even Normal, defaults per light/dark.
        let empty = derive(&colors(Scheme::Dark, &[]));
        assert_eq!(empty.tokens["surface"], "#1c1c1c");
        assert_eq!(empty.tokens["fg"], "#e0e0e0");
        // A float with the editor's own background counts as missing.
        let same = derive(&colors(
            Scheme::Dark,
            &[
                ("Normal", Some(0xffffff), Some(0x000000)),
                ("NormalFloat", None, Some(0x000000)),
            ],
        ));
        assert_eq!(same.tokens["bg"], "#0d0d0d");
        // Cursor line stands in for a missing Visual background, IncSearch for
        // a missing CurSearch.
        let cursor = derive(&colors(
            Scheme::Dark,
            &[
                ("CursorLine", None, Some(0x123456)),
                ("IncSearch", Some(0x111111), Some(0x654321)),
            ],
        ));
        assert_eq!(cursor.tokens["selection"], "#123456");
        assert_eq!(cursor.tokens["search_current_bg"], "#654321");
        assert_eq!(cursor.tokens["search_current_fg"], "#111111");
    }

    #[test]
    fn state_keeps_overrides_across_colorschemes() {
        let overrides: BTreeMap<String, String> =
            [("accent".to_owned(), "#abcdef".to_owned())].into();
        let state = ThemeState::new(overrides);
        assert_eq!(state.current().scheme, None);
        assert_eq!(state.current().tokens["accent"], "#abcdef");
        let theme = state.update(&colors(
            Scheme::Light,
            &[("Normal", Some(0), Some(0xffffff))],
        ));
        assert_eq!(theme.tokens["accent"], "#abcdef");
        assert_eq!(theme.tokens["surface"], "#ffffff");
        assert_eq!(state.current(), theme);
    }

    #[test]
    fn overrides_win_and_are_validated() {
        let base = derive(&colors(Scheme::Dark, &[("Title", Some(0x111111), None)]));
        let overrides: BTreeMap<String, String> =
            [("accent".to_owned(), "#abcdef".to_owned())].into();
        assert_eq!(validate(&overrides), Ok(()));
        let theme = with_overrides(base, &overrides);
        assert_eq!(theme.tokens["accent"], "#abcdef");
        // Before Neovim reported, overrides alone.
        let early = with_overrides(Theme::default(), &overrides);
        assert_eq!((early.scheme, early.tokens.len()), (None, 1));
        let short: BTreeMap<String, String> = [("fg".to_owned(), "#fff".to_owned())].into();
        assert_eq!(validate(&short), Ok(()));
        let unknown: BTreeMap<String, String> = [("acent".to_owned(), "#fff".to_owned())].into();
        assert!(validate(&unknown).unwrap_err().contains("acent"));
        let bad: BTreeMap<String, String> = [("fg".to_owned(), "red".to_owned())].into();
        assert!(validate(&bad).unwrap_err().contains("not a color"));
        let json = serde_json::to_value(&theme).unwrap();
        assert_eq!(json["scheme"], "dark");
        assert_eq!(json["tokens"]["accent"], "#abcdef");
    }
}
