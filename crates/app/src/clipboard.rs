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
    put: Mutex<Option<Put>>,
}

/// The file the tree put on the clipboard last.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Put {
    /// As the tree named it (a symlink stays one).
    path: PathBuf,
    /// As the clipboard holds it: arboard resolves symlinks.
    held: PathBuf,
    cut: bool,
}

/// The clipboard's files and the cut one, if any.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ClipboardFiles {
    /// The files, the tree's own as the tree named it.
    pub files: Vec<PathBuf>,
    /// The file cut in the tree, while the clipboard still holds it.
    pub cut: Option<PathBuf>,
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

    fn last_put(&self) -> std::sync::MutexGuard<'_, Option<Put>> {
        self.put
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// Puts `path` on the clipboard as a file; `cut`: pasting it moves it.
    ///
    /// # Errors
    ///
    /// The clipboard cannot be written.
    pub fn put(&self, path: &Path, cut: bool) -> Result<(), String> {
        self.with(|c| c.set().file_list(&[path]))
            .map_err(|e| e.to_string())?;
        *self.last_put() = Some(Put {
            path: path.to_owned(),
            held: path.canonicalize().unwrap_or_else(|_| path.to_owned()),
            cut,
        });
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
    pub fn files(&self) -> Result<ClipboardFiles, String> {
        let held = no_files_if_unavailable(self.with(|c| c.get().file_list()))?;
        Ok(own_files(held, self.last_put().as_ref()))
    }

    /// After the cut file `from` was moved: it is no longer cut, and the
    /// clipboard is cleared if it still names where the file was.
    ///
    /// Blocking, like [`files`](Self::files).
    pub fn moved(&self, from: &Path) {
        let mut put = self.last_put();
        let Some(cut) = put.as_ref().filter(|p| p.cut && p.path == from).cloned() else {
            return;
        };
        *put = None;
        drop(put);
        let held = no_files_if_unavailable(self.with(|c| c.get().file_list()));
        if held.is_ok_and(|held| held.contains(&cut.held))
            && let Err(err) = self.with(arboard::Clipboard::clear)
        {
            tracing::warn!("cannot clear the clipboard after a move: {err}");
        }
    }
}

/// The clipboard's files with the tree's own named as the tree named it, and
/// the cut file if the clipboard still holds it (something else copied since
/// ends the cut).
fn own_files(held: Vec<PathBuf>, put: Option<&Put>) -> ClipboardFiles {
    let Some(put) = put else {
        return ClipboardFiles {
            files: held,
            cut: None,
        };
    };
    let holds_it = held.contains(&put.held);
    ClipboardFiles {
        files: held
            .into_iter()
            .map(|f| if f == put.held { put.path.clone() } else { f })
            .collect(),
        cut: (put.cut && holds_it).then(|| put.path.clone()),
    }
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
    fn the_trees_file_keeps_its_name_and_a_cut_lasts_while_the_clipboard_holds_it() {
        let link = PathBuf::from("/w/link.sql");
        let target = PathBuf::from("/elsewhere/target.txt");
        let other = PathBuf::from("/w/b.sql");
        let put = |cut| Put {
            path: link.clone(),
            held: target.clone(),
            cut,
        };
        // A symlink is held resolved; the tree's name comes back.
        assert_eq!(
            own_files(vec![target.clone(), other.clone()], Some(&put(true))),
            ClipboardFiles {
                files: vec![link.clone(), other.clone()],
                cut: Some(link.clone()),
            }
        );
        assert_eq!(
            own_files(vec![target.clone()], Some(&put(false))),
            ClipboardFiles {
                files: vec![link.clone()],
                cut: None,
            }
        );
        // Copied elsewhere since: no longer the tree's, no longer cut.
        assert_eq!(
            own_files(vec![other.clone()], Some(&put(true))),
            ClipboardFiles {
                files: vec![other.clone()],
                cut: None,
            }
        );
        assert_eq!(
            own_files(vec![other.clone()], None),
            ClipboardFiles {
                files: vec![other],
                cut: None,
            }
        );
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
