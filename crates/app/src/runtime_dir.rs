//! A private per-process directory for the language server socket and the Neovim
//! runtime files: `$XDG_RUNTIME_DIR/querymoon-<random>/` (else the temp dir),
//! removed when dropped.
//!
//! The directory may live in a shared, world-writable place like `/tmp`, so it is
//! created like `mkdtemp`: an unpredictable name, created exclusively (never reusing
//! an existing directory), mode 0700, and checked to be a real directory owned by us
//! before anything is written into it. Otherwise another local user could own the
//! directory holding the socket and the Lua code Neovim loads.
//!
//! Each instance holds an exclusive lock (`flock`) on `<dir>/lock` for as long as
//! the directory exists. The kernel releases it when the process ends, however it
//! ends, so a directory whose lock can be taken belongs to a dead instance and is
//! removed at the next start. The lock file appears only once it is locked
//! (created under another name, locked, then renamed), so a directory of an
//! instance that is still starting up is never mistaken for a dead one.

use std::ffi::OsString;
use std::fs::Permissions;
use std::fs::{File, OpenOptions, TryLockError};
use std::os::unix::fs::{MetadataExt, OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

pub struct RuntimeDir {
    dir: PathBuf,
    /// Holds the liveness lock on `<dir>/lock` while the app runs.
    _lock: File,
}

const PREFIX: &str = "querymoon-";
/// Random characters in the directory name.
const RANDOM_LEN: usize = 12;
const SOCKET: &str = "lsp.sock";
/// Locked by the owning instance for its lifetime.
const LOCK: &str = "lock";
/// The lock file before it is locked and renamed to [`LOCK`].
const LOCK_PENDING: &str = "lock.pending";
/// A directory without a lock file is one being created right now, one left by a
/// start that failed in between, or one of a version before the lock: it is only
/// removed once it has not changed for this long (and has no live socket).
const UNLOCKED_GRACE: Duration = Duration::from_mins(1);
/// The longest socket path we use: `sun_path` holds 104 bytes on macOS (108 on
/// Linux) including the terminating NUL; keep some margin.
const MAX_SOCKET_PATH: usize = 100;
/// Used when the socket path inside the preferred base would be too long.
const FALLBACK_BASE: &str = "/tmp";

fn current_uid() -> u32 {
    rustix::process::geteuid().as_raw()
}

/// Creates the lock file in `dir` and locks it; it becomes visible as [`LOCK`]
/// only once locked.
fn lock(dir: &Path) -> std::io::Result<File> {
    let pending = dir.join(LOCK_PENDING);
    let file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&pending)?;
    file.lock()?;
    std::fs::rename(&pending, dir.join(LOCK))?;
    Ok(file)
}

/// Removes `dir` if the instance owning it is gone: its lock is free, or (without
/// a lock file) it has been left unchanged for [`UNLOCKED_GRACE`] with no socket
/// accepting connections. A freed lock is held while removing.
fn remove_if_dead(dir: &Path, now: SystemTime) {
    match File::open(dir.join(LOCK)) {
        Ok(file) => match file.try_lock() {
            Ok(()) => {
                tracing::debug!(dir = %dir.display(), "removing stale runtime directory");
                let _ = std::fs::remove_dir_all(dir);
            }
            Err(TryLockError::WouldBlock) => {}
            Err(TryLockError::Error(err)) => {
                tracing::debug!(dir = %dir.display(), "cannot check runtime directory: {err}");
            }
        },
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
            let settled = std::fs::symlink_metadata(dir)
                .and_then(|m| m.modified())
                .ok()
                .and_then(|modified| now.duration_since(modified).ok())
                .is_some_and(|age| age >= UNLOCKED_GRACE);
            let listening = std::os::unix::net::UnixStream::connect(dir.join(SOCKET)).is_ok();
            if settled && !listening {
                tracing::debug!(dir = %dir.display(), "removing abandoned runtime directory");
                let _ = std::fs::remove_dir_all(dir);
            }
        }
        Err(err) => {
            tracing::debug!(dir = %dir.display(), "cannot check runtime directory: {err}");
        }
    }
}

/// Removes runtime directories of our own instances that are gone (crashed,
/// killed, or exited without cleanup): their lock is free (see the module docs).
/// Entries owned by other users, and anything that is not a real directory (e.g.
/// a symlink), are left alone.
fn remove_stale(base: &Path, uid: u32, own: &Path) {
    let Ok(entries) = std::fs::read_dir(base) else {
        return;
    };
    for entry in entries.filter_map(Result::ok) {
        let path = entry.path();
        let is_ours = entry
            .file_name()
            .to_str()
            .is_some_and(|n| n.starts_with(PREFIX))
            && path != own
            && std::fs::symlink_metadata(&path).is_ok_and(|m| m.is_dir() && m.uid() == uid);
        if is_ours {
            remove_if_dead(&path, SystemTime::now());
        }
    }
}

/// Whether a runtime directory in `base` keeps the socket path within the
/// `sun_path` limit.
fn fits_socket(base: &Path) -> bool {
    // "<base>/querymoon-<random>/lsp.sock"
    base.as_os_str().len() + 1 + PREFIX.len() + RANDOM_LEN + 1 + SOCKET.len() <= MAX_SOCKET_PATH
}

/// Checks that `dir` is a real directory owned by `uid` with mode 0700.
fn verify_private(dir: &Path, uid: u32) -> std::io::Result<()> {
    let meta = std::fs::symlink_metadata(dir)?;
    let mode = meta.mode() & 0o7777;
    if !meta.is_dir() || meta.uid() != uid || mode != 0o700 {
        return Err(std::io::Error::new(
            std::io::ErrorKind::PermissionDenied,
            format!(
                "runtime directory {} is not private (owner {}, mode {mode:o})",
                dir.display(),
                meta.uid()
            ),
        ));
    }
    Ok(())
}

impl RuntimeDir {
    /// Creates the directory and writes the Neovim runtime files into it.
    ///
    /// # Errors
    ///
    /// The directory or the files cannot be created, or the directory is not private.
    pub fn create(var: impl Fn(&str) -> Option<OsString>) -> std::io::Result<Self> {
        let base = var("XDG_RUNTIME_DIR")
            .map(PathBuf::from)
            .filter(|p| p.is_absolute() && p.is_dir())
            .unwrap_or_else(std::env::temp_dir);
        Self::create_in(&base)
    }

    /// Like [`RuntimeDir::create`], inside `base` (or `/tmp` when the socket path
    /// inside `base` would be too long).
    ///
    /// # Errors
    ///
    /// The directory or the files cannot be created, or the directory is not private.
    pub fn create_in(base: &Path) -> std::io::Result<Self> {
        let base = if fits_socket(base) {
            base
        } else {
            tracing::debug!(base = %base.display(), "runtime directory base too long for a socket path");
            Path::new(FALLBACK_BASE)
        };
        let uid = current_uid();
        // Exclusive mkdir with a random name; retried by tempfile on collisions.
        let dir = tempfile::Builder::new()
            .prefix(PREFIX)
            .rand_bytes(RANDOM_LEN)
            .permissions(Permissions::from_mode(0o700))
            .tempdir_in(base)?
            .keep();
        if let Err(err) = verify_private(&dir, uid) {
            let _ = std::fs::remove_dir_all(&dir);
            return Err(err);
        }
        let lock = match lock(&dir) {
            Ok(lock) => lock,
            Err(err) => {
                let _ = std::fs::remove_dir_all(&dir);
                return Err(err);
            }
        };
        let created = Self { dir, _lock: lock };
        remove_stale(base, uid, &created.dir);
        querymoon_nvim::runtime::write(&created.runtime())?;
        Ok(created)
    }

    #[must_use]
    pub fn path(&self) -> &Path {
        &self.dir
    }

    /// Removes the directory now (e.g. on app exit, where destructors may not run).
    pub fn remove(&self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }

    /// The language server socket path.
    #[must_use]
    pub fn socket(&self) -> PathBuf {
        self.dir.join(SOCKET)
    }

    /// The Neovim runtime directory (contains `lua/querymoon/`).
    #[must_use]
    pub fn runtime(&self) -> PathBuf {
        self.dir.join("runtime")
    }
}

impl Drop for RuntimeDir {
    fn drop(&mut self) {
        self.remove();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    #[test]
    fn creates_private_dir_with_runtime_and_cleans_up() {
        let base = tempfile::tempdir().unwrap();
        let runtime = RuntimeDir::create(|k| {
            (k == "XDG_RUNTIME_DIR").then(|| base.path().as_os_str().to_owned())
        })
        .unwrap();
        let dir = runtime.path().to_path_buf();
        assert!(dir.starts_with(base.path()));
        let mode = std::fs::metadata(&dir).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o700);
        assert!(runtime.runtime().join("lua/querymoon/init.lua").is_file());
        assert_eq!(runtime.socket(), dir.join("lsp.sock"));
        drop(runtime);
        assert!(!dir.exists());
    }

    #[test]
    fn names_are_unpredictable_and_never_reuse_an_existing_dir() {
        let base = tempfile::tempdir().unwrap();
        // The old predictable name, pre-created (e.g. by another user): ignored.
        let squatted = base
            .path()
            .join(format!("querymoon-{}", std::process::id()));
        std::fs::create_dir(&squatted).unwrap();
        let _listener = std::os::unix::net::UnixListener::bind(squatted.join("lsp.sock")).unwrap();
        let a = RuntimeDir::create_in(base.path()).unwrap();
        let b = RuntimeDir::create_in(base.path()).unwrap();
        assert_ne!(a.path(), b.path());
        for dir in [a.path(), b.path()] {
            assert_ne!(dir, squatted);
            let name = dir.file_name().unwrap().to_str().unwrap();
            assert_eq!(name.len(), PREFIX.len() + RANDOM_LEN, "{name}");
            assert!(name.starts_with(PREFIX));
        }
        assert!(squatted.exists());

        let fallback = RuntimeDir::create(|_| None).unwrap();
        assert!(fallback.path().starts_with(std::env::temp_dir()));
    }

    #[test]
    fn falls_back_to_tmp_when_the_socket_path_would_be_too_long() {
        let base = tempfile::tempdir().unwrap();
        let long = base.path().join("x".repeat(MAX_SOCKET_PATH));
        std::fs::create_dir(&long).unwrap();
        assert!(!fits_socket(&long));
        let runtime = RuntimeDir::create_in(&long).unwrap();
        assert!(runtime.path().starts_with(FALLBACK_BASE));
        assert!(runtime.socket().as_os_str().len() <= MAX_SOCKET_PATH);
        assert!(fits_socket(Path::new(
            "/var/folders/ab/cdefghijklmnopqrstuvwxyz0000gn/T"
        )));
    }

    #[test]
    fn verify_private_rejects_wrong_mode_owner_and_symlinks() {
        let base = tempfile::tempdir().unwrap();
        let uid = current_uid();
        let dir = base.path().join("d");
        std::fs::create_dir(&dir).unwrap();
        std::fs::set_permissions(&dir, Permissions::from_mode(0o755)).unwrap();
        assert!(verify_private(&dir, uid).is_err());
        std::fs::set_permissions(&dir, Permissions::from_mode(0o700)).unwrap();
        verify_private(&dir, uid).unwrap();
        assert!(verify_private(&dir, uid + 1).is_err());
        let link = base.path().join("link");
        std::os::unix::fs::symlink(&dir, &link).unwrap();
        assert!(verify_private(&link, uid).is_err());
        assert!(verify_private(&base.path().join("missing"), uid).is_err());
    }

    #[test]
    fn removes_own_stale_dirs_but_keeps_live_ones_and_others() {
        let base = tempfile::tempdir().unwrap();
        // A dead instance: its lock file exists but nobody holds the lock.
        let stale = base.path().join("querymoon-999999");
        std::fs::create_dir_all(stale.join("junk")).unwrap();
        std::fs::write(stale.join(LOCK), "").unwrap();
        // A live instance: it holds the lock on its directory.
        let live = base.path().join("querymoon-999998");
        std::fs::create_dir_all(&live).unwrap();
        let _held = lock(&live).unwrap();
        let unrelated = base.path().join("something-else");
        std::fs::create_dir_all(&unrelated).unwrap();
        // A symlink with our prefix is never followed or removed.
        let target = base.path().join("target");
        std::fs::create_dir_all(target.join("keep")).unwrap();
        let link = base.path().join("querymoon-link");
        std::os::unix::fs::symlink(&target, &link).unwrap();

        let runtime = RuntimeDir::create_in(base.path()).unwrap();
        assert!(!stale.exists());
        assert!(live.exists());
        assert!(unrelated.exists());
        assert!(link.symlink_metadata().is_ok());
        assert!(target.join("keep").exists());
        assert!(runtime.path().exists());
        runtime.remove();
        assert!(!runtime.path().exists());
    }

    #[test]
    fn keeps_dirs_of_live_instances_without_a_socket() {
        // Another instance between creating its directory and binding the socket,
        // or one whose bind failed: still alive, so its directory stays (#129).
        let base = tempfile::tempdir().unwrap();
        let a = RuntimeDir::create_in(base.path()).unwrap();
        let b = RuntimeDir::create_in(base.path()).unwrap();
        assert!(a.runtime().join("lua/querymoon/init.lua").is_file());
        assert!(b.path().exists());
    }

    #[test]
    fn keeps_dirs_whose_lock_is_held_and_removes_them_once_released() {
        let base = tempfile::tempdir().unwrap();
        let dir = base.path().join("querymoon-other");
        std::fs::create_dir(&dir).unwrap();
        let held = lock(&dir).unwrap();
        assert!(dir.join(LOCK).is_file());
        assert!(!dir.join(LOCK_PENDING).exists());
        remove_stale(base.path(), current_uid(), Path::new("/nonexistent"));
        assert!(dir.exists());
        // The owner ended without removing its directory: the kernel released the lock.
        // Unlock explicitly rather than only dropping the file: another test spawning a
        // process at that moment holds a copy of the descriptor in its forked child
        // until `exec` closes it (CLOEXEC), and an `flock` lasts until every copy of the
        // descriptor is closed or it is unlocked (#167). A real ended owner has no such
        // child left.
        held.unlock().unwrap();
        drop(held);
        remove_stale(base.path(), current_uid(), Path::new("/nonexistent"));
        assert!(!dir.exists());
    }

    #[test]
    fn dirs_without_a_lock_file_are_removed_only_when_settled_and_not_listening() {
        let base = tempfile::tempdir().unwrap();
        let now = SystemTime::now();
        let old = now - UNLOCKED_GRACE - Duration::from_secs(1);
        let make = |name: &str| {
            let dir = base.path().join(name);
            std::fs::create_dir(&dir).unwrap();
            dir
        };
        // Being created right now (lock not yet renamed into place): kept.
        let starting = make("querymoon-starting");
        std::fs::write(starting.join(LOCK_PENDING), "").unwrap();
        // Abandoned (failed start, or an older version that crashed): removed.
        let abandoned = make("querymoon-abandoned");
        // An older version that is still running: its socket accepts connections.
        let legacy = make("querymoon-legacy");
        let _listener = std::os::unix::net::UnixListener::bind(legacy.join(SOCKET)).unwrap();
        for dir in [&abandoned, &legacy] {
            File::open(dir).unwrap().set_modified(old).unwrap();
        }
        for dir in [&starting, &abandoned, &legacy] {
            remove_if_dead(dir, now);
        }
        assert!(starting.exists());
        assert!(!abandoned.exists());
        assert!(legacy.exists());
        // A modification time in the future counts as fresh.
        remove_if_dead(&starting, now - Duration::from_secs(3600));
        assert!(starting.exists());
        // The same directory, later on, is no longer protected by the grace period.
        remove_if_dead(&starting, now + UNLOCKED_GRACE + Duration::from_secs(1));
        assert!(!starting.exists());
    }

    #[test]
    fn stale_cleanup_skips_dirs_of_other_users() {
        let base = tempfile::tempdir().unwrap();
        let stale = base.path().join("querymoon-999997");
        std::fs::create_dir(&stale).unwrap();
        std::fs::write(stale.join(LOCK), "").unwrap();
        // Pretend we are someone else: the directory is not ours to remove.
        remove_stale(base.path(), current_uid() + 1, Path::new("/nonexistent"));
        assert!(stale.exists());
        remove_stale(base.path(), current_uid(), Path::new("/nonexistent"));
        assert!(!stale.exists());
    }
}
