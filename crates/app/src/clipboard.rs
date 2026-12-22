//! Reading text to paste into the editor: the system clipboard, or on Linux the
//! primary selection (what middle click pastes). SQL files copied or cut in the
//! tree go on the system clipboard as files ([`FileClipboard`]).

use std::path::{Path, PathBuf};
use std::sync::Mutex;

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

/// SQL files copied or cut in the tree: on the system clipboard as files (so a
/// file manager can paste them too), and which one was cut. The clipboard has
/// no "cut" of its own: a file counts as cut while it is still on the
/// clipboard.
#[derive(Default)]
pub struct FileClipboard {
    /// Kept open: on Linux the app serves what it put on the clipboard.
    clipboard: Mutex<Option<arboard::Clipboard>>,
    cut: Mutex<Option<PathBuf>>,
}

impl FileClipboard {
    fn with<T>(
        &self,
        f: impl FnOnce(&mut arboard::Clipboard) -> Result<T, arboard::Error>,
    ) -> Result<T, arboard::Error> {
        let mut clipboard = self
            .clipboard
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if clipboard.is_none() {
            *clipboard = Some(arboard::Clipboard::new()?);
        }
        f(clipboard.as_mut().expect("opened above"))
    }

    /// Puts `path` on the clipboard as a file; `cut`: pasting it moves it.
    ///
    /// # Errors
    ///
    /// The clipboard cannot be written.
    pub fn put(&self, path: &Path, cut: bool) -> Result<(), String> {
        self.with(|c| c.set().file_list(&[path]))
            .map_err(|e| e.to_string())?;
        *self
            .cut
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = cut.then(|| path.to_owned());
        Ok(())
    }

    /// The files on the clipboard (none when it holds something else), and the
    /// one cut in the tree if it is still there.
    ///
    /// Blocking: the clipboard's owner is asked, so run it off the main thread.
    ///
    /// # Errors
    ///
    /// The clipboard cannot be read.
    pub fn files(&self) -> Result<(Vec<PathBuf>, Option<PathBuf>), String> {
        let files = no_files_if_unavailable(self.with(|c| c.get().file_list()))?;
        let cut = self
            .cut
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone();
        let cut = still_cut(&files, cut);
        Ok((files, cut))
    }

    /// After the cut file `from` was moved: it is no longer cut, and the
    /// clipboard, which names where it was, is cleared.
    pub fn moved(&self, from: &Path) {
        let mut cut = self
            .cut
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if cut.as_deref() == Some(from) {
            *cut = None;
            if let Err(err) = self.with(arboard::Clipboard::clear) {
                tracing::warn!("cannot clear the clipboard after a move: {err}");
            }
        }
    }
}

/// The cut file, if the clipboard still holds it (something else copied since
/// ends the cut).
fn still_cut(files: &[PathBuf], cut: Option<PathBuf>) -> Option<PathBuf> {
    cut.filter(|cut| files.iter().any(|f| f == cut))
}

/// Turns "no files there" into none; other failures stay errors.
fn no_files_if_unavailable(
    files: Result<Vec<PathBuf>, arboard::Error>,
) -> Result<Vec<PathBuf>, String> {
    match files {
        Ok(files) => Ok(files),
        Err(arboard::Error::ContentNotAvailable | arboard::Error::ClipboardNotSupported) => {
            Ok(Vec::new())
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

    #[test]
    fn a_cut_lasts_while_the_clipboard_holds_the_file() {
        let a = PathBuf::from("/w/a.sql");
        let b = PathBuf::from("/w/b.sql");
        assert_eq!(
            still_cut(std::slice::from_ref(&a), Some(a.clone())),
            Some(a.clone())
        );
        assert_eq!(still_cut(std::slice::from_ref(&b), Some(a.clone())), None);
        assert_eq!(still_cut(&[], Some(a)), None);
        assert_eq!(still_cut(&[b], None), None);
    }

    #[test]
    fn no_files_on_the_clipboard_is_an_empty_paste() {
        let a = PathBuf::from("/w/a.sql");
        assert_eq!(no_files_if_unavailable(Ok(vec![a.clone()])), Ok(vec![a]));
        assert_eq!(
            no_files_if_unavailable(Err(arboard::Error::ContentNotAvailable)),
            Ok(Vec::new())
        );
        assert!(no_files_if_unavailable(Err(arboard::Error::ClipboardOccupied)).is_err());
    }
}
