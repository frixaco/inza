//! `inza deck`: deck packages (new, check, import, export) and stored decks.

use std::collections::BTreeMap;
use std::io::{BufRead, IsTerminal, Write};
use std::path::Path;
use std::process::ExitCode;

use inza_core::import::{DeckTarget, ImportPreview, MissingChoice, Pick, TargetMode};
use inza_core::sched::DueCounts;
use inza_core::sync::types::Status;
use inza_core::{
    DeckEdit, DeckView, ExportOptions, ImportChoices, RecordStatus, deck as format, schema,
};
use serde::Serialize;
use serde_json::json;

use crate::Ctx;
use crate::cli::{DeckCmd, PickArg};
use crate::error::{Error, Result};
use crate::output::Ansi;
use crate::text::{count, table, truncate};

pub fn run(cx: &mut Ctx, c: DeckCmd) -> Result<ExitCode> {
    match c {
        DeckCmd::New {
            dir,
            id,
            title,
            force,
        } => new(cx, &dir, id, title, force)?,
        DeckCmd::Check { path } => return Ok(check(cx, &path)),
        DeckCmd::Import {
            path,
            preview,
            yes,
            update,
            separate,
            conflicts,
            remove_missing,
            choices,
        } => {
            let mut ch: ImportChoices = match choices {
                Some(c) => {
                    serde_json::from_str(&c).map_err(|e| Error::usage(format!("--choices: {e}")))?
                }
                None => ImportChoices::default(),
            };
            if let Some(deck_id) = update {
                ch.target = DeckTarget::Update {
                    deck_id: Some(deck_id),
                };
            }
            if let Some(id) = separate {
                ch.target = DeckTarget::Separate {
                    deck_id: (!id.is_empty()).then_some(id),
                };
            }
            if let Some(p) = conflicts {
                ch.all_conflicts = Some(match p {
                    PickArg::Learner => Pick::Learner,
                    PickArg::Package => Pick::Package,
                });
            }
            if remove_missing {
                ch.all_missing = Some(MissingChoice::Remove);
            }
            import(cx, &path, &ch, preview, yes)?;
        }
        DeckCmd::Export {
            deck,
            out,
            include_personal,
            zip,
            force,
        } => export(cx, &deck, &out, include_personal, zip, force)?,
        DeckCmd::List { archived } => list(cx, archived)?,
        DeckCmd::Create { id, title } => {
            let mut s = cx.store()?;
            let id = s.create_deck(Some(&id), &title)?;
            cx.out
                .emit(&json!({ "deck": id }), |_| format!("Created deck {id}."));
        }
        DeckCmd::Edit {
            deck,
            title,
            description,
            language,
            license,
            preset,
        } => {
            // An empty value clears an optional field.
            let opt = |v: Option<String>| v.map(|v| (!v.is_empty()).then_some(v));
            let edit = DeckEdit {
                title,
                description: opt(description),
                language: opt(language),
                license: opt(license),
                preset,
            };
            if edit.title.is_none()
                && edit.description.is_none()
                && edit.language.is_none()
                && edit.license.is_none()
                && edit.preset.is_none()
            {
                return Err(Error::usage(
                    "nothing to change: give --title, --description, --language, --license, or --preset",
                ));
            }
            let mut s = cx.store()?;
            s.edit_deck(&deck, &edit)?;
            let d = s.deck(&deck)?;
            cx.out.emit(&d, |_| format!("Changed {deck}."));
        }
        DeckCmd::Archive { deck } => {
            cx.store()?.archive_deck(&deck)?;
            cx.out.emit(&json!({ "archived": deck }), |_| {
                format!("Archived {deck}. `inza deck restore {deck}` brings it back.")
            });
        }
        DeckCmd::Restore { deck } => {
            cx.store()?.restore_deck(&deck)?;
            cx.out.emit(&json!({ "restored": deck }), |_| {
                format!("Restored {deck}.")
            });
        }
        DeckCmd::Delete { deck, yes } => {
            if !yes {
                return Err(Error::usage(format!(
                    "deleting {deck} needs --yes (answered cards are archived with their history; `inza undo` reverts the delete)"
                )));
            }
            cx.store()?.delete_deck(&deck)?;
            cx.out.emit(&json!({ "deleted": deck }), |_| {
                format!("Deleted {deck}. `inza undo` brings it back.")
            });
        }
    }
    Ok(ExitCode::SUCCESS)
}

fn new(cx: &mut Ctx, dir: &Path, id: Option<String>, title: Option<String>, force: bool) -> Result {
    let name = dir
        .file_name()
        .and_then(|n| n.to_str())
        .map(|n| n.trim().to_string())
        .filter(|n| !n.is_empty());
    let id = match id {
        Some(id) => id,
        None => {
            let name = name
                .as_deref()
                .ok_or_else(|| Error::usage("give the deck ID with --id author/name"))?;
            format!("me/{}", name.replace(char::is_whitespace, "-"))
        }
    };
    if inza_core::deck::check_id(&id).is_err() {
        return Err(Error::usage(format!(
            "deck ID `{id}`: use `author/name` without whitespace, `:`, `{{`, or `}}` (pass --id)"
        )));
    }
    let title = title
        .or(name)
        .ok_or_else(|| Error::usage("give the deck title with --title"))?;
    let not_empty = std::fs::read_dir(dir).is_ok_and(|mut d| d.next().is_some());
    if not_empty && !force {
        return Err(Error::usage(format!(
            "{} is not empty (--force writes into it)",
            dir.display()
        )));
    }
    let files = format::starter_deck(&id, &title);
    format::write_dir(dir, &files).map_err(|e| Error::io(dir, e))?;
    let names: Vec<&String> = files.keys().collect();
    cx.out
        .emit(&json!({ "dir": dir, "id": id, "files": names }), |_| {
            let mut s = format!("Created {} ({id}):\n", dir.display());
            for f in &names {
                s.push_str(&format!("  {f}\n"));
            }
            s.push_str(&format!(
                "\nEdit the notes, then run `inza deck check {}`.",
                dir.display()
            ));
            s
        });
    Ok(())
}

/// Loads a package folder or ZIP, reading only regular files: no link
/// that leads out of the package (DECK_DESIGN §11: an asset outside
/// `assets/` is invalid), no pipe or device. Else a hostile package could
/// make an import wait forever on a FIFO or `/dev/zero`, or copy a file
/// such as `~/.ssh/id_ed25519` into the account, where sync sends it to
/// the server. Each file is checked on the handle that reads it, so it
/// cannot be swapped for a link between the check and the read. A folder
/// has the size limits of a ZIP.
fn load_package(path: &Path) -> Result<format::Files, format::Report> {
    let problem = |file: Option<String>, message: String| format::Problem {
        code: format::ErrorCode::PackageUnreadable,
        file,
        note_id: None,
        note_index: None,
        field: None,
        line: None,
        column: None,
        message,
        fix: None,
    };
    let unreadable = |p: &Path, e: std::io::Error| format::Report {
        problems: vec![problem(
            None,
            format!("`{}` cannot be read: {e}.", p.display()),
        )],
    };
    let meta = std::fs::metadata(path).map_err(|e| unreadable(path, e))?;
    if !meta.is_dir() {
        let bytes =
            read_regular(path, format::MAX_PACKAGE_BYTES, false).map_err(|e| format::Report {
                problems: vec![problem(
                    None,
                    match e {
                        Unsafe::NotRegular => format!(
                            "`{}` is not a deck folder or a ZIP file (a pipe, socket, or device).",
                            path.display()
                        ),
                        Unsafe::TooLarge => format!(
                            "`{}` is larger than {} MiB.",
                            path.display(),
                            format::MAX_PACKAGE_BYTES >> 20
                        ),
                        Unsafe::Io(e) => format!("`{}` cannot be read: {e}.", path.display()),
                    },
                )],
            })?;
        return format::files_from_zip(&bytes);
    }
    let root = std::fs::canonicalize(path).map_err(|e| unreadable(path, e))?;
    let mut files = format::Files::new();
    let mut problems = Vec::new();
    let mut total = 0u64;
    let mut stack = vec![root.clone()];
    while let Some(dir) = stack.pop() {
        let entries = std::fs::read_dir(&dir).map_err(|e| unreadable(&dir, e))?;
        for entry in entries {
            let entry = entry.map_err(|e| unreadable(&dir, e))?;
            let p = entry.path();
            let rel = p.strip_prefix(&root).unwrap_or(&p);
            let Some(key) = rel
                .components()
                .map(|c| c.as_os_str().to_str())
                .collect::<Option<Vec<_>>>()
                .map(|parts| parts.join("/"))
            else {
                problems.push(problem(
                    None,
                    format!(
                        "`{}` has a file name that is not valid UTF-8.",
                        rel.display()
                    ),
                ));
                continue;
            };
            let ft = entry.file_type().map_err(|e| unreadable(&p, e))?;
            if ft.is_dir() {
                stack.push(p);
                continue;
            }
            // A link is read at its target, which must be in the package.
            let target = if ft.is_symlink() {
                match std::fs::canonicalize(&p) {
                    Ok(t) if !t.starts_with(&root) => {
                        problems.push(problem(
                            Some(key.clone()),
                            format!(
                                "`{key}` is a link to `{}`, outside the package. Copy the file into the package instead.",
                                t.display()
                            ),
                        ));
                        continue;
                    }
                    Ok(t) => t,
                    Err(e) => {
                        problems.push(problem(
                            Some(key.clone()),
                            format!("`{key}` cannot be read: {e}."),
                        ));
                        continue;
                    }
                }
            } else {
                p.clone()
            };
            let limit = format::MAX_FILE_BYTES.min(format::MAX_PACKAGE_BYTES - total);
            match read_regular(&target, limit, true) {
                Ok(bytes) => {
                    total += bytes.len() as u64;
                    files.insert(key, bytes);
                }
                Err(e) => problems.push(problem(
                    Some(key.clone()),
                    match e {
                        Unsafe::NotRegular => format!(
                            "`{key}` is not a regular file (a folder, pipe, socket, device, or a link that changed)."
                        ),
                        Unsafe::TooLarge if limit < format::MAX_FILE_BYTES => format!(
                            "The package is larger than {} MiB.",
                            format::MAX_PACKAGE_BYTES >> 20
                        ),
                        Unsafe::TooLarge => format!(
                            "`{key}` is larger than {} MiB.",
                            format::MAX_FILE_BYTES >> 20
                        ),
                        Unsafe::Io(e) => format!("`{key}` cannot be read: {e}."),
                    },
                )),
            }
        }
    }
    if problems.is_empty() {
        Ok(files)
    } else {
        Err(format::Report { problems })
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
fn read_regular(path: &Path, limit: u64, no_follow: bool) -> std::result::Result<Vec<u8>, Unsafe> {
    use std::io::Read;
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

/// Validates a package. Problems are the command's result, not an error:
/// they print on stdout, and the exit status is 1.
fn check(cx: &Ctx, path: &Path) -> ExitCode {
    #[derive(Serialize)]
    struct Check {
        valid: bool,
        #[serde(skip_serializing_if = "Option::is_none")]
        notes: Option<usize>,
        #[serde(skip_serializing_if = "Option::is_none")]
        cards: Option<usize>,
        problems: Vec<format::Problem>,
    }
    let result = load_package(path).and_then(|files| format::read_package(&files));
    let r = match result {
        Ok(p) => Check {
            valid: true,
            notes: Some(p.notes().count()),
            // A count only: `cards()` would build every card ID.
            cards: Some(p.notes().map(|n| n.variant_ids().len()).sum()),
            problems: Vec::new(),
        },
        Err(report) => Check {
            valid: false,
            notes: None,
            cards: None,
            problems: report.problems,
        },
    };
    cx.out.emit(&r, |a| {
        if r.valid {
            format!(
                "{}: {} ({}, {}).",
                path.display(),
                a.green("valid"),
                count(r.notes.unwrap_or(0), "note"),
                count(r.cards.unwrap_or(0), "card")
            )
        } else {
            let list: Vec<String> = r.problems.iter().map(|p| p.to_string()).collect();
            format!(
                "{}\n\n{}.",
                list.join("\n\n"),
                a.red(&count(r.problems.len(), "problem"))
            )
        }
    });
    if r.valid {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    }
}

fn import(cx: &mut Ctx, path: &Path, ch: &ImportChoices, preview_only: bool, yes: bool) -> Result {
    let prepared = inza_core::import::prepare(&load_package(path)?)?;
    let mut s = cx.store()?;
    #[derive(Serialize)]
    struct NotApplied<'a> {
        applied: bool,
        preview: &'a ImportPreview,
    }
    // `apply_import` plans the import again and returns its preview, so
    // with --yes a preview first would only double the work.
    if preview_only || !yes {
        let preview = s.preview_import(&prepared, ch)?;
        if preview_only {
            cx.out.emit(
                &NotApplied {
                    applied: false,
                    preview: &preview,
                },
                |a| preview_text(&preview, a),
            );
            return Ok(());
        }
        if cx.out.json || !std::io::stdin().is_terminal() {
            cx.out.emit(
                &NotApplied {
                    applied: false,
                    preview: &preview,
                },
                |a| {
                    format!(
                        "{}\n\nNothing changed: run again with --yes to apply.",
                        preview_text(&preview, a)
                    )
                },
            );
            return Ok(());
        }
        crate::output::stdout_line(preview_text(&preview, cx.out.ansi));
        if !confirm("\nApply this import?")? {
            crate::output::stdout_line("Nothing changed.");
            return Ok(());
        }
    }
    let report = s.apply_import(&prepared, ch)?;
    #[derive(Serialize)]
    struct Applied<'a> {
        applied: bool,
        deck: &'a str,
        preview: &'a ImportPreview,
    }
    let p = &report.preview;
    cx.out.emit(
        &Applied {
            applied: true,
            deck: &report.deck_id,
            preview: p,
        },
        |_| {
            format!(
                "Imported {}: {} added, {} updated, {} new.\nRun `inza sync` to send it to your other devices.",
                report.deck_id,
                count(p.added.len(), "note"),
                p.updated.len(),
                count(p.cards.new.len(), "card")
            )
        },
    );
    Ok(())
}

/// Asks a yes/no question on the terminal; no is the default.
pub fn confirm(question: &str) -> Result<bool> {
    print!("{question} [y/N] ");
    std::io::stdout().flush().ok();
    let mut l = String::new();
    std::io::stdin()
        .lock()
        .read_line(&mut l)
        .map_err(|e| Error::io(Path::new("<stdin>"), e))?;
    Ok(matches!(
        l.trim().to_ascii_lowercase().as_str(),
        "y" | "yes"
    ))
}

fn short_json(v: &serde_json::Value) -> String {
    let s = match v {
        serde_json::Value::String(s) => format!("\"{s}\""),
        other => other.to_string(),
    };
    truncate(&s.replace('\n', " "), 40)
}

fn bytes(n: u64) -> String {
    match n {
        n if n < 1024 => format!("{n} B"),
        n if n < 1024 * 1024 => format!("{:.1} KiB", n as f64 / 1024.0),
        n => format!("{:.1} MiB", n as f64 / (1024.0 * 1024.0)),
    }
}

/// The import preview of DECK_DESIGN §11, step 2.
fn preview_text(p: &ImportPreview, a: Ansi) -> String {
    let t = &p.target;
    let target = match t.mode {
        TargetMode::New => format!("as a new deck {}", t.deck_id),
        TargetMode::Update => format!("as an update of {}", t.deck_id),
        TargetMode::Separate => format!("as a separate deck {}", t.deck_id),
    };
    let mut out = vec![
        format!(
            "{} {} \"{}\" {target}",
            a.bold("Import"),
            p.package_id,
            crate::text::one_line(&p.title)
        ),
        format!(
            "  Notes: {} added · {} updated · {} unchanged · {} missing from the package · {} you deleted",
            p.added.len(),
            p.updated.len(),
            p.unchanged.len(),
            p.missing.len(),
            p.deleted.len()
        ),
        format!(
            "  Cards: {} new · {} kept · {} restored · {} archived · {} deleted",
            p.cards.new.len(),
            p.cards.kept.len(),
            p.cards.restored.len(),
            p.cards.archived.len(),
            p.cards.deleted.len()
        ),
    ];
    let size = |v: &[inza_core::import::AssetChange]| v.iter().map(|x| x.size).sum::<u64>();
    let ac = &p.assets;
    if !(ac.added.is_empty() && ac.replaced.is_empty() && ac.removed.is_empty()) {
        out.push(format!(
            "  Media: {} added ({}) · {} replaced ({}) · {} removed",
            ac.added.len(),
            bytes(size(&ac.added)),
            ac.replaced.len(),
            bytes(size(&ac.replaced)),
            ac.removed.len()
        ));
    }
    if t.title_differs {
        out.push(a.yellow(&format!(
            "  The package title differs from the title of the stored deck {0}: the decks may be unrelated. `--update {0}` updates it instead.",
            p.package_id
        )));
    }
    let conflicts: Vec<String> = p
        .updated
        .iter()
        .chain(&p.learner_created)
        .flat_map(|u| {
            u.conflicts.iter().map(move |c| {
                let keep = match c.chosen {
                    Pick::Learner => "yours",
                    Pick::Package => "the package's",
                };
                format!(
                    "  {} {}: yours {} | package {} → keeping {keep}",
                    u.note_id,
                    c.field,
                    short_json(&c.learner),
                    short_json(&c.package)
                )
            })
        })
        .collect();
    if !conflicts.is_empty() {
        out.push(String::new());
        out.push(format!(
            "{} (choose with --conflicts or --choices):",
            a.bold(&count(conflicts.len(), "conflict"))
        ));
        out.extend(conflicts);
    }
    let type_changes: Vec<String> = p
        .updated
        .iter()
        .filter_map(|u| {
            u.type_change
                .as_ref()
                .map(|tc| format!("  {}: {} → {}", u.note_id, tc.from, tc.to))
        })
        .collect();
    if !type_changes.is_empty() {
        out.push(String::new());
        out.push(a.bold("Note type changes:"));
        out.extend(type_changes);
    }
    if !p.missing.is_empty() {
        out.push(String::new());
        out.push(format!(
            "{} (--remove-missing moves them to the archive, except remembered ones):",
            a.bold("Missing from the package")
        ));
        for m in &p.missing {
            let choice = match m.choice {
                MissingChoice::Keep => "keep",
                MissingChoice::Remove => "remove",
            };
            let remembered = if m.remembered { " (remembered)" } else { "" };
            out.push(format!("  {}: {choice}{remembered}", m.note_id));
        }
    }
    if !p.renames.is_empty() {
        out.push(String::new());
        out.push(a.bold("Possible renames:"));
        for r in &p.renames {
            let what = if r.accepted {
                "history moves"
            } else {
                "rejected"
            };
            out.push(format!("  {} → {} ({what})", r.old_note, r.new_note));
        }
    }
    if !p.deleted.is_empty() {
        out.push(String::new());
        out.push(format!(
            "{} (skipped; `restore_deleted` in --choices adds them back):",
            a.bold("Notes you deleted")
        ));
        out.push(format!("  {}", p.deleted.join(", ")));
    }
    out.join("\n")
}

fn export(
    cx: &mut Ctx,
    deck: &str,
    out: &Path,
    include_personal: bool,
    zip: bool,
    force: bool,
) -> Result {
    let as_zip = zip
        || out
            .extension()
            .is_some_and(|e| e.eq_ignore_ascii_case("zip"));
    if as_zip {
        if out.exists() && !force {
            return Err(Error::usage(format!(
                "{} exists (--force replaces it)",
                out.display()
            )));
        }
    } else if std::fs::read_dir(out).is_ok_and(|mut d| d.next().is_some()) {
        // Old note files left in the folder would import as part of the
        // deck.
        return Err(Error::usage(format!(
            "{} is not empty: export into a new folder",
            out.display()
        )));
    }
    let s = cx.store()?;
    let files = s.export_files(deck, &ExportOptions { include_personal })?;
    if as_zip {
        std::fs::write(out, format::files_to_zip(&files)).map_err(|e| Error::io(out, e))?;
    } else {
        format::write_dir(out, &files).map_err(|e| Error::io(out, e))?;
    }
    cx.out.emit(
        &json!({ "deck": deck, "out": out, "zip": as_zip, "files": files.len() }),
        |_| {
            format!(
                "Exported {deck} to {} ({}).",
                out.display(),
                count(files.len(), "file")
            )
        },
    );
    Ok(())
}

#[derive(Serialize)]
struct DeckRow {
    #[serde(flatten)]
    deck: DeckView,
    notes: usize,
    due: DueCounts,
}

fn list(cx: &mut Ctx, archived: bool) -> Result {
    let mut s = cx.store()?;
    // One read of the notes and one queue for all decks: per-deck reads
    // grow with decks × cards.
    let mut due: BTreeMap<String, DueCounts> = s
        .deck_counts()?
        .into_iter()
        .map(|c| (c.deck_id, c.counts))
        .collect();
    let mut notes: BTreeMap<String, usize> = BTreeMap::new();
    for (id, r) in s
        .device()
        .records(schema::NOTE)
        .map_err(inza_core::Error::from)?
    {
        if r.status == Status::Live
            && let Some((deck, _)) = schema::parse_note_id(&id)
        {
            *notes.entry(deck).or_default() += 1;
        }
    }
    let mut rows = Vec::new();
    for d in s.decks()? {
        if d.status == RecordStatus::Deleted || (d.status == RecordStatus::Archived && !archived) {
            continue;
        }
        rows.push(DeckRow {
            notes: notes.remove(&d.id).unwrap_or(0),
            // An archived deck is out of study: nothing is due.
            due: due.remove(&d.id).unwrap_or_default(),
            deck: d,
        });
    }
    cx.out.emit(&rows, |a| {
        if rows.is_empty() {
            return "No decks. Create one with `inza deck new DIR`, then `inza deck import DIR`."
                .into();
        }
        let cells: Vec<Vec<String>> = rows
            .iter()
            .map(|r| {
                let status = if r.deck.status == RecordStatus::Archived {
                    " (archived)"
                } else {
                    ""
                };
                vec![
                    r.deck.id.clone(),
                    format!("{}{status}", truncate(&r.deck.title, 40)),
                    r.notes.to_string(),
                    format!("{} / {} / {}", r.due.new, r.due.learning, r.due.review),
                ]
            })
            .collect();
        table(
            &["DECK", "TITLE", "NOTES", "DUE NEW / LEARN / REVIEW"],
            &cells,
            a,
        )
    });
    Ok(())
}
