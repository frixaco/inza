//! Filesystem helpers (not available on wasm32).

use std::collections::BTreeMap;
use std::io::Read;
use std::path::Path;

use crate::error::{ErrorCode, Problem, Report};
use crate::model::Files;
use crate::package::{Class, Listing, MAX_FILE_BYTES, MAX_PACKAGE_BYTES, scan_zip_with, size_limit};
use crate::source::{AssetSource, InfoBuilder, PackageAsset, ScannedPackage};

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
    write_dir_to(dir, files, &[], |_, _| Ok(()))
}

/// Writes the `texts` and the files at the `assets` paths into `dir`,
/// creating directories as needed, streaming: `asset(path, out)` writes
/// the bytes of each asset.
pub fn write_dir_to(
    dir: impl AsRef<Path>,
    texts: &Files,
    assets: &[String],
    mut asset: impl FnMut(&str, &mut dyn std::io::Write) -> std::io::Result<()>,
) -> std::io::Result<()> {
    let dir = dir.as_ref();
    let create = |rel: &str| {
        let p = dir.join(rel);
        if let Some(parent) = p.parent() {
            std::fs::create_dir_all(parent)?;
        }
        std::fs::File::create(p)
    };
    for (rel, bytes) in texts {
        std::io::Write::write_all(&mut create(rel)?, bytes)?;
    }
    for rel in assets {
        let mut f = std::io::BufWriter::new(create(rel)?);
        asset(rel, &mut f)?;
        std::io::Write::flush(&mut f)?;
    }
    Ok(())
}

/// Scans a package folder or `.zip` file without holding its assets in
/// memory ([`crate::source`]). A package may come from anyone, so a folder
/// is read safely: only regular files, no link that leads out of the
/// package (an asset outside `assets/` is invalid), no pipe or device
/// (an import would wait forever on a FIFO or `/dev/zero`, or copy a file
/// such as `~/.ssh/id_ed25519` into the account, where sync sends it to the
/// server). Each file is checked on the handle that reads it. A folder has
/// the size limits of a ZIP.
pub fn scan_path(path: impl AsRef<Path>) -> Result<ScannedPackage, Report> {
    let path = path.as_ref();
    let meta = std::fs::metadata(path).map_err(|e| unreadable(path, e))?;
    if meta.is_dir() {
        return scan_dir(path);
    }
    let f = open_regular(path).map_err(|e| match e.kind() {
        std::io::ErrorKind::InvalidInput => report(format!(
            "`{}` is not a deck folder or a ZIP file (a pipe, socket, or device).",
            path.display()
        )),
        _ => unreadable(path, e),
    })?;
    let archive = path.to_path_buf();
    scan_zip_with(std::io::BufReader::new(f), |index| AssetSource::ZipFile {
        archive: archive.clone(),
        index,
    })
}

fn report(message: String) -> Report {
    Report {
        problems: vec![Problem::new(ErrorCode::PackageUnreadable, message)],
    }
}

/// Opens a regular file for reading. The open never blocks (a FIFO opens
/// at once and fails the check) and does not follow a link at the last
/// component. A file that is not regular is `InvalidInput`.
pub(crate) fn open_regular(path: &Path) -> std::io::Result<std::fs::File> {
    let mut o = std::fs::OpenOptions::new();
    o.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        o.custom_flags(libc::O_NONBLOCK | libc::O_NOFOLLOW);
    }
    let not_regular = || std::io::Error::from(std::io::ErrorKind::InvalidInput);
    let f = o.open(path).map_err(|e| {
        // A link at the last component, with O_NOFOLLOW.
        #[cfg(unix)]
        if e.raw_os_error() == Some(libc::ELOOP) {
            return not_regular();
        }
        e
    })?;
    if !f.metadata()?.is_file() {
        return Err(not_regular());
    }
    #[cfg(unix)]
    {
        // Back to blocking reads.
        use std::os::unix::io::AsRawFd;
        let fd = f.as_raw_fd();
        // SAFETY: `fd` is the open descriptor of `f`.
        unsafe {
            let flags = libc::fcntl(fd, libc::F_GETFL);
            if flags >= 0 {
                libc::fcntl(fd, libc::F_SETFL, flags & !libc::O_NONBLOCK);
            }
        }
    }
    Ok(f)
}

/// A file of a package folder: its package path and where to read it.
struct DirFile {
    key: String,
    path: std::path::PathBuf,
}

fn scan_dir(dir: &Path) -> Result<ScannedPackage, Report> {
    let fail = |p: &Path, e| unreadable(p, e);
    let root = std::fs::canonicalize(dir).map_err(|e| fail(dir, e))?;
    let mut problems = Vec::new();
    let mut files = Vec::new();
    let mut dirs = vec![root.clone()];
    while let Some(d) = dirs.pop() {
        for entry in std::fs::read_dir(&d).map_err(|e| fail(&d, e))? {
            let entry = entry.map_err(|e| fail(&d, e))?;
            let path = entry.path();
            let rel = path.strip_prefix(&root).unwrap_or(&path);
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
            let kind = entry.file_type().map_err(|e| fail(&path, e))?;
            if kind.is_dir() {
                dirs.push(path);
                continue;
            }
            let path = if kind.is_symlink() {
                // A link is read at its target, which must be in the
                // package.
                match std::fs::canonicalize(&path) {
                    Ok(t) if t.starts_with(&root) => t,
                    Ok(t) => {
                        problems.push(
                            Problem::new(
                                ErrorCode::PackageUnreadable,
                                format!(
                                    "`{key}` is a link to `{}`, outside the package. Copy the file into the package instead.",
                                    t.display()
                                ),
                            )
                            .file(&key),
                        );
                        continue;
                    }
                    Err(e) => {
                        problems.push(read_problem(&key, e));
                        continue;
                    }
                }
            } else {
                path
            };
            files.push(DirFile { key, path });
        }
    }
    files.sort_by(|a, b| a.key.cmp(&b.key));
    let mut listing = Listing::new(files.iter().map(|f| f.key.as_str()))?;
    let mut texts = BTreeMap::new();
    let mut assets = BTreeMap::new();
    let mut total = 0u64;
    let mut buf = vec![0; crate::source::CHUNK];
    for f in files {
        let class = listing.class(&f.key);
        let limit = size_limit(total);
        let read = open_regular(&f.path).and_then(|file| {
            let size = file.metadata()?.len();
            if size > limit {
                return Err(std::io::Error::from(std::io::ErrorKind::FileTooLarge));
            }
            let mut r = file.take(limit + 1);
            Ok(match class {
                Some((_, Class::Text)) => {
                    let mut b = Vec::new();
                    r.read_to_end(&mut b)?;
                    (b.len() as u64, Some(Ok(b)))
                }
                Some((_, Class::Asset)) => {
                    let mut info = InfoBuilder::new();
                    loop {
                        match r.read(&mut buf) {
                            Ok(0) => break,
                            Ok(n) => info.update(&buf[..n]),
                            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
                            Err(e) => return Err(e),
                        }
                    }
                    (info.size(), Some(Err(info.finish())))
                }
                // Not read: it only counts towards the package size.
                _ => (size, None),
            })
        });
        match read {
            Ok((size, _)) if size > limit => problems.push(too_large_problem(&f.key, limit)),
            Ok((size, data)) => {
                total += size;
                match (class, data) {
                    (Some((rel, _)), Some(Ok(b))) => {
                        texts.insert(rel, b);
                    }
                    (Some((rel, _)), Some(Err(info))) => {
                        assets.insert(
                            rel,
                            PackageAsset {
                                info,
                                source: AssetSource::File(f.path),
                            },
                        );
                    }
                    _ => {}
                }
            }
            Err(e) if e.kind() == std::io::ErrorKind::FileTooLarge => {
                problems.push(too_large_problem(&f.key, limit));
            }
            Err(e) if e.kind() == std::io::ErrorKind::InvalidInput => problems.push(
                Problem::new(
                    ErrorCode::PackageUnreadable,
                    format!(
                        "`{}` is not a regular file (a folder, pipe, socket, device, or a link that changed).",
                        f.key
                    ),
                )
                .file(&f.key),
            ),
            Err(e) => problems.push(read_problem(&f.key, e)),
        }
    }
    if !problems.is_empty() {
        return Err(Report { problems });
    }
    listing.finish(texts, assets)
}

fn read_problem(key: &str, e: std::io::Error) -> Problem {
    Problem::new(
        ErrorCode::PackageUnreadable,
        format!("`{key}` cannot be read: {e}."),
    )
    .file(key)
}

fn too_large_problem(key: &str, limit: u64) -> Problem {
    let message = if limit < MAX_FILE_BYTES {
        format!("The package is larger than {} MiB.", MAX_PACKAGE_BYTES >> 20)
    } else {
        format!("`{key}` is larger than {} MiB.", MAX_FILE_BYTES >> 20)
    };
    Problem::new(ErrorCode::PackageUnreadable, message).file(key)
}
