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
    /// Reads the clipboard and clears it after a move. Kept open.
    clipboard: Mutex<Option<arboard::Clipboard>>,
    put: Mutex<Option<(Put, Ownership)>>,
}

// GTK retains the offer until ownership is lost. Wayland may cache the
// URI list after serving it once. Require evidence that it was served at
// least once too, since an unfocused window can fail to claim the clipboard.
#[cfg(target_os = "linux")]
struct Ownership(std::sync::Weak<std::sync::atomic::AtomicBool>);

#[cfg(target_os = "linux")]
impl Ownership {
    fn current(&self) -> bool {
        self.0
            .upgrade()
            .is_some_and(|served| served.load(std::sync::atomic::Ordering::Acquire))
    }
}

// AppKit increments the change count when the pasteboard owner changes.
#[cfg(target_os = "macos")]
struct Ownership(isize);

#[cfg(target_os = "macos")]
impl Ownership {
    fn publish(board: &objc2_app_kit::NSPasteboard, path: &Path) -> Result<Self, String> {
        use objc2::runtime::ProtocolObject;
        use objc2_foundation::{NSArray, NSString, NSURL};

        let path = path.canonicalize().map_err(|e| e.to_string())?;
        let path = path.to_str().ok_or("invalid UTF-8 in clipboard path")?;
        let url = NSURL::fileURLWithPath(&NSString::from_str(path));
        let files = NSArray::from_retained_slice(&[ProtocolObject::from_retained(url)]);
        // Capture the claim itself. Reading changeCount after writing could
        // capture a different app's copy of this same URL.
        let owner = Self(board.clearContents());
        if !board.writeObjects(&files) {
            return Err("cannot put the file on the clipboard".to_owned());
        }
        Ok(owner)
    }

    fn current(&self) -> bool {
        self.0 == objc2_app_kit::NSPasteboard::generalPasteboard().changeCount()
    }
}

/// The file the tree put on the clipboard last.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Put {
    /// As the tree named it (a symlink stays one).
    path: PathBuf,
    /// As the clipboard gives it back: on macOS with symlinks resolved, and
    /// possibly with accented letters decomposed (`Ü` as `U` and a combining mark).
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

    fn last_put(&self) -> std::sync::MutexGuard<'_, Option<(Put, Ownership)>> {
        self.put
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// Puts `path` on the clipboard as a file; `cut`: pasting it in the tree
    /// moves it. File managers are always offered a copy (see [`FileOffer`]).
    ///
    /// Blocking: on Linux it waits for the main thread, so run it off that one.
    ///
    /// # Errors
    ///
    /// The clipboard cannot be written.
    pub fn put(&self, app: &tauri::AppHandle, path: &Path, cut: bool) -> Result<(), String> {
        // Held from the write on: what is remembered stays what was written
        // last, also when two shortcuts come in quick succession.
        let mut last = self.last_put();
        #[cfg(target_os = "linux")]
        let (held, owner) = {
            let served = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
            let owner = Ownership(std::sync::Arc::downgrade(&served));
            gtk_clipboard::put(app, FileOffer::new(&[path]), served)?;
            (path.to_owned(), owner)
        };
        #[cfg(target_os = "macos")]
        let (held, owner) = {
            let _ = app;
            let board = objc2_app_kit::NSPasteboard::generalPasteboard();
            let owner = Ownership::publish(&board, path)?;
            let read = self.with(|c| c.get().file_list()).unwrap_or_default();
            (held_as(read, path), owner)
        };
        *last = Some((
            Put {
                path: path.to_owned(),
                held,
                cut,
            },
            owner,
        ));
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
        let mut last = self.last_put();
        let held = no_files_if_unavailable(self.with(|c| c.get().file_list()))?;
        Ok(current_files(held, &mut last))
    }

    /// After the cut file `from` was moved: it is no longer cut, and the
    /// clipboard is cleared if it still names where the file was.
    ///
    /// Blocking, like [`files`](Self::files).
    pub fn moved(&self, from: &Path) {
        let mut put = self.last_put();
        let Some((cut, owner)) = put.take_if(|(p, _)| p.cut && p.path == from) else {
            return;
        };
        let held = self.with(|c| c.get().file_list());
        if !owner.current() || !held.is_ok_and(|held| held == [cut.held]) {
            return;
        }
        if let Err(err) = self.with(arboard::Clipboard::clear) {
            tracing::warn!(sensitive = %err, "cannot clear the clipboard after a move");
        }
    }
}

/// Files as the clipboard offers them to other apps: GNOME's copied-files
/// list (what Thunar, Nautilus, Caja, Nemo and `PCManFM` paste), a URI list
/// (Dolphin and most others) and the paths as text (text fields). Always a
/// copy: a file manager moving a cut file out of the working directory would
/// leave its buffer behind.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileOffer {
    /// `x-special/gnome-copied-files`.
    pub gnome: String,
    /// `text/uri-list`.
    pub uri_list: String,
    /// Plain text.
    pub text: String,
}

impl FileOffer {
    #[must_use]
    pub fn new(paths: &[&Path]) -> Self {
        let uris: Vec<String> = paths.iter().map(|p| file_uri(p)).collect();
        Self {
            gnome: format!("copy\n{}", uris.join("\n")),
            uri_list: uris.iter().map(|u| u.clone() + "\r\n").collect(),
            text: paths
                .iter()
                .map(|p| p.display().to_string())
                .collect::<Vec<_>>()
                .join("\n"),
        }
    }
}

/// A `file://` URI for an absolute path: every byte but unreserved characters
/// and `/` percent-encoded.
fn file_uri(path: &Path) -> String {
    use std::fmt::Write as _;
    use std::os::unix::ffi::OsStrExt as _;
    let mut uri = String::from("file://");
    for &byte in path.as_os_str().as_bytes() {
        if byte.is_ascii_alphanumeric() || b"/-._~".contains(&byte) {
            uri.push(char::from(byte));
        } else {
            // Writing to a String cannot fail.
            let _ = write!(uri, "%{byte:02X}");
        }
    }
    uri
}

/// Writing files to the clipboard with GTK, as Linux file managers do (arboard
/// offers only a URI list, which Thunar does not paste). GTK serves the
/// clipboard from the main thread, on X11 and Wayland alike.
#[cfg(target_os = "linux")]
mod gtk_clipboard {
    use super::FileOffer;
    use gtk::{Clipboard, TargetEntry, TargetFlags, gdk};

    /// Runs `f` on the main thread (where GTK lives) and waits for it.
    fn on_main<T: Send + 'static>(
        app: &tauri::AppHandle,
        f: impl FnOnce() -> Result<T, String> + Send + 'static,
    ) -> Result<T, String> {
        let (tx, rx) = std::sync::mpsc::channel();
        app.run_on_main_thread(move || {
            let _ = tx.send(f());
        })
        .map_err(|e| e.to_string())?;
        rx.recv().map_err(|e| e.to_string())?
    }

    pub fn put(
        app: &tauri::AppHandle,
        offer: FileOffer,
        served: std::sync::Arc<std::sync::atomic::AtomicBool>,
    ) -> Result<(), String> {
        on_main(app, move || {
            let clipboard = Clipboard::get(&gdk::SELECTION_CLIPBOARD);
            let flags = TargetFlags::empty();
            let targets = [
                TargetEntry::new("x-special/gnome-copied-files", flags, 0),
                TargetEntry::new("text/uri-list", flags, 1),
                TargetEntry::new("UTF8_STRING", flags, 2),
                TargetEntry::new("text/plain;charset=utf-8", flags, 2),
                TargetEntry::new("text/plain", flags, 2),
                TargetEntry::new("STRING", flags, 2),
            ];
            let set = clipboard.set_with_data(&targets, move |_, data, info| match info {
                0 => data.set(&data.target(), 8, offer.gnome.as_bytes()),
                1 => {
                    served.store(true, std::sync::atomic::Ordering::Release);
                    data.set(&data.target(), 8, offer.uri_list.as_bytes());
                }
                _ => {
                    data.set_text(&offer.text);
                }
            });
            if set {
                Ok(())
            } else {
                Err("cannot put the file on the clipboard".to_owned())
            }
        })
    }
}

/// How the clipboard spells `path`, just put there: the file read back from it.
/// Checked to be the same file, as another app may have written in between; the
/// resolved `path` if it is not there.
#[cfg(any(test, not(target_os = "linux")))]
fn held_as(read: Vec<PathBuf>, path: &Path) -> PathBuf {
    use std::os::unix::fs::MetadataExt as _;
    let id = |p: &Path| p.metadata().ok().map(|m| (m.dev(), m.ino()));
    let own = id(path);
    read.into_iter()
        .find(|p| own.is_some() && id(p) == own)
        .unwrap_or_else(|| path.canonicalize().unwrap_or_else(|_| path.to_owned()))
}

fn current_files(held: Vec<PathBuf>, last: &mut Option<(Put, Ownership)>) -> ClipboardFiles {
    if let Some((put, owner)) = last
        && (!owner.current() || held.as_slice() != std::slice::from_ref(&put.held))
    {
        *last = None;
    }
    own_files(held, last.as_ref().map(|(put, _)| put))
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

    #[cfg(target_os = "macos")]
    #[test]
    fn publishing_the_same_url_again_changes_the_pasteboard_owner() {
        let board = objc2_app_kit::NSPasteboard::pasteboardWithUniqueName();
        let file = tempfile::NamedTempFile::new().unwrap();
        let first = Ownership::publish(&board, file.path()).unwrap();
        assert_eq!(first.0, board.changeCount());
        let next = Ownership::publish(&board, file.path()).unwrap();
        assert_ne!(first.0, board.changeCount());
        assert_eq!(next.0, board.changeCount());
        board.clearContents();
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn copying_the_same_path_after_a_cut_is_a_copy() {
        use std::sync::{
            Arc,
            atomic::{AtomicBool, Ordering},
        };
        let served = Arc::new(AtomicBool::new(false));
        let path = PathBuf::from("/w/a.sql");
        let files = vec![path.clone()];
        let cut = || {
            Some((
                Put {
                    path: path.clone(),
                    held: path.clone(),
                    cut: true,
                },
                Ownership(Arc::downgrade(&served)),
            ))
        };
        // The clipboard already held this path and GTK never served our offer.
        assert_eq!(current_files(files.clone(), &mut cut()).cut, None);
        served.store(true, Ordering::Release);
        let mut last = cut();
        assert_eq!(
            current_files(files.clone(), &mut last).cut,
            Some(path.clone())
        );
        let mut observed = cut();
        current_files(vec![], &mut observed);
        assert!(observed.is_none());
        // Ownership was lost even if we never observed the intervening text.
        drop(served);
        assert_eq!(current_files(files, &mut last).cut, None);
        assert!(last.is_none());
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
    fn a_cut_file_with_an_umlaut_is_recognized_when_the_clipboard_decomposes_it() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().canonicalize().unwrap();
        let composed = dir.join("\u{dc}bersicht.sql");
        let decomposed = dir.join("U\u{308}bersicht.sql");
        let other = dir.join("other.sql");
        std::fs::write(&composed, "").unwrap();
        std::fs::write(&other, "").unwrap();
        // One file under both spellings, as on macOS; elsewhere by a hard link.
        if !decomposed.exists() {
            std::fs::hard_link(&composed, &decomposed).unwrap();
        }
        let held = held_as(vec![decomposed.clone()], &composed);
        assert_eq!(held, decomposed);
        let put = Put {
            path: composed.clone(),
            held,
            cut: true,
        };
        assert_eq!(
            own_files(vec![decomposed], Some(&put)),
            ClipboardFiles {
                files: vec![composed.clone()],
                cut: Some(composed.clone()),
            }
        );
        // Written by another app in between, or nothing read: the path itself.
        assert_eq!(held_as(vec![other], &composed), composed);
        assert_eq!(held_as(Vec::new(), &composed), composed);
        let gone = dir.join("gone.sql");
        assert_eq!(held_as(vec![dir.join("gone-too.sql")], &gone), gone);
    }

    #[test]
    fn files_are_offered_as_a_gnome_copy_a_uri_list_and_text() {
        let offer = FileOffer::new(&[Path::new("/w/a b.sql"), Path::new("/w/ä%#?.sql")]);
        assert_eq!(
            offer.gnome,
            "copy\nfile:///w/a%20b.sql\nfile:///w/%C3%A4%25%23%3F.sql"
        );
        assert_eq!(
            offer.uri_list,
            "file:///w/a%20b.sql\r\nfile:///w/%C3%A4%25%23%3F.sql\r\n"
        );
        assert_eq!(offer.text, "/w/a b.sql\n/w/ä%#?.sql");
        assert_eq!(file_uri(Path::new("/x/A-z_0.~sql")), "file:///x/A-z_0.~sql");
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
