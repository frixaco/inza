//! `inza deck`: deck packages (new, check, import, export) and stored decks.

use std::collections::BTreeMap;
use std::io::{BufRead, IsTerminal};
use std::path::Path;
use std::process::ExitCode;

use inza_core::import::{DeckTarget, ImportPreview, MissingChoice, Pick, TargetMode};
use inza_core::sched::DueCounts;
use inza_core::{DeckEdit, DeckView, ExportOptions, ImportChoices, RecordStatus, deck as format};
use serde::Serialize;
use serde_json::json;

use crate::Ctx;
use crate::cli::{DeckCmd, PickArg, SchemaArg};
use crate::error::{Error, Result};
use crate::output::{Ansi, prompt, stdout_line};
use crate::text::{count, one_line, printable, short_value, table, truncate};

pub fn run(cx: &mut Ctx, c: DeckCmd) -> Result<ExitCode> {
    match c {
        DeckCmd::New {
            dir,
            id,
            title,
            force,
        } => new(cx, &dir, id, title, force)?,
        DeckCmd::Check { path } => return Ok(check(cx, &path)),
        // The schema is JSON already: the same text with or without --json.
        DeckCmd::Schema { file } => stdout_line(
            match file {
                SchemaArg::Deck => format::DECK_SCHEMA,
                SchemaArg::Notes => format::NOTES_SCHEMA,
            }
            .trim_end(),
        ),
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
            let ch = import_choices(choices, update, separate, conflicts, remove_missing)?;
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
            if [&title, &description, &language, &license, &preset]
                .iter()
                .all(|v| v.is_none())
            {
                return Err(Error::usage(
                    "nothing to change: give --title, --description, --language, --license, or --preset",
                ));
            }
            // An empty value clears an optional field.
            let opt = |v: Option<String>| v.map(|v| (!v.is_empty()).then_some(v));
            let edit = DeckEdit {
                title,
                description: opt(description),
                language: opt(language),
                license: opt(license),
                preset,
            };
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
    // Assets are read as a stream, not all into memory.
    let result = format::scan_path(path).map(|s| s.package);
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
            // Problems quote file names and content of the package.
            let list: Vec<String> = r
                .problems
                .iter()
                .map(|p| printable(&p.to_string()))
                .collect();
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

/// The import choices: --choices, then the flags on top.
fn import_choices(
    json: Option<String>,
    update: Option<String>,
    separate: Option<String>,
    conflicts: Option<PickArg>,
    remove_missing: bool,
) -> Result<ImportChoices> {
    let mut ch: ImportChoices = match json {
        Some(c) => serde_json::from_str(&c).map_err(|e| Error::usage(format!("--choices: {e}")))?,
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
    Ok(ch)
}

fn import(cx: &mut Ctx, path: &Path, ch: &ImportChoices, preview_only: bool, yes: bool) -> Result {
    let prepared = inza_core::import::prepare_path(path)?;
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
        // Only a person at a terminal is asked; elsewhere nothing changes.
        if preview_only || cx.out.json || !std::io::stdin().is_terminal() {
            let hint = if preview_only {
                ""
            } else {
                "\n\nNothing changed: run again with --yes to apply."
            };
            cx.out.emit(
                &NotApplied {
                    applied: false,
                    preview: &preview,
                },
                |a| format!("{}{hint}", preview_text(&preview, a)),
            );
            return Ok(());
        }
        stdout_line(preview_text(&preview, cx.out.ansi));
        if !confirm("\nApply this import?")? {
            stdout_line("Nothing changed.");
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
fn confirm(question: &str) -> Result<bool> {
    prompt(&format!("{question} [y/N] "));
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
            one_line(&p.title)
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
                    short_value(&c.learner, 40),
                    short_value(&c.package, 40)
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
    let opts = ExportOptions { include_personal };
    // Written next to `out`, then renamed: a full disk or a kill never
    // leaves a part of a package at `out` (a folder with some note files
    // would import as a deck without the others), nor destroys the file
    // that --force replaces.
    let name = out.file_name().ok_or_else(|| {
        Error::usage(format!(
            "{}: give a new folder or a .zip file",
            out.display()
        ))
    })?;
    let parent = out.parent().filter(|p| !p.as_os_str().is_empty());
    if !as_zip {
        parent
            .map_or(Ok(()), std::fs::create_dir_all)
            .map_err(|e| Error::io(out, e))?;
    }
    // A new name that nobody can guess, created here and only here: in a
    // shared folder such as /tmp, another user could place a link at a
    // known name and have the export write through it.
    let tmp = parent.unwrap_or(Path::new(".")).join(format!(
        ".{}.inza-export-{:016x}",
        name.to_string_lossy(),
        crate::random_u64()
    ));
    let zip_file = if as_zip {
        Some(
            std::fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&tmp)
                .map_err(|e| Error::io(&tmp, e))?,
        )
    } else {
        std::fs::create_dir(&tmp).map_err(|e| Error::io(&tmp, e))?;
        None
    };
    // Media streams from the store into the package, one chunk at a time.
    let write = || -> Result<usize, inza_core::Error> {
        let io = inza_core::Error::Io;
        let n = if let Some(f) = zip_file {
            let mut w = std::io::BufWriter::new(f);
            let n = s.export_zip_to(deck, &opts, &mut w)?;
            std::io::Write::flush(&mut w).map_err(io)?;
            n
        } else {
            let n = s.export_dir(deck, &opts, &tmp)?;
            // An empty folder at `out` is replaced.
            match std::fs::remove_dir(out) {
                Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(io(e)),
                _ => n,
            }
        };
        std::fs::rename(&tmp, out).map_err(io)?;
        Ok(n)
    };
    let files = match write() {
        Ok(n) => n,
        Err(e) => {
            let _ = if as_zip {
                std::fs::remove_file(&tmp)
            } else {
                std::fs::remove_dir_all(&tmp)
            };
            return Err(match e {
                inza_core::Error::Io(e) => Error::io(out, e),
                e => e.into(),
            });
        }
    };
    cx.out.emit(
        &json!({ "deck": deck, "out": out, "zip": as_zip, "files": files }),
        |_| {
            format!(
                "Exported {deck} to {} ({}).",
                out.display(),
                count(files, "file")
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
    let mut notes = s.deck_note_counts()?;
    let mut rows = Vec::new();
    for d in s.decks()? {
        if d.status == RecordStatus::Deleted || (d.status == RecordStatus::Archived && !archived) {
            continue;
        }
        rows.push(DeckRow {
            notes: notes.remove(&d.id).map_or(0, |n| n as usize),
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
