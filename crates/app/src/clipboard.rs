//! Reading text to paste into the editor: the system clipboard, or on Linux the
//! primary selection (what middle click pastes).

use serde::Deserialize;

/// Where pasted text comes from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(rename_all = "lowercase")]
pub enum PasteSource {
    /// The system clipboard (Ctrl+Shift+V, Shift+Insert, Cmd+V).
    Clipboard,
    /// The primary selection (middle click). Linux only; elsewhere it is empty.
    Primary,
}

/// Reads the text of `source`. Empty when there is nothing to paste: an empty
/// clipboard, non-text contents, or no primary selection on this system.
///
/// On Wayland this uses the data-control protocol (the primary selection of
/// the X11 server is stale while a Wayland window has focus); compositors without it
/// fall back to X11.
///
/// Blocking: the selection's owner is asked, so run it off the main thread.
///
/// # Errors
///
/// The clipboard cannot be read.
pub fn read(source: PasteSource) -> Result<String, String> {
    let mut clipboard = arboard::Clipboard::new().map_err(|e| e.to_string())?;
    let text = match source {
        PasteSource::Clipboard => clipboard.get_text(),
        PasteSource::Primary => read_primary(&mut clipboard),
    };
    nothing_if_unavailable(text)
}

#[cfg(target_os = "linux")]
fn read_primary(clipboard: &mut arboard::Clipboard) -> Result<String, arboard::Error> {
    use arboard::{GetExtLinux, LinuxClipboardKind};
    clipboard
        .get()
        .clipboard(LinuxClipboardKind::Primary)
        .text()
}

#[cfg(not(target_os = "linux"))]
fn read_primary(_clipboard: &mut arboard::Clipboard) -> Result<String, arboard::Error> {
    Err(arboard::Error::ClipboardNotSupported)
}

/// Turns "no text there" into an empty paste; other failures stay errors.
fn nothing_if_unavailable(text: Result<String, arboard::Error>) -> Result<String, String> {
    match text {
        Ok(text) => Ok(text),
        Err(arboard::Error::ContentNotAvailable | arboard::Error::ClipboardNotSupported) => {
            Ok(String::new())
        }
        Err(err) => Err(err.to_string()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn source_deserializes_from_frontend() {
        let source: PasteSource = serde_json::from_str("\"clipboard\"").unwrap();
        assert_eq!(source, PasteSource::Clipboard);
        let source: PasteSource = serde_json::from_str("\"primary\"").unwrap();
        assert_eq!(source, PasteSource::Primary);
        assert!(serde_json::from_str::<PasteSource>("\"secondary\"").is_err());
    }

    #[test]
    fn missing_text_is_an_empty_paste_other_failures_are_errors() {
        assert_eq!(nothing_if_unavailable(Ok("x".into())), Ok("x".into()));
        assert_eq!(
            nothing_if_unavailable(Err(arboard::Error::ContentNotAvailable)),
            Ok(String::new())
        );
        assert_eq!(
            nothing_if_unavailable(Err(arboard::Error::ClipboardNotSupported)),
            Ok(String::new())
        );
        assert!(
            nothing_if_unavailable(Err(arboard::Error::ClipboardOccupied))
                .unwrap_err()
                .contains("held by another party")
        );
    }
}
