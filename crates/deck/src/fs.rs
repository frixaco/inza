//! Filesystem helpers (not available on wasm32).

use std::path::Path;

use crate::error::{ErrorCode, Problem, Report};
use crate::model::Files;

fn unreadable(path: &Path, e: std::io::Error) -> Report {
    Report {
        problems: vec![Problem::new(
            ErrorCode::PackageUnreadable,
            format!("`{}` cannot be read: {e}.", path.display()),
        )],
    }
}

/// Loads a package directory or a `.zip` file into memory.
pub fn load_path(path: impl AsRef<Path>) -> Result<Files, Report> {
    let path = path.as_ref();
    let meta = std::fs::metadata(path).map_err(|e| unreadable(path, e))?;
    if meta.is_dir() {
        load_dir(path)
    } else {
        let bytes = std::fs::read(path).map_err(|e| unreadable(path, e))?;
        crate::package::files_from_zip(&bytes)
    }
}

/// Loads every file under `dir`, keyed by `/`-separated relative path.
pub fn load_dir(dir: impl AsRef<Path>) -> Result<Files, Report> {
    let dir = dir.as_ref();
    let mut files = Files::new();
    let mut problems = Vec::new();
    let mut stack = vec![dir.to_path_buf()];
    while let Some(d) = stack.pop() {
        let entries = std::fs::read_dir(&d).map_err(|e| unreadable(&d, e))?;
        for entry in entries {
            let entry = entry.map_err(|e| unreadable(&d, e))?;
            let p = entry.path();
            let ft = entry.file_type().map_err(|e| unreadable(&p, e))?;
            if ft.is_dir() {
                stack.push(p);
                continue;
            }
            let rel = p.strip_prefix(dir).unwrap_or(&p);
            let Some(key) = rel
                .components()
                .map(|c| c.as_os_str().to_str())
                .collect::<Option<Vec<_>>>()
                .map(|parts| parts.join("/"))
            else {
                problems.push(Problem::new(
                    ErrorCode::PackageUnreadable,
                    format!(
                        "`{}` has a file name that is not valid UTF-8.",
                        rel.display()
                    ),
                ));
                continue;
            };
            match std::fs::read(&p) {
                Ok(bytes) => {
                    files.insert(key, bytes);
                }
                Err(e) => problems.push(
                    Problem::new(
                        ErrorCode::PackageUnreadable,
                        format!("`{key}` cannot be read: {e}."),
                    )
                    .file(&key),
                ),
            }
        }
    }
    if problems.is_empty() {
        Ok(files)
    } else {
        Err(Report { problems })
    }
}

/// Writes files into `dir`, creating directories as needed.
pub fn write_dir(dir: impl AsRef<Path>, files: &Files) -> std::io::Result<()> {
    let dir = dir.as_ref();
    for (rel, bytes) in files {
        let p = dir.join(rel);
        if let Some(parent) = p.parent() {
            std::fs::create_dir_all(parent)?;
        }
        std::fs::write(p, bytes)?;
    }
    Ok(())
}
