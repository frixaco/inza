//! Reading a deck package from disk (a folder or a ZIP) for `deck check`
//! and `deck import`, safely: a package may come from anyone.
//!
//! Only regular files are read: no link that leads out of the package
//! (DECK_DESIGN §11: an asset outside `assets/` is invalid), no pipe or
//! device. Else a hostile package could make an import wait forever on a
//! FIFO or `/dev/zero`, or copy a file such as `~/.ssh/id_ed25519` into the
//! account, where sync sends it to the server. Each file is checked on the
//! handle that reads it, so it cannot be swapped for a link between the
//! check and the read. A folder has the size limits of a ZIP.

use std::io::Read;
use std::path::{Path, PathBuf};

use inza_core::deck::{self as format, ErrorCode, Files, MAX_FILE_BYTES, MAX_PACKAGE_BYTES};
use inza_core::deck::{Problem, Report};

/// The files of a package folder or ZIP.
pub fn load_package(path: &Path) -> Result<Files, Report> {
    let shown = format!("`{}`", path.display());
    let meta = std::fs::metadata(path).map_err(|e| report(unreadable(&shown, e)))?;
    if meta.is_dir() {
        return read_folder(path);
    }
    let bytes = read_regular(path, MAX_PACKAGE_BYTES, false).map_err(|e| {
        report(match e {
            Unsafe::NotRegular => {
                format!("{shown} is not a deck folder or a ZIP file (a pipe, socket, or device).")
            }
            Unsafe::TooLarge => {
                format!("{shown} is larger than {} MiB.", MAX_PACKAGE_BYTES >> 20)
            }
            Unsafe::Io(e) => unreadable(&shown, e),
        })
    })?;
    format::files_from_zip(&bytes)
}

/// Every file under `root`, keyed by its `/` path in the package. Every
/// file that cannot be read safely is a problem.
fn read_folder(root: &Path) -> Result<Files, Report> {
    let fail = |p: &Path, e| report(unreadable(&format!("`{}`", p.display()), e));
    let root = std::fs::canonicalize(root).map_err(|e| fail(root, e))?;
    let mut files = Files::new();
    let mut problems = Vec::new();
    let mut total = 0u64;
    let mut dirs = vec![root.clone()];
    while let Some(dir) = dirs.pop() {
        for entry in std::fs::read_dir(&dir).map_err(|e| fail(&dir, e))? {
            let entry = entry.map_err(|e| fail(&dir, e))?;
            let path = entry.path();
            let rel = path.strip_prefix(&root).unwrap_or(&path);
            let Some(key) = package_key(rel) else {
                problems.push(problem(
                    None,
                    format!(
                        "`{}` has a file name that is not valid UTF-8.",
                        rel.display()
                    ),
                ));
                continue;
            };
            let kind = entry.file_type().map_err(|e| fail(&path, e))?;
            if kind.is_dir() {
                dirs.push(path);
                continue;
            }
            let target = if kind.is_symlink() {
                match link_target(&root, &path, &key) {
                    Ok(t) => t,
                    Err(message) => {
                        problems.push(problem(Some(key), message));
                        continue;
                    }
                }
            } else {
                path
            };
            let limit = MAX_FILE_BYTES.min(MAX_PACKAGE_BYTES - total);
            match read_regular(&target, limit, true) {
                Ok(bytes) => {
                    total += bytes.len() as u64;
                    files.insert(key, bytes);
                }
                Err(e) => {
                    let shown = format!("`{key}`");
                    let message = match e {
                        Unsafe::NotRegular => format!(
                            "{shown} is not a regular file (a folder, pipe, socket, device, or a link that changed)."
                        ),
                        Unsafe::TooLarge if limit < MAX_FILE_BYTES => format!(
                            "The package is larger than {} MiB.",
                            MAX_PACKAGE_BYTES >> 20
                        ),
                        Unsafe::TooLarge => {
                            format!("{shown} is larger than {} MiB.", MAX_FILE_BYTES >> 20)
                        }
                        Unsafe::Io(e) => unreadable(&shown, e),
                    };
                    problems.push(problem(Some(key), message));
                }
            }
        }
    }
    if problems.is_empty() {
        Ok(files)
    } else {
        Err(Report { problems })
    }
}

/// `notes/a.yaml` for a relative path; `None` when a name is not UTF-8.
fn package_key(rel: &Path) -> Option<String> {
    let parts: Option<Vec<&str>> = rel.components().map(|c| c.as_os_str().to_str()).collect();
    parts.map(|p| p.join("/"))
}

/// A link is read at its target, which must be in the package.
fn link_target(root: &Path, link: &Path, key: &str) -> Result<PathBuf, String> {
    match std::fs::canonicalize(link) {
        Ok(t) if t.starts_with(root) => Ok(t),
        Ok(t) => Err(format!(
            "`{key}` is a link to `{}`, outside the package. Copy the file into the package instead.",
            t.display()
        )),
        Err(e) => Err(unreadable(&format!("`{key}`"), e)),
    }
}

fn unreadable(shown: &str, e: std::io::Error) -> String {
    format!("{shown} cannot be read: {e}.")
}

fn problem(file: Option<String>, message: String) -> Problem {
    Problem {
        code: ErrorCode::PackageUnreadable,
        file,
        note_id: None,
        note_index: None,
        field: None,
        line: None,
        column: None,
        message,
        fix: None,
    }
}

fn report(message: String) -> Report {
    Report {
        problems: vec![problem(None, message)],
    }
}

enum Unsafe {
    NotRegular,
    TooLarge,
    Io(std::io::Error),
}

/// The bytes of a regular file, at most `limit`. The open never blocks (a
/// FIFO opens at once and fails the check) and, with `no_follow`, does not
/// follow a link at the last component.
fn read_regular(path: &Path, limit: u64, no_follow: bool) -> Result<Vec<u8>, Unsafe> {
    let mut o = std::fs::OpenOptions::new();
    o.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        let nofollow = if no_follow { libc::O_NOFOLLOW } else { 0 };
        o.custom_flags(libc::O_NONBLOCK | nofollow);
    }
    let f = o.open(path).map_err(|e| {
        // A link at the last component, with O_NOFOLLOW.
        #[cfg(unix)]
        if e.raw_os_error() == Some(libc::ELOOP) {
            return Unsafe::NotRegular;
        }
        Unsafe::Io(e)
    })?;
    let meta = f.metadata().map_err(Unsafe::Io)?;
    if !meta.is_file() {
        return Err(Unsafe::NotRegular);
    }
    if meta.len() > limit {
        return Err(Unsafe::TooLarge);
    }
    let mut bytes = Vec::new();
    f.take(limit + 1)
        .read_to_end(&mut bytes)
        .map_err(Unsafe::Io)?;
    if bytes.len() as u64 > limit {
        return Err(Unsafe::TooLarge);
    }
    Ok(bytes)
}
