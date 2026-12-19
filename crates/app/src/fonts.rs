//! Finds installed fonts with Nerd Font icons, to use as fallbacks in the editor.
//!
//! The webview does not fall back to arbitrary system fonts for Private Use Area
//! code points (where Nerd Font icons live), unlike terminals or Neovide. So we
//! look for such fonts ourselves and the frontend appends them to its font list.

use std::collections::BTreeMap;

/// Icon sets we probe for, each by one representative code point.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
#[allow(clippy::struct_excessive_bools)] // One flag per icon set.
pub struct Coverage {
    /// Font Awesome (`nf-fa-terminal`, U+F120).
    pub font_awesome: bool,
    /// Devicons (`nf-dev-rust`, U+E7A8).
    pub devicons: bool,
    /// Material Design, Nerd Fonts v3 range (`nf-md-ab_testing`, U+F0001).
    pub material: bool,
}

impl Coverage {
    const PROBES: [char; 3] = ['\u{f120}', '\u{e7a8}', '\u{f0001}'];

    fn from_probes(has: impl Fn(char) -> bool) -> Self {
        let [fa, dev, md] = Self::PROBES.map(has);
        Self {
            font_awesome: fa,
            devicons: dev,
            material: md,
        }
    }

    fn count(self) -> usize {
        [self.font_awesome, self.devicons, self.material]
            .into_iter()
            .filter(|b| *b)
            .count()
    }

    fn any(self) -> bool {
        self.count() > 0
    }

    fn covers(self, other: Self) -> bool {
        (!other.font_awesome || self.font_awesome)
            && (!other.devicons || self.devicons)
            && (!other.material || self.material)
    }

    fn union(self, other: Self) -> Self {
        Self {
            font_awesome: self.font_awesome || other.font_awesome,
            devicons: self.devicons || other.devicons,
            material: self.material || other.material,
        }
    }
}

/// What we know about one installed font family.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FamilyCoverage {
    pub family: String,
    pub monospaced: bool,
    pub coverage: Coverage,
}

/// Most fallback families returned.
const MAX_FALLBACKS: usize = 3;

/// Ranking key: more icon sets, width-locked "Nerd Font Mono" variants (icons fit
/// one cell), monospaced, symbols-only fonts; ties broken by name.
fn rank(c: &FamilyCoverage) -> (std::cmp::Reverse<usize>, bool, bool, bool, String) {
    let name = c.family.to_lowercase();
    (
        std::cmp::Reverse(c.coverage.count()),
        !name.contains("nerd font mono"),
        !c.monospaced,
        !name.contains("symbols"),
        c.family.clone(),
    )
}

/// Picks the fallback families: the best-ranked family, plus the best family for
/// each icon set it lacks. Deterministic for a given input.
#[must_use]
pub fn choose_fallbacks(candidates: &[FamilyCoverage]) -> Vec<String> {
    let mut ranked: Vec<&FamilyCoverage> = candidates.iter().filter(|c| c.coverage.any()).collect();
    ranked.sort_by_key(|c| rank(c));
    let mut chosen: Vec<String> = Vec::new();
    let mut covered = Coverage::default();
    for candidate in ranked {
        if chosen.len() >= MAX_FALLBACKS {
            break;
        }
        if covered.covers(candidate.coverage) {
            continue;
        }
        covered = covered.union(candidate.coverage);
        chosen.push(candidate.family.clone());
    }
    chosen
}

/// Scans the system fonts (one face per family) and reports icon coverage.
#[must_use]
pub fn scan_system_fonts() -> Vec<FamilyCoverage> {
    let mut db = fontdb::Database::new();
    db.load_system_fonts();
    let mut families: BTreeMap<String, FamilyCoverage> = BTreeMap::new();
    for face in db.faces() {
        let Some((family, _)) = face.families.first() else {
            continue;
        };
        if families.contains_key(family) {
            continue;
        }
        let coverage = db
            .with_face_data(face.id, |data, index| {
                ttf_parser::Face::parse(data, index).map_or(Coverage::default(), |f| {
                    Coverage::from_probes(|ch| f.glyph_index(ch).is_some())
                })
            })
            .unwrap_or_default();
        families.insert(
            family.clone(),
            FamilyCoverage {
                family: family.clone(),
                monospaced: face.monospaced,
                coverage,
            },
        );
    }
    families.into_values().collect()
}

/// Installed font families to use as icon fallbacks (may be empty).
#[must_use]
pub fn detect_icon_fallbacks() -> Vec<String> {
    let started = std::time::Instant::now();
    let fallbacks = choose_fallbacks(&scan_system_fonts());
    tracing::info!(?fallbacks, elapsed = ?started.elapsed(), "icon font fallbacks detected");
    fallbacks
}

/// Detects the fallbacks once (in the background) and caches them.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct IconFonts(tokio::sync::OnceCell<Vec<String>>);

impl IconFonts {
    /// Fallbacks that are already known (no detection).
    #[must_use]
    pub fn known(fallbacks: Vec<String>) -> Self {
        Self(tokio::sync::OnceCell::new_with(Some(fallbacks)))
    }

    /// Whether a font with Nerd Font icons is installed (detecting first if needed).
    pub async fn nerd_font(&self) -> bool {
        !self.get_or_detect(detect_icon_fallbacks).await.is_empty()
    }

    /// The cached fallbacks, running `detect` on a blocking thread the first time.
    pub async fn get_or_detect<F>(&self, detect: F) -> Vec<String>
    where
        F: FnOnce() -> Vec<String> + Send + 'static,
    {
        self.0
            .get_or_init(|| async move {
                tokio::task::spawn_blocking(detect)
                    .await
                    .unwrap_or_else(|err| {
                        tracing::warn!("icon font detection failed: {err}");
                        Vec::new()
                    })
            })
            .await
            .clone()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `sets` lists the covered icon sets: `f` Font Awesome, `d` devicons, `m` Material.
    fn fam(name: &str, mono: bool, sets: &str) -> FamilyCoverage {
        FamilyCoverage {
            family: name.into(),
            monospaced: mono,
            coverage: Coverage {
                font_awesome: sets.contains('f'),
                devicons: sets.contains('d'),
                material: sets.contains('m'),
            },
        }
    }

    #[test]
    fn prefers_complete_width_locked_nerd_fonts() {
        let candidates = [
            fam("DejaVu Sans Mono", true, ""),
            fam("FiraCode Nerd Font", false, "fdm"),
            fam("FiraCode Nerd Font Mono", true, "fdm"),
            fam("Font Awesome 6 Free", false, "f"),
        ];
        assert_eq!(choose_fallbacks(&candidates), ["FiraCode Nerd Font Mono"]);
    }

    #[test]
    fn combines_partial_fonts_to_cover_all_sets() {
        let candidates = [
            fam("Old Nerd Font Mono", true, "fd"),
            fam("Material Icons", false, "m"),
            fam("Font Awesome", false, "f"),
        ];
        assert_eq!(
            choose_fallbacks(&candidates),
            ["Old Nerd Font Mono", "Material Icons"]
        );
    }

    #[test]
    fn ranks_symbols_fonts_and_names_deterministically() {
        let candidates = [
            fam("B Nerd Font Mono", true, "fdm"),
            fam("Symbols Nerd Font Mono", true, "fdm"),
            fam("A Nerd Font Mono", true, "fdm"),
        ];
        assert_eq!(choose_fallbacks(&candidates), ["Symbols Nerd Font Mono"]);
        let ties = [
            fam("B Nerd Font Mono", true, "fdm"),
            fam("A Nerd Font Mono", true, "fdm"),
        ];
        assert_eq!(choose_fallbacks(&ties), ["A Nerd Font Mono"]);
    }

    #[test]
    fn caps_the_number_of_fallbacks() {
        let candidates = [
            fam("FA", false, "f"),
            fam("DEV", false, "d"),
            fam("MD", false, "m"),
        ];
        assert_eq!(choose_fallbacks(&candidates).len(), 3);
        assert_eq!(choose_fallbacks(&[]), Vec::<String>::new());
        assert_eq!(
            choose_fallbacks(&[fam("Plain", true, "")]),
            Vec::<String>::new()
        );
    }

    #[test]
    fn coverage_from_probes() {
        let coverage = Coverage::from_probes(|ch| ch == '\u{f120}' || ch == '\u{f0001}');
        assert_eq!(
            coverage,
            Coverage {
                font_awesome: true,
                devicons: false,
                material: true,
            }
        );
    }

    #[test]
    fn scanning_the_system_works() {
        // Content depends on the machine; it must not fail and must be consistent.
        let families = scan_system_fonts();
        let fallbacks = detect_icon_fallbacks();
        for fallback in &fallbacks {
            assert!(families.iter().any(|f| &f.family == fallback), "{fallback}");
        }
    }

    #[tokio::test]
    async fn detection_runs_once_and_is_cached() {
        let fonts = IconFonts::default();
        let first = fonts
            .get_or_detect(|| vec!["X Nerd Font Mono".into()])
            .await;
        let second = fonts.get_or_detect(|| vec!["other".into()]).await;
        assert_eq!(first, ["X Nerd Font Mono"]);
        assert_eq!(second, first);
    }

    #[tokio::test]
    async fn known_fallbacks_tell_whether_a_nerd_font_is_installed() {
        assert!(
            IconFonts::known(vec!["X Nerd Font Mono".into()])
                .nerd_font()
                .await
        );
        assert!(!IconFonts::known(Vec::new()).nerd_font().await);
    }

    #[tokio::test]
    async fn a_panicking_detection_yields_no_fallbacks() {
        let fonts = IconFonts::default();
        let result = fonts.get_or_detect(|| panic!("boom")).await;
        assert_eq!(result, Vec::<String>::new());
    }
}
