//! The app's Neovim runtime files (Lua plugin and offline help), embedded in the binary.

use std::path::Path;

/// Runtime files as (relative path, contents).
pub const FILES: &[(&str, &str)] = &[
    (
        "doc/querymoon.txt",
        include_str!("../runtime/doc/querymoon.txt"),
    ),
    ("doc/tags", include_str!("../runtime/doc/tags")),
    (
        "lua/querymoon/init.lua",
        include_str!("../runtime/lua/querymoon/init.lua"),
    ),
    (
        "lua/querymoon/confirm.lua",
        include_str!("../runtime/lua/querymoon/confirm.lua"),
    ),
    (
        "lua/querymoon/save.lua",
        include_str!("../runtime/lua/querymoon/save.lua"),
    ),
    (
        "lua/querymoon/history.lua",
        include_str!("../runtime/lua/querymoon/history.lua"),
    ),
    (
        "lua/querymoon/signs.lua",
        include_str!("../runtime/lua/querymoon/signs.lua"),
    ),
    (
        "lua/querymoon/health.lua",
        include_str!("../runtime/lua/querymoon/health.lua"),
    ),
];

/// Writes the runtime files below `dir` (creating directories).
///
/// # Errors
///
/// A directory or file cannot be written.
pub fn write(dir: &Path) -> std::io::Result<()> {
    for (relative, contents) in FILES {
        let path = dir.join(relative);
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        std::fs::write(path, contents)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn writes_all_files() {
        let dir = tempfile::tempdir().unwrap();
        write(dir.path()).unwrap();
        for (relative, contents) in FILES {
            assert_eq!(
                &std::fs::read_to_string(dir.path().join(relative)).unwrap(),
                contents
            );
        }
    }

    #[test]
    fn paths_are_unique() {
        let mut seen = std::collections::HashSet::new();
        for (relative, _) in FILES {
            assert!(seen.insert(relative), "{relative} is listed twice");
        }
    }

    #[test]
    fn write_errors_are_reported() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("file");
        std::fs::write(&file, "").unwrap();
        assert!(write(&file).is_err());
    }
}
