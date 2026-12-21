//! Highlight attributes, default colors and cursor modes from Neovim's UI protocol.

use nvim_rs::Value;
use serde::Serialize;

/// An RGB color as `0xRRGGBB`.
pub type Rgb = u32;

/// Default foreground / background / special colors (`default_colors_set`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(rename_all = "camelCase")]
pub struct DefaultColors {
    pub foreground: Option<Rgb>,
    pub background: Option<Rgb>,
    pub special: Option<Rgb>,
}

/// RGB highlight attributes of one highlight id (`hl_attr_define`). Unset colors
/// fall back to the default colors.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(rename_all = "camelCase")]
#[allow(clippy::struct_excessive_bools)] // Mirrors Neovim's attribute flags.
pub struct HlAttrs {
    #[serde(skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(optional))]
    pub foreground: Option<Rgb>,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(optional))]
    pub background: Option<Rgb>,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(optional))]
    pub special: Option<Rgb>,
    #[serde(skip_serializing_if = "is_false")]
    #[cfg_attr(feature = "ts", ts(as = "Option<bool>", optional))]
    pub reverse: bool,
    #[serde(skip_serializing_if = "is_false")]
    #[cfg_attr(feature = "ts", ts(as = "Option<bool>", optional))]
    pub bold: bool,
    #[serde(skip_serializing_if = "is_false")]
    #[cfg_attr(feature = "ts", ts(as = "Option<bool>", optional))]
    pub italic: bool,
    #[serde(skip_serializing_if = "is_false")]
    #[cfg_attr(feature = "ts", ts(as = "Option<bool>", optional))]
    pub strikethrough: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(optional))]
    pub underline: Option<Underline>,
}

#[allow(clippy::trivially_copy_pass_by_ref)] // Signature required by serde.
fn is_false(b: &bool) -> bool {
    !*b
}

/// Underline style; when several are set, the first in this order wins.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(rename_all = "camelCase")]
pub enum Underline {
    Line,
    Curl,
    Double,
    Dotted,
    Dashed,
}

fn color(v: &Value) -> Option<Rgb> {
    v.as_i64()
        .filter(|c| *c >= 0)
        .and_then(|c| Rgb::try_from(c).ok())
}

fn map_entries(v: &Value) -> impl Iterator<Item = (&str, &Value)> {
    v.as_map()
        .into_iter()
        .flatten()
        .filter_map(|(k, v)| Some((k.as_str()?, v)))
}

impl DefaultColors {
    /// From the first three arguments of `default_colors_set`; `-1` means unset.
    #[must_use]
    pub fn from_values(fg: &Value, bg: &Value, sp: &Value) -> Self {
        Self {
            foreground: color(fg),
            background: color(bg),
            special: color(sp),
        }
    }
}

impl HlAttrs {
    /// Parses the `rgb_attr` map of `hl_attr_define`; unknown keys are ignored.
    #[must_use]
    pub fn from_map(v: &Value) -> Self {
        let mut attrs = Self::default();
        let mut underlines = Vec::new();
        for (key, value) in map_entries(v) {
            let flag = value.as_bool().unwrap_or(false);
            match key {
                "foreground" => attrs.foreground = color(value),
                "background" => attrs.background = color(value),
                "special" => attrs.special = color(value),
                "reverse" => attrs.reverse = flag,
                "bold" => attrs.bold = flag,
                "italic" => attrs.italic = flag,
                "strikethrough" => attrs.strikethrough = flag,
                "underline" if flag => underlines.push(Underline::Line),
                "undercurl" if flag => underlines.push(Underline::Curl),
                "underdouble" if flag => underlines.push(Underline::Double),
                "underdotted" if flag => underlines.push(Underline::Dotted),
                "underdashed" if flag => underlines.push(Underline::Dashed),
                _ => {}
            }
        }
        attrs.underline = [
            Underline::Line,
            Underline::Curl,
            Underline::Double,
            Underline::Dotted,
            Underline::Dashed,
        ]
        .into_iter()
        .find(|u| underlines.contains(u));
        attrs
    }
}

/// Cursor shape of a mode.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(rename_all = "camelCase")]
pub enum CursorShape {
    #[default]
    Block,
    Horizontal,
    Vertical,
}

/// Cursor blink timing of a mode (`guicursor` `blinkwait` / `blinkon` / `blinkoff`),
/// in milliseconds. Only present when all three are non-zero.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(rename_all = "camelCase")]
pub struct CursorBlink {
    /// Delay before the cursor starts blinking.
    pub wait: u32,
    /// How long the cursor is shown.
    pub on: u32,
    /// How long the cursor is hidden.
    pub off: u32,
}

impl CursorBlink {
    /// The timing if all three values are set and non-zero; otherwise the mode
    /// does not blink (like Neovim's other GUIs).
    #[must_use]
    pub fn from_parts(wait: Option<u32>, on: Option<u32>, off: Option<u32>) -> Option<Self> {
        match (wait?, on?, off?) {
            (0, _, _) | (_, 0, _) | (_, _, 0) => None,
            (wait, on, off) => Some(Self { wait, on, off }),
        }
    }
}

/// One entry of `mode_info_set`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ModeInfo {
    pub name: String,
    pub shape: CursorShape,
    /// Size of horizontal/vertical cursors in percent of the cell.
    pub cell_percentage: u8,
    /// Highlight id for the cursor; 0 means "invert the cell".
    pub attr_id: u64,
    /// Blink timing; `None` means the cursor does not blink in this mode.
    pub blink: Option<CursorBlink>,
}

fn millis(v: &Value) -> Option<u32> {
    v.as_u64().map(|n| u32::try_from(n).unwrap_or(u32::MAX))
}

impl ModeInfo {
    /// Parses one mode map of `mode_info_set`.
    #[must_use]
    pub fn from_map(v: &Value) -> Self {
        let mut mode = Self {
            cell_percentage: 100,
            ..Self::default()
        };
        let (mut wait, mut on, mut off) = (None, None, None);
        for (key, value) in map_entries(v) {
            match key {
                "name" => value
                    .as_str()
                    .unwrap_or_default()
                    .clone_into(&mut mode.name),
                "cursor_shape" => {
                    mode.shape = match value.as_str() {
                        Some("horizontal") => CursorShape::Horizontal,
                        Some("vertical") => CursorShape::Vertical,
                        _ => CursorShape::Block,
                    };
                }
                "cell_percentage" => {
                    mode.cell_percentage = value
                        .as_u64()
                        .and_then(|p| u8::try_from(p.min(100)).ok())
                        .unwrap_or(100);
                }
                "attr_id" => mode.attr_id = value.as_u64().unwrap_or(0),
                "blinkwait" => wait = millis(value),
                "blinkon" => on = millis(value),
                "blinkoff" => off = millis(value),
                _ => {}
            }
        }
        mode.blink = CursorBlink::from_parts(wait, on, off);
        mode
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn map(pairs: Vec<(&str, Value)>) -> Value {
        Value::Map(pairs.into_iter().map(|(k, v)| (k.into(), v)).collect())
    }

    #[test]
    fn default_colors_treat_negative_as_unset() {
        let colors = DefaultColors::from_values(&0x00ff_ffff.into(), &(-1).into(), &Value::Nil);
        assert_eq!(
            colors,
            DefaultColors {
                foreground: Some(0x00ff_ffff),
                background: None,
                special: None,
            }
        );
    }

    #[test]
    fn hl_attrs_parse_colors_flags_and_first_underline() {
        let attrs = HlAttrs::from_map(&map(vec![
            ("foreground", 0x0011_2233.into()),
            ("background", 0x0044_5566.into()),
            ("special", 0x00ff_0000.into()),
            ("reverse", true.into()),
            ("bold", true.into()),
            ("italic", true.into()),
            ("strikethrough", true.into()),
            ("undercurl", true.into()),
            ("underline", true.into()),
            ("underdashed", false.into()),
            ("url", "https://example.com".into()),
        ]));
        assert_eq!(
            attrs,
            HlAttrs {
                foreground: Some(0x0011_2233),
                background: Some(0x0044_5566),
                special: Some(0x00ff_0000),
                reverse: true,
                bold: true,
                italic: true,
                strikethrough: true,
                underline: Some(Underline::Line),
            }
        );
    }

    #[test]
    fn each_underline_style_is_recognised() {
        for (key, style) in [
            ("undercurl", Underline::Curl),
            ("underdouble", Underline::Double),
            ("underdotted", Underline::Dotted),
            ("underdashed", Underline::Dashed),
        ] {
            let attrs = HlAttrs::from_map(&map(vec![(key, true.into())]));
            assert_eq!(attrs.underline, Some(style), "{key}");
        }
    }

    #[test]
    fn empty_or_invalid_maps_give_defaults() {
        assert_eq!(HlAttrs::from_map(&map(vec![])), HlAttrs::default());
        assert_eq!(HlAttrs::from_map(&Value::from(3)), HlAttrs::default());
    }

    #[test]
    fn hl_attrs_serialize_compactly() {
        let attrs = HlAttrs {
            foreground: Some(1),
            bold: true,
            underline: Some(Underline::Curl),
            ..HlAttrs::default()
        };
        let json = serde_json::to_value(&attrs).unwrap();
        assert_eq!(
            json,
            serde_json::json!({"foreground": 1, "bold": true, "underline": "curl"})
        );
    }

    #[test]
    fn mode_info_parses_shape_percentage_and_attr() {
        let mode = ModeInfo::from_map(&map(vec![
            ("name", "insert".into()),
            ("cursor_shape", "vertical".into()),
            ("cell_percentage", 25.into()),
            ("attr_id", 7.into()),
            ("blinkon", 400.into()),
        ]));
        assert_eq!(
            mode,
            ModeInfo {
                name: "insert".into(),
                shape: CursorShape::Vertical,
                cell_percentage: 25,
                attr_id: 7,
                blink: None,
            }
        );
        let horizontal = ModeInfo::from_map(&map(vec![
            ("cursor_shape", "horizontal".into()),
            ("cell_percentage", 250.into()),
        ]));
        assert_eq!(horizontal.shape, CursorShape::Horizontal);
        assert_eq!(horizontal.cell_percentage, 100);
        let default = ModeInfo::from_map(&map(vec![("cursor_shape", "other".into())]));
        assert_eq!(default.shape, CursorShape::Block);
        assert_eq!(default.cell_percentage, 100);
    }

    #[test]
    fn mode_info_parses_blink_timing() {
        let mode = ModeInfo::from_map(&map(vec![
            ("blinkwait", 700.into()),
            ("blinkon", 250.into()),
            ("blinkoff", 400.into()),
        ]));
        assert_eq!(
            mode.blink,
            Some(CursorBlink {
                wait: 700,
                on: 250,
                off: 400
            })
        );
        let json = serde_json::to_value(mode.blink).unwrap();
        assert_eq!(
            json,
            serde_json::json!({"wait": 700, "on": 250, "off": 400})
        );
    }

    #[test]
    fn mode_without_full_blink_timing_does_not_blink() {
        for pairs in [
            vec![("blinkwait", 700), ("blinkon", 250)],
            vec![("blinkwait", 0), ("blinkon", 250), ("blinkoff", 400)],
            vec![("blinkwait", 700), ("blinkon", 0), ("blinkoff", 400)],
            vec![("blinkwait", 700), ("blinkon", 250), ("blinkoff", 0)],
        ] {
            let mode = ModeInfo::from_map(&map(pairs
                .iter()
                .map(|&(k, v)| (k, Value::from(v)))
                .collect()));
            assert_eq!(mode.blink, None, "{pairs:?}");
        }
        let invalid = ModeInfo::from_map(&map(vec![
            ("blinkwait", "x".into()),
            ("blinkon", 1.into()),
            ("blinkoff", 1.into()),
        ]));
        assert_eq!(invalid.blink, None);
    }
}

/// Font settings derived from the `guifont` and `linespace` options.
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(rename_all = "camelCase")]
pub struct FontSettings {
    /// Font families in preference order; empty means "use the app default".
    pub families: Vec<String>,
    /// Size in points (`:h<size>`), if given.
    pub size: Option<f64>,
    /// Extra pixels between lines (`linespace`).
    pub linespace: i64,
}

/// Parses a `guifont` value such as `JetBrains Mono,Noto Color Emoji:h13:b`.
/// Families are comma-separated; `_` and `\ ` stand for spaces (Vim convention).
/// Of the `:` options only `h<size>` is used; the others are ignored.
#[must_use]
pub fn parse_guifont(raw: &str) -> (Vec<String>, Option<f64>) {
    let mut parts = raw.split(':');
    let families = parts
        .next()
        .unwrap_or_default()
        .split(',')
        .map(|f| f.replace("\\ ", " ").replace('_', " ").trim().to_owned())
        .filter(|f| !f.is_empty())
        .collect();
    let size = parts
        .filter_map(|opt| opt.strip_prefix('h'))
        .filter_map(|n| n.parse::<f64>().ok())
        .rfind(|n| n.is_finite() && *n > 0.0);
    (families, size)
}

#[cfg(test)]
mod font_tests {
    use super::*;

    #[test]
    fn parses_families_and_size() {
        assert_eq!(
            parse_guifont("JetBrains Mono,Noto Color Emoji:h13.5:b"),
            (
                vec!["JetBrains Mono".to_owned(), "Noto Color Emoji".to_owned()],
                Some(13.5)
            )
        );
    }

    #[test]
    fn handles_vim_space_escapes_and_blanks() {
        assert_eq!(
            parse_guifont("Fira_Code, ,Source\\ Code\\ Pro"),
            (
                vec!["Fira Code".to_owned(), "Source Code Pro".to_owned()],
                None
            )
        );
        assert_eq!(parse_guifont(""), (vec![], None));
    }

    #[test]
    fn ignores_invalid_sizes() {
        assert_eq!(parse_guifont("Mono:hx:h0:h-3").1, None);
        assert_eq!(parse_guifont("Mono:h12:h14").1, Some(14.0));
    }
}
