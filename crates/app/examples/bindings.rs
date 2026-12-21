//! Writes the frontend's TypeScript bindings (`just bindings`) to the file given
//! as the only argument; unchanged content is not rewritten (no needless rebuilds).

use std::process::ExitCode;

fn main() -> ExitCode {
    let Some(path) = std::env::args_os().nth(1) else {
        eprintln!("usage: bindings <output.ts>");
        return ExitCode::FAILURE;
    };
    let content = querymoon_lib::bindings::typescript();
    if std::fs::read_to_string(&path).is_ok_and(|old| old == content) {
        return ExitCode::SUCCESS;
    }
    let path = std::path::Path::new(&path);
    if let Some(dir) = path.parent()
        && let Err(err) = std::fs::create_dir_all(dir)
    {
        eprintln!("cannot create {}: {err}", dir.display());
        return ExitCode::FAILURE;
    }
    if let Err(err) = std::fs::write(path, content) {
        eprintln!("cannot write {}: {err}", path.display());
        return ExitCode::FAILURE;
    }
    ExitCode::SUCCESS
}
