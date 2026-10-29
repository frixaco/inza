//! `inza`: the Inza command line. Its `--help` output is the
//! documentation (ABOUT.md, Server and agent access).

mod cli;
mod net;
mod profile;
mod text;

use std::collections::BTreeMap;
use std::io::{BufRead, IsTerminal, Write};
use std::path::{Path, PathBuf};
use std::time::Instant;

use clap::{CommandFactory, Parser};
use inza_core::api;
use inza_core::deck;
use inza_core::{ImportChoices, Store};
use serde_json::{Map, Value, json};

use cli::*;
use profile::Profile;

/// A failure: a message, and the JSON form for `--json`.
struct Fail {
    msg: String,
    json: Value,
    code: i32,
}

impl From<String> for Fail {
    fn from(msg: String) -> Self {
        Fail {
            json: json!({"kind": "error", "message": msg}),
            msg,
            code: 1,
        }
    }
}

impl From<&str> for Fail {
    fn from(m: &str) -> Self {
        Fail::from(m.to_string())
    }
}

impl From<inza_core::Error> for Fail {
    fn from(e: inza_core::Error) -> Self {
        Fail {
            msg: e.to_string(),
            json: api::error_json(&e),
            code: 1,
        }
    }
}

impl From<deck::Report> for Fail {
    fn from(r: deck::Report) -> Self {
        Fail::from(inza_core::Error::Deck(r))
    }
}

type R<T = ()> = Result<T, Fail>;

fn main() {
    let a = Cli::parse();
    let json = a.json;
    match run(a) {
        Ok(()) => {}
        Err(f) => {
            if json {
                println!(
                    "{}",
                    serde_json::to_string_pretty(&json!({"error": f.json})).unwrap_or_default()
                );
            } else {
                eprintln!("error: {}", f.msg);
            }
            std::process::exit(f.code);
        }
    }
}

struct Ctx {
    json: bool,
    profile: Profile,
}

impl Ctx {
    fn print(&self, v: &Value, human: impl FnOnce() -> String) {
        if self.json {
            println!("{}", serde_json::to_string_pretty(v).unwrap_or_default());
        } else {
            let s = human();
            if !s.is_empty() {
                println!("{}", s.trim_end());
            }
        }
    }

    fn store(&self) -> R<Store> {
        Ok(self.profile.store()?)
    }
}

fn call(s: &mut Store, op: &str, args: Value) -> R<Value> {
    Ok(api::call(s, op, &args)?)
}

fn run(a: Cli) -> R {
    let profile = Profile::open(a.data_dir.clone(), &a.profile, a.server.clone())?;
    let mut cx = Ctx {
        json: a.json,
        profile,
    };
    match a.command {
        Cmd::Deck { command } => deck_cmd(&mut cx, command),
        Cmd::Note { command } => note_cmd(&mut cx, command),
        Cmd::Help { topic } => help(&cx, (!topic.is_empty()).then(|| topic.join(" "))),
        Cmd::Login {
            client_id,
            account,
            token,
        } => login(&mut cx, client_id, account, token),
        Cmd::Logout => {
            let p = &mut cx.profile;
            p.cfg.access_token = None;
            p.cfg.refresh_token = None;
            p.cfg.expires_at = None;
            p.save()?;
            cx.print(&json!({"signed_out": true}), || "Signed out.".into());
            Ok(())
        }
        Cmd::Status => status(&mut cx),
        Cmd::Sync => {
            let mut s = cx.store()?;
            let r = net::sync(&mut cx.profile, &mut s)?;
            cx.print(&r, || {
                let mut t = format!(
                    "Synced with {}. Media: {} uploaded, {} downloaded.",
                    cx.profile.server().unwrap_or_default(),
                    r["media_uploaded"],
                    r["media_downloaded"]
                );
                if r["open_conflicts"].as_u64().unwrap_or(0) > 0 {
                    t.push_str(&format!(
                        "\n{} open conflicts: run `inza conflicts`.",
                        r["open_conflicts"]
                    ));
                }
                if r["rejected"].as_u64().unwrap_or(0) > 0 {
                    t.push_str(&format!(
                        "\n{} changes were rejected by the server: run `inza conflicts`.",
                        r["rejected"]
                    ));
                }
                t
            });
            Ok(())
        }
        Cmd::Study {
            deck,
            tag,
            card,
            grade,
            show_back,
        } => study(&mut cx, deck, tag, card, grade, show_back),
        Cmd::Tags { command } => tags(&mut cx, command),
        Cmd::Stats { deck, tag, days } => {
            let mut s = cx.store()?;
            let v = call(
                &mut s,
                "stats",
                json!({"filter": {"decks": deck, "tags": tag}, "days": days}),
            )?;
            cx.print(&v, || text::stats(&v));
            Ok(())
        }
        Cmd::Conflicts { command } => conflicts(&mut cx, command),
        Cmd::Settings { command } => settings(&mut cx, command),
        Cmd::Undo => {
            let mut s = cx.store()?;
            let label = call(&mut s, "undo", json!({}))?;
            cx.print(&json!({"undone": label}), || {
                format!("Undone: {}", label.as_str().unwrap_or(""))
            });
            Ok(())
        }
    }
}

// ---- help ----

fn help(cx: &Ctx, topic: Option<String>) -> R {
    let Some(t) = topic else {
        let topics: Vec<Value> = deck::help_topics()
            .iter()
            .map(|t| json!({"name": t.name, "summary": t.summary}))
            .collect();
        cx.print(&json!({"topics": topics}), || {
            let mut s = String::from("Deck format topics. Run `inza help <topic>`:\n\n");
            for t in deck::help_topics() {
                s.push_str(&format!("  {:<16} {}\n", t.name, t.summary));
            }
            s.push_str("\nCommands: run `inza --help` or `inza <command> --help`.\n");
            s
        });
        return Ok(());
    };
    if let Some(h) = deck::help_topic(&t) {
        cx.print(
            &json!({"topic": h.name, "summary": h.summary, "text": h.text}),
            || h.text.to_string(),
        );
        return Ok(());
    }
    // A command name: its help.
    let mut cur = Cli::command();
    let mut matched = true;
    for n in t.split_whitespace() {
        match cur.find_subcommand(n).cloned() {
            Some(sc) => cur = sc,
            None => {
                matched = false;
                break;
            }
        }
    }
    if matched {
        let h = cur.render_long_help().to_string();
        cx.print(&json!({"command": t, "text": h}), || h.clone());
        return Ok(());
    }
    let names: Vec<&str> = deck::help_topics().iter().map(|t| t.name).collect();
    Err(format!(
        "no help topic or command `{t}`. Topics: {}",
        names.join(", ")
    )
    .into())
}

// ---- account ----

fn login(
    cx: &mut Ctx,
    client_id: Option<String>,
    account: Option<String>,
    token: Option<String>,
) -> R {
    let me = if let Some(t) = token {
        cx.profile
            .set_token(&json!({"access_token": t}), None, None)?;
        let me = net::account_info(&mut cx.profile)?;
        cx.profile.cfg.account = me["account"].as_str().map(str::to_string);
        cx.profile.save()?;
        me
    } else {
        net::login(&mut cx.profile, client_id, account, cx.json)?
    };
    let server = cx.profile.server()?;
    cx.print(&json!({"account": me["account"], "server": server}), || {
        format!(
            "Signed in to {server} as {}. Run `inza sync` to sync this device.",
            me["account"].as_str().unwrap_or("?")
        )
    });
    Ok(())
}

fn status(cx: &mut Ctx) -> R {
    let s = cx.store()?;
    let st = s.device().state().map_err(|e| e.to_string())?;
    let unsent = s.device().unacked().map_err(|e| e.to_string())?;
    let p = &cx.profile;
    let v = json!({
        "data_dir": p.dir, "server": p.server()?, "account": p.cfg.account, "signed_in": p.cfg.access_token.is_some(),
        "device_id": st.device_id.to_string(), "cursor": st.cursor, "unsent_changes": unsent,
    });
    cx.print(&v, || {
        format!(
            "Data:     {}\nServer:   {}\nAccount:  {}\nDevice:   {}\nUnsent:   {} changes",
            p.dir.display(),
            v["server"].as_str().unwrap_or(""),
            p.cfg
                .account
                .as_deref()
                .unwrap_or("(not signed in: run `inza login`)"),
            v["device_id"].as_str().unwrap_or(""),
            unsent
        )
    });
    Ok(())
}

// ---- decks ----

fn deck_cmd(cx: &mut Ctx, c: DeckCmd) -> R {
    match c {
        DeckCmd::New {
            dir,
            id,
            title,
            force,
        } => {
            if dir.exists()
                && std::fs::read_dir(&dir)
                    .map(|mut d| d.next().is_some())
                    .unwrap_or(false)
                && !force
            {
                return Err(format!(
                    "{} is not empty (use --force to write into it)",
                    dir.display()
                )
                .into());
            }
            let id = id.unwrap_or_else(|| {
                let name = dir
                    .file_name()
                    .and_then(|n| n.to_str())
                    .unwrap_or("deck")
                    .to_string();
                format!("me/{}", name.replace(char::is_whitespace, "-"))
            });
            let title = title.unwrap_or_else(|| {
                dir.file_name()
                    .and_then(|n| n.to_str())
                    .unwrap_or("My deck")
                    .to_string()
            });
            let files = deck::starter_deck(&id, &title);
            deck::write_dir(&dir, &files).map_err(|e| format!("{}: {e}", dir.display()))?;
            let names: Vec<&String> = files.keys().collect();
            cx.print(&json!({"dir": dir, "id": id, "files": names}), || {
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
        DeckCmd::Check { path } => {
            let report = match deck::load_path(&path) {
                Ok(files) => deck::check_package(&files),
                Err(r) => r,
            };
            if cx.json {
                println!("{}", report.to_json());
            } else if report.is_ok() {
                let n = deck::read_package(&deck::load_path(&path)?)
                    .map(|p| (p.notes().count(), p.cards().len()))
                    .unwrap_or((0, 0));
                println!("{}: valid ({} notes, {} cards).", path.display(), n.0, n.1);
            } else {
                println!("{report}");
                println!("\n{} problems.", report.problems.len());
            }
            if !report.is_ok() {
                std::process::exit(1);
            }
            Ok(())
        }
        DeckCmd::Import {
            path,
            preview,
            yes,
            update,
            separate,
            separate_id,
            conflicts,
            remove_missing,
            choices,
        } => {
            let prepared = inza_core::import::prepare_path(&path)?;
            let mut ch: ImportChoices = match choices {
                Some(c) => serde_json::from_str(&c).map_err(|e| format!("--choices: {e}"))?,
                None => ImportChoices::default(),
            };
            if let Some(d) = update {
                ch.target = inza_core::import::DeckTarget::Update { deck_id: d };
            }
            if separate || separate_id.is_some() {
                ch.target = inza_core::import::DeckTarget::Separate {
                    deck_id: separate_id,
                };
            }
            if let Some(c) = conflicts {
                ch.all_conflicts = Some(match c {
                    PickArg::Learner => inza_core::import::Pick::Learner,
                    PickArg::Package => inza_core::import::Pick::Package,
                });
            }
            if remove_missing {
                ch.all_missing = Some(inza_core::import::MissingChoice::Remove);
            }
            let mut s = cx.store()?;
            let pv = s.preview_import(&prepared, &ch)?;
            let pvj = serde_json::to_value(&pv).unwrap_or_default();
            if preview {
                cx.print(&json!({"preview": pvj, "applied": false}), || {
                    text::import_preview(&pvj)
                });
                return Ok(());
            }
            if !yes {
                if cx.json || !std::io::stdin().is_terminal() {
                    cx.print(&json!({"preview": pvj, "applied": false, "message": "not applied: pass --yes to apply"}), || {
                        format!("{}\n\nNot applied: run again with --yes to apply.", text::import_preview(&pvj))
                    });
                    return Ok(());
                }
                println!("{}", text::import_preview(&pvj));
                if !confirm("Apply this import?")? {
                    println!("Nothing changed.");
                    return Ok(());
                }
            }
            let rep = s.apply_import(&prepared, &ch)?;
            let v = serde_json::to_value(&rep).unwrap_or_default();
            cx.print(&json!({"applied": true, "report": v}), || {
                format!(
                    "Imported into {}: {} added, {} updated. Run `inza sync` to send it to your other devices.",
                    rep.deck_id,
                    rep.preview.added.len(),
                    rep.preview.updated.len()
                )
            });
            Ok(())
        }
        DeckCmd::Export {
            deck: id,
            out,
            include_personal,
            zip,
        } => {
            let s = cx.store()?;
            let opts = inza_core::ExportOptions { include_personal };
            let as_zip = zip
                || out
                    .extension()
                    .is_some_and(|e| e.eq_ignore_ascii_case("zip"));
            let files = s.export_files(&id, &opts)?;
            if as_zip {
                std::fs::write(&out, deck::files_to_zip(&files))
                    .map_err(|e| format!("{}: {e}", out.display()))?;
            } else {
                deck::write_dir(&out, &files).map_err(|e| format!("{}: {e}", out.display()))?;
            }
            cx.print(
                &json!({"deck": id, "out": out, "zip": as_zip, "files": files.len()}),
                || {
                    format!(
                        "Exported {id} to {} ({} files).",
                        out.display(),
                        files.len()
                    )
                },
            );
            Ok(())
        }
        DeckCmd::List => {
            let mut s = cx.store()?;
            let decks = call(&mut s, "decks", json!({}))?;
            let mut rows = Vec::new();
            for d in decks.as_array().cloned().unwrap_or_default() {
                let id = d["id"].as_str().unwrap_or_default().to_string();
                let notes = call(&mut s, "deck_notes", json!({"id": id}))?
                    .as_array()
                    .map_or(0, Vec::len);
                let counts = call(
                    &mut s,
                    "stats",
                    json!({"filter": {"decks": [id]}, "days": 1}),
                )?;
                let mut d = d.clone();
                d["notes"] = json!(notes);
                d["due"] = counts["due"].clone();
                rows.push(d);
            }
            let v = Value::Array(rows);
            cx.print(&v, || text::decks(&v));
            Ok(())
        }
        DeckCmd::Create { id, title } => {
            let mut s = cx.store()?;
            let id = call(&mut s, "create_deck", json!({"id": id, "title": title}))?;
            cx.print(&json!({"deck": id}), || {
                format!("Created deck {}.", id.as_str().unwrap_or(""))
            });
            Ok(())
        }
        DeckCmd::Rename { deck: id, title } => {
            let mut s = cx.store()?;
            call(
                &mut s,
                "edit_deck",
                json!({"id": id, "edit": {"title": title}}),
            )?;
            cx.print(&json!({"deck": id, "title": title}), || {
                format!("Renamed {id} to \"{title}\".")
            });
            Ok(())
        }
        DeckCmd::Delete { deck: id, yes } => {
            let mut s = cx.store()?;
            if !yes {
                return Err(format!("deleting {id} needs --yes (answered cards are archived with their history; `inza undo` reverts)").into());
            }
            call(&mut s, "delete_deck", json!({"id": id}))?;
            cx.print(&json!({"deleted": id}), || {
                format!("Deleted {id}. `inza undo` brings it back.")
            });
            Ok(())
        }
    }
}

fn confirm(q: &str) -> R<bool> {
    print!("{q} [y/N] ");
    std::io::stdout().flush().ok();
    let mut l = String::new();
    std::io::stdin()
        .lock()
        .read_line(&mut l)
        .map_err(|e| e.to_string())?;
    Ok(matches!(
        l.trim().to_ascii_lowercase().as_str(),
        "y" | "yes"
    ))
}

// ---- notes ----

/// Reads note text: a file, `-` for stdin, or inline.
fn note_source(file: Option<PathBuf>, inline: Option<String>) -> R<(String, Option<PathBuf>)> {
    match (file, inline) {
        (_, Some(t)) => Ok((t, None)),
        (Some(f), None) if f.as_os_str() == "-" => {
            let mut s = String::new();
            std::io::Read::read_to_string(&mut std::io::stdin(), &mut s)
                .map_err(|e| e.to_string())?;
            Ok((s, None))
        }
        (Some(f), None) => {
            let t = std::fs::read_to_string(&f).map_err(|e| format!("{}: {e}", f.display()))?;
            Ok((t, f.parent().map(Path::to_path_buf)))
        }
        (None, None) => {
            Err("give the note as a FILE, `-` for stdin, or --note '<yaml or json>'".into())
        }
    }
}

/// Parses one note in the deck format (YAML or JSON; one note, or a note
/// file with one note) with the package parser, so problems read like
/// `inza deck check`.
fn parse_note(text: &str, default_id: Option<&str>) -> R<deck::Note> {
    let t = text.trim();
    // JSON, or YAML (a YAML flow mapping also starts with `{`).
    let yaml = match serde_json::from_str::<Value>(t) {
        Ok(mut v) if v.is_object() => {
            if v.get("id").is_none() {
                v["id"] =
                    json!(default_id.map_or_else(|| format!("n-{:x}", rand_u64()), str::to_string));
            }
            v.to_string()
        }
        _ => {
            // YAML without `id`: give it one (or the default).
            let id = default_id.map_or_else(|| format!("n-{:x}", rand_u64()), str::to_string);
            let has_id = |y: &str| {
                y.lines().any(|l| l.trim_start().starts_with("id:"))
                    || y.contains("{id:")
                    || y.contains(", id:")
            };
            if t.starts_with("notes:") || has_id(t) {
                t.to_string()
            } else if let Some(rest) = t.strip_prefix('{') {
                format!("{{id: \"{id}\", {rest}")
            } else {
                format!("id: \"{id}\"\n{t}")
            }
        }
    };
    let file = if yaml.starts_with("notes:") {
        yaml
    } else {
        let mut f = String::from("notes:\n");
        for (i, line) in yaml.lines().enumerate() {
            f.push_str(if i == 0 { "  - " } else { "    " });
            f.push_str(line);
            f.push('\n');
        }
        f
    };
    let mut nf =
        deck::parse_note_file("note.yaml", &file).map_err(|problems| deck::Report { problems })?;
    if nf.notes.len() != 1 {
        return Err(format!("expected one note, found {}", nf.notes.len()).into());
    }
    let mut n = nf.notes.remove(0);
    if n.id.is_empty()
        && let Some(d) = default_id
    {
        n.id = d.to_string();
    }
    Ok(n)
}

fn rand_u64() -> u64 {
    use std::hash::{BuildHasher, Hasher};
    let mut h = std::collections::hash_map::RandomState::new().build_hasher();
    h.write_u128(
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos()),
    );
    h.finish() >> 16
}

/// Stores the files the note's media names (relative to `base`) and
/// returns their asset map. Paths the account already has are left out.
fn note_assets(s: &mut Store, n: &deck::Note, base: Option<&Path>) -> R<Value> {
    let mut m = Map::new();
    let Some(base) = base else {
        return Ok(Value::Object(m));
    };
    for src in inza_core::ops::note_media_srcs(n) {
        let p = base.join(&src);
        if let Ok(bytes) = std::fs::read(&p) {
            let a = s.add_asset(&bytes)?;
            m.insert(src, serde_json::to_value(a).unwrap_or_default());
        }
    }
    Ok(Value::Object(m))
}

fn note_cmd(cx: &mut Ctx, c: NoteCmd) -> R {
    match c {
        NoteCmd::Add {
            deck: d,
            file,
            note,
            assets_dir,
        } => {
            let (t, base) = note_source(file, note)?;
            let n = parse_note(&t, None)?;
            let mut s = cx.store()?;
            let assets = note_assets(&mut s, &n, assets_dir.as_deref().or(base.as_deref()))?;
            let key = call(
                &mut s,
                "create_note",
                json!({"deck": d, "note": n, "assets": assets}),
            )?;
            let k = key.as_str().unwrap_or_default().to_string();
            let cards = call(&mut s, "note_cards", json!({"key": k}))?;
            cx.print(&json!({"key": k, "cards": cards}), || {
                format!(
                    "Added {k} ({} cards).",
                    cards.as_array().map_or(0, Vec::len)
                )
            });
            Ok(())
        }
        NoteCmd::Edit {
            key,
            file,
            note,
            set,
            assets_dir,
        } => {
            let mut s = cx.store()?;
            let cur = call(&mut s, "note", json!({"key": key}))?;
            let note_id = cur["note_id"].as_str().unwrap_or_default().to_string();
            let (n, base) = if set.is_empty() {
                let (t, base) = note_source(file, note)?;
                (parse_note(&t, Some(&note_id))?, base)
            } else {
                let mut v = cur["note"].clone();
                for kv in &set {
                    let (k, val) = kv
                        .split_once('=')
                        .ok_or_else(|| format!("--set {kv}: use FIELD=VALUE"))?;
                    if k == "id" || k == "type" {
                        return Err(format!(
                            "--set cannot change `{k}`; give the whole note instead"
                        )
                        .into());
                    }
                    v[k] = serde_json::from_str(val)
                        .unwrap_or_else(|_| Value::String(val.to_string()));
                }
                (parse_note(&v.to_string(), Some(&note_id))?, None)
            };
            if n.id != note_id {
                return Err(format!(
                    "the note ID is `{note_id}`; a different ID is a new note (`inza note add`)"
                )
                .into());
            }
            let assets = note_assets(&mut s, &n, assets_dir.as_deref().or(base.as_deref()))?;
            let changes = call(
                &mut s,
                "edit_note",
                json!({"key": key, "note": n, "assets": assets}),
            )?;
            cx.print(&json!({"key": key, "cards": changes}), || {
                text::card_changes(&format!("Edited {key}."), &changes)
            });
            Ok(())
        }
        NoteCmd::Rm { keys } => {
            let mut s = cx.store()?;
            let mut out = Vec::new();
            for k in &keys {
                out.push(
                    json!({"key": k, "cards": call(&mut s, "delete_note", json!({"key": k}))?}),
                );
            }
            cx.print(&Value::Array(out.clone()), || {
                out.iter()
                    .map(|o| {
                        text::card_changes(
                            &format!("Deleted {}.", o["key"].as_str().unwrap_or("")),
                            &o["cards"],
                        )
                    })
                    .collect::<Vec<_>>()
                    .join("\n")
            });
            Ok(())
        }
        NoteCmd::List {
            deck: d,
            tag,
            archived,
        } => {
            let mut s = cx.store()?;
            let notes = call(
                &mut s,
                "deck_notes",
                json!({"id": d, "include_archived": archived}),
            )?;
            let notes: Vec<Value> = notes
                .as_array()
                .cloned()
                .unwrap_or_default()
                .into_iter()
                .filter(|n| {
                    tag.as_ref().is_none_or(|t| {
                        n["note"]["tags"].as_array().is_some_and(|ts| {
                            ts.iter()
                                .filter_map(Value::as_str)
                                .any(|x| x == t || x.starts_with(&format!("{t}/")))
                        })
                    })
                })
                .collect();
            let v = Value::Array(notes);
            cx.print(&v, || text::notes(&v));
            Ok(())
        }
        NoteCmd::Show { key } => {
            let mut s = cx.store()?;
            let n = call(&mut s, "note", json!({"key": key}))?;
            let cards = call(&mut s, "note_cards", json!({"key": key}))?;
            let v = json!({"note": n, "cards": cards});
            cx.print(&v, || {
                match serde_json::from_value::<deck::Note>(n["note"].clone()) {
                    Ok(note) => {
                        let y = deck::write_note_file(
                            &[note],
                            &deck::WriteOptions {
                                include_personal: true,
                            },
                        );
                        format!("# {key} ({})\n{y}", n["status"].as_str().unwrap_or(""))
                    }
                    Err(_) => serde_json::to_string_pretty(&n).unwrap_or_default(),
                }
            });
            Ok(())
        }
    }
}

// ---- tags ----

fn tags(cx: &mut Ctx, c: Option<TagsCmd>) -> R {
    let mut s = cx.store()?;
    match c {
        None | Some(TagsCmd::List) => {
            let v = call(&mut s, "tags", json!({}))?;
            let rows: Vec<Value> = v
                .as_array()
                .cloned()
                .unwrap_or_default()
                .into_iter()
                .map(|p| json!({"tag": p[0], "notes": p[1]}))
                .collect();
            let v = Value::Array(rows);
            cx.print(&v, || {
                v.as_array()
                    .map(|a| {
                        a.iter()
                            .map(|r| {
                                format!("{:<32} {}", r["tag"].as_str().unwrap_or(""), r["notes"])
                            })
                            .collect::<Vec<_>>()
                            .join("\n")
                    })
                    .filter(|s| !s.is_empty())
                    .unwrap_or_else(|| "No tags.".into())
            });
        }
        Some(TagsCmd::Add { notes, tags }) => {
            call(&mut s, "change_tags", json!({"notes": notes, "add": tags}))?;
            cx.print(&json!({"notes": notes, "added": tags}), || {
                format!("Added {} to {} notes.", tags.join(", "), notes.len())
            });
        }
        Some(TagsCmd::Remove { notes, tags }) => {
            call(
                &mut s,
                "change_tags",
                json!({"notes": notes, "remove": tags}),
            )?;
            cx.print(&json!({"notes": notes, "removed": tags}), || {
                format!("Removed {} from {} notes.", tags.join(", "), notes.len())
            });
        }
        Some(TagsCmd::Rename { from, to }) => {
            let n = call(&mut s, "rename_tag", json!({"from": from, "to": to}))?;
            cx.print(&json!({"from": from, "to": to, "notes_changed": n}), || {
                format!("Renamed {from} to {to} on {n} notes.")
            });
        }
    }
    Ok(())
}

// ---- study ----

fn study(
    cx: &mut Ctx,
    deck_: Vec<String>,
    tag: Vec<String>,
    card: Option<String>,
    grade: Option<u32>,
    show_back: bool,
) -> R {
    let mut s = cx.store()?;
    let filter = json!({"decks": deck_, "tags": tag});
    // Non-interactive: one answer, or one card as JSON.
    if let Some(g) = grade {
        let card = match card {
            Some(c) => c,
            None => call(&mut s, "next_card", json!({"filter": filter}))?["card_id"]
                .as_str()
                .ok_or("nothing is due")?
                .to_string(),
        };
        let r = call(
            &mut s,
            "answer",
            json!({"card": card, "grade": g, "filter": filter}),
        )?;
        cx.print(&r, || {
            format!(
                "Answered {card}: {}. Next due {}.",
                grade_name(g),
                text::due(&r["schedule"])
            )
        });
        return Ok(());
    }
    if cx.json || card.is_some() || !std::io::stdin().is_terminal() {
        let entry = match card {
            Some(c) => json!({"card_id": c}),
            None => call(&mut s, "next_card", json!({"filter": filter}))?,
        };
        let counts = call(&mut s, "queue", json!({"filter": filter}))?["counts"].clone();
        if entry.is_null() {
            cx.print(&json!({"card": null, "counts": counts}), || {
                "Nothing is due. Well done.".into()
            });
            return Ok(());
        }
        let id = entry["card_id"].as_str().unwrap_or_default().to_string();
        let front = call(&mut s, "show_card", json!({"card": id}))?;
        let mut v = json!({"card_id": id, "counts": counts, "front": text::card(&front["card"])});
        if show_back {
            let back = call(&mut s, "show_card", json!({"card": id, "back": true}))?;
            v["back"] = json!(text::card(&back["card"]));
        }
        cx.print(&v, || {
            let mut t = format!("{}\n\n{}", id, v["front"].as_str().unwrap_or(""));
            if let Some(b) = v["back"].as_str() {
                t.push_str(&format!("\n\n--- answer ---\n{b}"));
            }
            t.push_str(&format!(
                "\n\nGrade it with: inza study --card '{id}' --grade 1|2|3|4"
            ));
            t
        });
        return Ok(());
    }
    // The interactive loop.
    let stdin = std::io::stdin();
    let mut lines = stdin.lock().lines();
    let mut done = 0;
    loop {
        let entry = call(&mut s, "next_card", json!({"filter": filter}))?;
        if entry.is_null() {
            println!("\nNothing more is due. {done} cards studied.");
            return Ok(());
        }
        let counts = call(&mut s, "queue", json!({"filter": filter}))?["counts"].clone();
        let id = entry["card_id"].as_str().unwrap_or_default().to_string();
        let front = call(&mut s, "show_card", json!({"card": id}))?;
        let started = Instant::now();
        println!(
            "\n\x1b[2m{} new · {} learning · {} review — {}\x1b[0m",
            counts["new"],
            counts["learning"],
            counts["review"],
            front["deck_title"].as_str().unwrap_or("")
        );
        println!("{}\n", text::card(&front["card"]));
        let has_input = front["card"].to_string().contains("\"input\"")
            || front["card"].to_string().contains("typed_input");
        let typed = if has_input {
            print!("Type the answer: ");
            std::io::stdout().flush().ok();
            match lines.next() {
                Some(Ok(l)) => Some(l),
                _ => return Ok(()),
            }
        } else {
            print!("\x1b[2m[Enter] show answer · q quit\x1b[0m ");
            std::io::stdout().flush().ok();
            match lines.next() {
                Some(Ok(l)) if l.trim() == "q" => return Ok(()),
                Some(Ok(_)) => None,
                _ => return Ok(()),
            }
        };
        let back = call(&mut s, "show_card", json!({"card": id, "back": true}))?;
        println!("\n{}\n", text::card(&back["card"]));
        if let Some(t) = typed {
            for slot in back["card"]["typed"]
                .as_array()
                .cloned()
                .unwrap_or_default()
            {
                if let Some(exp) = slot["expected"].as_str() {
                    let c = call(
                        &mut s,
                        "compare_typed",
                        json!({"typed": t, "expected": exp}),
                    )?;
                    let ok = c["correct"].as_bool().unwrap_or(false);
                    println!("You typed: {t}  {}", if ok { "✓ correct" } else { "✗" });
                    if !ok {
                        println!("Expected:  {exp}");
                    }
                }
            }
        }
        let g = loop {
            print!(
                "\x1b[1m1\x1b[0m Again  \x1b[1m2\x1b[0m Hard  \x1b[1m3\x1b[0m Good  \x1b[1m4\x1b[0m Easy  · u undo · q quit: "
            );
            std::io::stdout().flush().ok();
            match lines.next() {
                Some(Ok(l)) => match l.trim() {
                    "q" => return Ok(()),
                    "u" => break 0,
                    x => match x.parse::<u32>() {
                        Ok(n @ 1..=4) => break n,
                        _ => continue,
                    },
                },
                _ => return Ok(()),
            }
        };
        if g == 0 {
            match call(&mut s, "undo", json!({})) {
                Ok(l) => println!("Undone: {}", l.as_str().unwrap_or("")),
                Err(e) => println!("{}", e.msg),
            }
            continue;
        }
        let ms = started.elapsed().as_millis().min(u32::MAX as u128) as u32;
        let r = call(
            &mut s,
            "answer",
            json!({"card": id, "grade": g, "duration_ms": ms, "filter": filter}),
        )?;
        println!(
            "\x1b[2m{} · next {}\x1b[0m",
            grade_name(g),
            text::due(&r["schedule"])
        );
        done += 1;
    }
}

fn grade_name(g: u32) -> &'static str {
    match g {
        1 => "Again",
        2 => "Hard",
        3 => "Good",
        _ => "Easy",
    }
}

// ---- conflicts ----

fn conflicts(cx: &mut Ctx, c: Option<ConflictsCmd>) -> R {
    let mut s = cx.store()?;
    match c {
        None | Some(ConflictsCmd::List { all: false }) => {
            let v = call(&mut s, "issues", json!({}))?;
            cx.print(&v, || text::conflicts(&v));
        }
        Some(ConflictsCmd::List { all: true }) => {
            let v = call(&mut s, "conflicts", json!({"open_only": false}))?;
            cx.print(&json!({"conflicts": v, "rejected": []}), || {
                text::conflicts(&json!({"conflicts": v, "rejected": []}))
            });
        }
        Some(ConflictsCmd::Resolve {
            id,
            keep,
            field,
            value,
            restore,
        }) => {
            let all = call(&mut s, "conflicts", json!({"open_only": false}))?;
            let c = all
                .as_array()
                .and_then(|a| {
                    a.iter()
                        .find(|c| c["id"].as_str().is_some_and(|x| x.starts_with(&id)))
                        .cloned()
                })
                .ok_or_else(|| format!("no conflict {id}; run `inza conflicts`"))?;
            let mut choices = BTreeMap::new();
            for f in c["fields"].as_array().cloned().unwrap_or_default() {
                let fid = f["field_id"].as_u64().unwrap_or(0);
                if field
                    .as_ref()
                    .is_some_and(|x| x != f["name"].as_str().unwrap_or("") && *x != fid.to_string())
                {
                    continue;
                }
                let choice = match (&value, keep) {
                    (Some(v), _) => {
                        json!({"value": {"value": serde_json::from_str::<Value>(v).unwrap_or_else(|_| Value::String(v.clone()))}})
                    }
                    (None, KeepArg::Current) => json!("current"),
                    (None, KeepArg::Proposed) => json!("proposed"),
                };
                choices.insert(fid.to_string(), choice);
            }
            if choices.is_empty() && !restore {
                return Err("no field of the conflict matches --field".into());
            }
            let cid = c["id"].as_str().unwrap_or_default().to_string();
            call(
                &mut s,
                "resolve_conflict",
                json!({"id": cid, "choices": choices, "restore": restore}),
            )?;
            cx.print(&json!({"resolved": cid}), || {
                format!("Resolved {cid}. Run `inza sync` to send it.")
            });
        }
    }
    Ok(())
}

// ---- settings ----

/// Sets `key` (a field name anywhere in `v`) to `value`.
fn set_path(v: &mut Value, key: &str, value: Value) -> bool {
    if let Some(o) = v.as_object_mut() {
        if let Some(slot) = o.get_mut(key) {
            *slot = value;
            return true;
        }
        for sub in o.values_mut() {
            if sub.is_object() && set_path(sub, key, value.clone()) {
                return true;
            }
        }
    }
    false
}

fn settings(cx: &mut Ctx, c: Option<SettingsCmd>) -> R {
    let mut s = cx.store()?;
    match c {
        None | Some(SettingsCmd::Show { deck: None }) => {
            let v = call(&mut s, "user_settings", json!({}))?;
            cx.print(&v, || text::kv("Account settings", &v));
        }
        Some(SettingsCmd::Show { deck: Some(d) }) => {
            let v = call(&mut s, "deck_preset", json!({"id": d}))?;
            cx.print(&v, || {
                text::kv(
                    &format!(
                        "Study settings of {d} (preset {})",
                        v["id"].as_str().unwrap_or("")
                    ),
                    &v,
                )
            });
        }
        Some(SettingsCmd::Set { deck, values }) => {
            let (mut v, op, arg) = match &deck {
                Some(d) => (
                    call(&mut s, "deck_preset", json!({"id": d}))?,
                    "set_preset",
                    "preset",
                ),
                None => (
                    call(&mut s, "user_settings", json!({}))?,
                    "set_user_settings",
                    "settings",
                ),
            };
            for kv in &values {
                let (k, val) = kv
                    .split_once('=')
                    .ok_or_else(|| format!("{kv}: use KEY=VALUE"))?;
                let val =
                    serde_json::from_str(val).unwrap_or_else(|_| Value::String(val.to_string()));
                if !set_path(&mut v, k, val) {
                    return Err(format!(
                        "unknown setting `{k}`; run `inza settings{}` for the names",
                        deck.as_ref()
                            .map(|d| format!(" show --deck {d}"))
                            .unwrap_or_default()
                    )
                    .into());
                }
            }
            call(&mut s, op, json!({arg: v}))?;
            cx.print(&v, || text::kv("Saved. Run `inza sync` to send it.", &v));
        }
    }
    Ok(())
}
