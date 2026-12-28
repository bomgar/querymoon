//! Locating the `nvim` executable.
//!
//! GUI apps on macOS start with a minimal `PATH` (no Homebrew), so after `PATH` we
//! also look in well-known install locations. A path configured by the user is
//! used strictly: if it is wrong we report that instead of silently picking
//! another binary. Neovim itself gets a `PATH` extended the same way
//! ([`child_path`]), so plugins find user-installed tools.

use std::ffi::OsString;
use std::fmt;
use std::path::{Path, PathBuf};

/// Inputs for the search; all optional so tests can control them fully.
#[derive(Debug, Default, Clone)]
pub struct SearchContext {
    /// `nvim` path from the app config (already `~`-expanded).
    pub configured: Option<PathBuf>,
    /// Value of the `PATH` environment variable.
    pub path_var: Option<OsString>,
    /// The user's home directory, for home-relative well-known locations.
    pub home: Option<PathBuf>,
}

/// `nvim` could not be found.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NotFound {
    /// The configured path does not point to an executable.
    Configured(PathBuf),
    /// No executable in any searched location.
    Searched(SearchDirs),
}

impl fmt::Display for NotFound {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Configured(path) => write!(
                f,
                "the configured nvim path {} is not an executable file",
                path.display()
            ),
            Self::Searched(dirs) => {
                write!(f, "nvim not found on PATH or in")?;
                for dir in &dirs.well_known {
                    write!(f, " {}", dir.display())?;
                }
                write!(f, "; install Neovim 0.13+ or set `nvim` in config.toml")
            }
        }
    }
}

impl std::error::Error for NotFound {}

const EXE: &str = "nvim";

/// Absolute well-known directories (Homebrew, `MacPorts`, distro, snap, Nix).
const WELL_KNOWN_DIRS: &[&str] = &[
    "/opt/homebrew/bin",
    "/usr/local/bin",
    "/opt/local/bin",
    "/usr/bin",
    "/bin",
    "/snap/bin",
    "/run/current-system/sw/bin",
    "/nix/var/nix/profiles/default/bin",
];

/// Home-relative well-known directories (user installs, Nix profile, bob).
const WELL_KNOWN_HOME_DIRS: &[&str] = &[
    ".local/bin",
    "bin",
    ".nix-profile/bin",
    ".local/share/bob/nvim-bin",
];

/// Directories searched for `nvim`: absolute `PATH` entries first, then the
/// well-known locations not already on `PATH`. No duplicates.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SearchDirs {
    pub path: Vec<PathBuf>,
    pub well_known: Vec<PathBuf>,
}

impl SearchDirs {
    /// All directories in search order.
    pub fn iter(&self) -> impl Iterator<Item = &PathBuf> {
        self.path.iter().chain(&self.well_known)
    }
}

/// Computes the directories to search, in order.
#[must_use]
pub fn search_dirs(ctx: &SearchContext) -> SearchDirs {
    let mut path: Vec<PathBuf> = Vec::new();
    for dir in ctx
        .path_var
        .iter()
        .flat_map(std::env::split_paths)
        .filter(|p| p.is_absolute())
    {
        if !path.contains(&dir) {
            path.push(dir);
        }
    }
    let home_dirs = ctx
        .home
        .iter()
        .flat_map(|home| WELL_KNOWN_HOME_DIRS.iter().map(move |d| home.join(d)));
    let mut well_known: Vec<PathBuf> = Vec::new();
    for dir in WELL_KNOWN_DIRS.iter().map(PathBuf::from).chain(home_dirs) {
        if !path.contains(&dir) && !well_known.contains(&dir) {
            well_known.push(dir);
        }
    }
    SearchDirs { path, well_known }
}

/// Finds `nvim`, using `is_executable` to test candidate files.
///
/// # Errors
///
/// [`NotFound::Configured`] if a configured path is not executable,
/// [`NotFound::Searched`] if no candidate is.
pub fn find_with(
    ctx: &SearchContext,
    is_executable: impl Fn(&Path) -> bool,
) -> Result<PathBuf, NotFound> {
    if let Some(configured) = &ctx.configured {
        return if is_executable(configured) {
            Ok(configured.clone())
        } else {
            Err(NotFound::Configured(configured.clone()))
        };
    }
    let dirs = search_dirs(ctx);
    let found = dirs
        .iter()
        .map(|dir| dir.join(EXE))
        .find(|candidate| is_executable(candidate));
    found.ok_or(NotFound::Searched(dirs))
}

/// Home-relative directories added to Neovim's `PATH` besides
/// [`WELL_KNOWN_HOME_DIRS`] (tools plugins commonly call, not places for `nvim`).
const EXTRA_CHILD_HOME_DIRS: &[&str] = &[".cargo/bin"];

/// The `PATH` for the Neovim process: the inherited entries, then the directory
/// `nvim` was found in and the well-known install locations (Homebrew, `MacPorts`,
/// Nix, `~/.local/bin`, `~/.cargo/bin`, ...), without duplicates or empty entries.
///
/// A GUI app on macOS inherits launchd's minimal `PATH`, so without this user
/// plugins could not find tools like `rg`, language servers or compilers.
#[must_use]
pub fn child_path(ctx: &SearchContext, nvim: &Path) -> OsString {
    extended_path(ctx, nvim.parent())
}

/// The `PATH` for other programs the app starts: like [`child_path`], without
/// Neovim's directory.
#[must_use]
pub fn tool_path(ctx: &SearchContext) -> OsString {
    extended_path(ctx, None)
}

fn extended_path(ctx: &SearchContext, nvim_dir: Option<&Path>) -> OsString {
    let inherited = ctx.path_var.iter().flat_map(std::env::split_paths);
    let nvim_dir = nvim_dir.filter(|d| d.is_absolute()).map(Path::to_path_buf);
    let home_dirs = ctx.home.iter().flat_map(|home| {
        WELL_KNOWN_HOME_DIRS
            .iter()
            .chain(EXTRA_CHILD_HOME_DIRS)
            .map(move |d| home.join(d))
    });
    let mut dirs: Vec<PathBuf> = Vec::new();
    for dir in inherited
        .chain(nvim_dir)
        .chain(WELL_KNOWN_DIRS.iter().map(PathBuf::from))
        .chain(home_dirs)
    {
        if !dir.as_os_str().is_empty() && !dirs.contains(&dir) {
            dirs.push(dir);
        }
    }
    // Only fails for entries containing the separator, which split_paths never
    // yields; a home directory could, so leave such entries out.
    std::env::join_paths(&dirs).unwrap_or_else(|_| {
        std::env::join_paths(dirs.iter().filter(|d| std::env::join_paths([d]).is_ok()))
            .unwrap_or_default()
    })
}

/// Finds `nvim` on the real file system.
///
/// # Errors
///
/// See [`find_with`].
pub fn find(ctx: &SearchContext) -> Result<PathBuf, NotFound> {
    find_with(ctx, is_executable_file)
}

/// Whether `path` is a regular file (after following links) with an execute bit.
#[must_use]
pub fn is_executable_file(path: &Path) -> bool {
    use std::os::unix::fs::PermissionsExt;
    std::fs::metadata(path).is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    fn ctx(path_var: &str) -> SearchContext {
        SearchContext {
            configured: None,
            path_var: Some(OsString::from(path_var)),
            home: Some(PathBuf::from("/home/u")),
        }
    }

    #[test]
    fn path_entries_come_first_then_well_known_without_duplicates() {
        let dirs = search_dirs(&ctx("/custom/bin:/usr/bin:relative/bin:/custom/bin"));
        assert_eq!(
            dirs.path,
            [PathBuf::from("/custom/bin"), PathBuf::from("/usr/bin")]
        );
        assert!(!dirs.well_known.contains(&PathBuf::from("/usr/bin")));
        assert!(
            dirs.well_known
                .contains(&PathBuf::from("/opt/homebrew/bin"))
        );
        assert!(
            dirs.well_known
                .contains(&PathBuf::from("/home/u/.local/bin"))
        );
        let all: Vec<_> = dirs.iter().collect();
        assert_eq!(all[0], Path::new("/custom/bin"));
        assert_eq!(all.len(), dirs.path.len() + dirs.well_known.len());
    }

    #[test]
    fn works_without_path_and_home() {
        let dirs = search_dirs(&SearchContext::default());
        assert_eq!(dirs.path, Vec::<PathBuf>::new());
        assert_eq!(dirs.well_known.len(), WELL_KNOWN_DIRS.len());
    }

    #[test]
    fn child_path_appends_nvim_dir_and_well_known_dirs_deduplicated() {
        let c = ctx("/usr/bin:/bin::/custom/bin:/usr/bin");
        let path = child_path(&c, Path::new("/opt/nvim/bin/nvim"));
        let dirs: Vec<PathBuf> = std::env::split_paths(&path).collect();
        // Inherited entries first, in order, without the empty one or repeats.
        assert_eq!(
            dirs[..4],
            [
                PathBuf::from("/usr/bin"),
                PathBuf::from("/bin"),
                PathBuf::from("/custom/bin"),
                PathBuf::from("/opt/nvim/bin"),
            ]
        );
        for expected in [
            "/opt/homebrew/bin",
            "/opt/local/bin",
            "/nix/var/nix/profiles/default/bin",
            "/home/u/.local/bin",
            "/home/u/.cargo/bin",
            "/home/u/.nix-profile/bin",
        ] {
            assert!(dirs.contains(&PathBuf::from(expected)), "{expected}");
        }
        let mut unique = dirs.clone();
        unique.sort();
        unique.dedup();
        assert_eq!(unique.len(), dirs.len());
        assert!(dirs.iter().all(|d| !d.as_os_str().is_empty()));
    }

    #[test]
    fn child_path_without_inherited_path_or_home() {
        let path = child_path(
            &SearchContext::default(),
            Path::new("/opt/homebrew/bin/nvim"),
        );
        let dirs: Vec<PathBuf> = std::env::split_paths(&path).collect();
        assert_eq!(dirs[0], PathBuf::from("/opt/homebrew/bin"));
        assert_eq!(dirs.len(), WELL_KNOWN_DIRS.len());
        // A relative nvim path adds no directory.
        let path = child_path(&ctx("/usr/bin"), Path::new("nvim"));
        assert!(std::env::split_paths(&path).all(|d| d.is_absolute()));
    }

    #[test]
    fn child_path_skips_a_home_with_the_separator() {
        let c = SearchContext {
            home: Some(PathBuf::from("/home/a:b")),
            ..ctx("/usr/bin")
        };
        let path = child_path(&c, Path::new("/usr/bin/nvim"));
        let dirs: Vec<PathBuf> = std::env::split_paths(&path).collect();
        assert_eq!(dirs[0], PathBuf::from("/usr/bin"));
        assert!(dirs.contains(&PathBuf::from("/opt/homebrew/bin")));
        assert!(!path.to_string_lossy().contains("/home/a"));
    }

    #[test]
    fn finds_first_executable_in_order() {
        let found = find_with(&ctx("/a:/b"), |p| {
            p == Path::new("/b/nvim") || p == Path::new("/usr/bin/nvim")
        });
        assert_eq!(found, Ok(PathBuf::from("/b/nvim")));
    }

    #[test]
    fn falls_back_to_well_known_locations() {
        // Minimal PATH like a macOS app launched from Finder.
        let found = find_with(&ctx("/usr/bin:/bin"), |p| {
            p == Path::new("/opt/homebrew/bin/nvim")
        });
        assert_eq!(found, Ok(PathBuf::from("/opt/homebrew/bin/nvim")));
    }

    #[test]
    fn configured_path_is_used_strictly() {
        let mut c = ctx("/usr/bin");
        c.configured = Some(PathBuf::from("/opt/nvim/bin/nvim"));
        assert_eq!(
            find_with(&c, |p| p == Path::new("/opt/nvim/bin/nvim")),
            Ok(PathBuf::from("/opt/nvim/bin/nvim"))
        );
        let err = find_with(&c, |p| p == Path::new("/usr/bin/nvim")).unwrap_err();
        assert_eq!(
            err,
            NotFound::Configured(PathBuf::from("/opt/nvim/bin/nvim"))
        );
        assert!(err.to_string().contains("/opt/nvim/bin/nvim"));
    }

    #[test]
    fn not_found_lists_well_known_locations_and_hints() {
        let err = find_with(&ctx("/custom/bin"), |_| false).unwrap_err();
        let NotFound::Searched(dirs) = &err else {
            panic!("expected Searched, got {err:?}");
        };
        assert_eq!(dirs.path, [PathBuf::from("/custom/bin")]);
        let message = err.to_string();
        assert!(message.contains("/opt/homebrew/bin"), "{message}");
        assert!(!message.contains("/custom/bin"), "{message}");
        assert!(message.contains("config.toml"), "{message}");
    }

    #[test]
    fn executable_check_on_real_files() {
        let dir = tempfile::tempdir().unwrap();
        let exe = dir.path().join("nvim");
        let plain = dir.path().join("plain");
        std::fs::write(&exe, "").unwrap();
        std::fs::write(&plain, "").unwrap();
        std::fs::set_permissions(&exe, std::fs::Permissions::from_mode(0o755)).unwrap();
        std::fs::set_permissions(&plain, std::fs::Permissions::from_mode(0o644)).unwrap();
        assert!(is_executable_file(&exe));
        assert!(!is_executable_file(&plain));
        assert!(!is_executable_file(dir.path()));
        assert!(!is_executable_file(&dir.path().join("missing")));

        let c = SearchContext {
            path_var: Some(dir.path().as_os_str().to_owned()),
            ..SearchContext::default()
        };
        assert_eq!(find(&c), Ok(exe));
    }
}
