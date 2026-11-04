//! Export (DECK §11 Source of truth): a stored deck, with learner edits and
//! learner notes, written as a package keeps every deck, note, cloze, and
//! mask ID; `personal` only when the learner includes it.

mod common;

use std::collections::BTreeSet;

use common::*;
use inza_core::{ExportOptions, ImportChoices, Store};

const NOTES: &str = r#"
  - {id: r, type: prompt_response, prompt: front, answer: back, reverse: back}
  - {id: z, type: cloze, text: '<span data-cloze="c3">A</span> and <span data-cloze="c1">B</span>'}
  - id: o
    type: occlusion
    image: {src: assets/images/i.webp, alt: An image}
    masks:
      - {id: m-b, answer: B, shapes: [{kind: rect, x: 0, y: 0, w: 1, h: 1}]}
      - {id: m-a, answer: A, shapes: [{kind: ellipse, x: 0, y: 0, w: 1, h: 1}]}
"#;

/// `(note key, [card IDs in card order])` of every live note of a deck.
fn identities(s: &Store, deck: &str) -> BTreeSet<(String, Vec<String>)> {
    s.deck_notes(deck, false)
        .unwrap()
        .into_iter()
        .map(|n| {
            let cards = s
                .note_cards(&n.key)
                .unwrap()
                .into_iter()
                .map(|c| c.id)
                .collect();
            (n.key, cards)
        })
        .collect()
}

#[test]
fn export_keeps_every_id_and_personal_only_on_request() {
    let (mut s, _clock) = new_store();
    let mut files = package("t/exp", "Export", NOTES);
    files.insert("assets/images/i.webp".into(), image_bytes());
    import(&mut s, &files, &ImportChoices::default());
    // Learner changes: an edit with `personal`, and an own note.
    let mut n = s.note("t/exp:r").unwrap().note;
    n.personal = Some(vec![inza_core::deck::Part::html("my mnemonic")]);
    s.edit_note("t/exp:r", n, &Default::default(), &Default::default())
        .unwrap();
    set_answer(&mut s, "t/exp:r", "learner back");
    s.create_note(
        "t/exp",
        cloze("own", r#"<span data-cloze="k9">x</span>"#),
        &Default::default(),
    )
    .unwrap();
    let ids = identities(&s, "t/exp");
    assert!(ids.contains(&(
        "t/exp:o".to_string(),
        vec!["t/exp:o:m-b".to_string(), "t/exp:o:m-a".to_string()]
    )));
    assert!(ids.contains(&(
        "t/exp:z".to_string(),
        vec!["t/exp:z:c3".to_string(), "t/exp:z:c1".to_string()]
    )));

    for include_personal in [false, true] {
        let out = s
            .export_files("t/exp", &ExportOptions { include_personal })
            .unwrap();
        let (mut fresh, _c) = new_store();
        let r = import(&mut fresh, &out, &ImportChoices::default());
        assert_eq!(r.deck_id, "t/exp");
        assert_eq!(identities(&fresh, "t/exp"), ids);
        assert_eq!(fresh.deck("t/exp").unwrap().title, "Export");
        let personal = fresh.note("t/exp:r").unwrap().note.personal;
        assert_eq!(personal.is_some(), include_personal);
        // The export has the learner's answer, not the package base.
        assert_eq!(answer_of(&fresh, "t/exp:r"), "learner back");
        assert!(fresh.missing_media().unwrap().is_empty());
    }

    // The export imports back into the same deck without changing cards.
    // The learner's own note has no base: one whole-note conflict.
    let out = s.export_files("t/exp", &Default::default()).unwrap();
    let pv = s
        .preview_import(&prepare(&out), &ImportChoices::default())
        .unwrap();
    assert!(pv.added.is_empty() && pv.updated.is_empty(), "{pv:#?}");
    let created: Vec<&str> = pv
        .learner_created
        .iter()
        .map(|u| u.note_id.as_str())
        .collect();
    assert_eq!(created, ["own"]);
    assert!(pv.cards.new.is_empty() && pv.cards.archived.is_empty() && pv.cards.deleted.is_empty());
    s.apply_import(&prepare(&out), &ImportChoices::default())
        .unwrap();
    assert_eq!(identities(&s, "t/exp"), ids);
    assert!(s.note("t/exp:r").unwrap().note.personal.is_some());
}

fn temp_dir(name: &str) -> std::path::PathBuf {
    let d = std::env::temp_dir().join(format!("inza-core-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

/// A deck with two media files, one of them larger than a stream chunk.
fn media_deck() -> inza_core::deck::Files {
    let mut files = package(
        "t/m",
        "Media",
        r#"
  - id: a
    type: prompt_response
    prompt:
      - html: A
        media: [{kind: audio, src: assets/audio/a.mp3}]
    answer: a
  - id: o
    type: occlusion
    image: {src: assets/images/i.webp, alt: An image}
    masks:
      - {id: m, answer: M, shapes: [{kind: rect, x: 0, y: 0, w: 1, h: 1}]}
"#,
    );
    files.insert("assets/images/i.webp".into(), image_bytes());
    let audio: Vec<u8> = (0..300_000u32).map(|i| (i * 7 + i / 255) as u8).collect();
    files.insert("assets/audio/a.mp3".into(), audio);
    files
}

/// The streamed exports (a ZIP to a writer, a folder) are the in-memory
/// export; a deck imported from a folder or a ZIP file has the media
/// bytes of the package.
#[test]
fn streamed_import_and_export_match_the_in_memory_ones() {
    let dir = temp_dir("stream");
    let files = media_deck();
    let pkg = dir.join("pkg");
    inza_core::deck::write_dir(&pkg, &files).unwrap();
    let zip = dir.join("pkg.zip");
    std::fs::write(&zip, inza_core::deck::files_to_zip(&files)).unwrap();
    for path in [&pkg, &zip] {
        let (mut s, _c) = new_store();
        let p = inza_core::import::prepare_path(path).unwrap();
        // The same as in memory, but for where the bytes are.
        let unsourced = |p: &inza_core::PreparedImport| {
            let mut p = p.clone();
            for a in p.assets.values_mut() {
                a.source = None;
            }
            p
        };
        assert_eq!(unsourced(&p), unsourced(&prepare(&files)));
        s.apply_import(&p, &ImportChoices::default()).unwrap();
        for (k, bytes) in files.iter().filter(|(k, _)| k.starts_with("assets/")) {
            let a = s.asset_blob("t/m", k).unwrap().unwrap();
            assert!(
                s.get_media(&a.sha256).unwrap().as_ref() == Some(bytes),
                "{k}"
            );
        }
        let want = s.export_files("t/m", &Default::default()).unwrap();
        let mut w = std::io::Cursor::new(Vec::new());
        let n = s.export_zip_to("t/m", &Default::default(), &mut w).unwrap();
        assert_eq!(n, want.len());
        let got = inza_core::deck::files_from_zip(w.get_ref()).unwrap();
        assert!(got == want);
        let out = dir.join(format!("out-{}", path.extension().is_some()));
        assert_eq!(
            s.export_dir("t/m", &Default::default(), &out).unwrap(),
            want.len()
        );
        assert!(inza_core::deck::load_dir(&out).unwrap() == want);
    }
    let _ = std::fs::remove_dir_all(&dir);
}

/// A file that changes between prepare and apply fails the apply, and the
/// import writes nothing (one transaction): no deck, no blob.
#[test]
fn a_package_file_changed_after_prepare_writes_nothing() {
    let dir = temp_dir("changed");
    let files = media_deck();
    inza_core::deck::write_dir(&dir, &files).unwrap();
    let p = inza_core::import::prepare_path(&dir).unwrap();
    std::fs::write(dir.join("assets/audio/a.mp3"), b"other bytes").unwrap();
    let (mut s, _c) = new_store();
    let e = s.apply_import(&p, &ImportChoices::default()).unwrap_err();
    assert!(e.to_string().contains("assets/audio/a.mp3"), "{e}");
    assert!(s.decks().unwrap().is_empty());
    assert_eq!(s.media_status().unwrap().local, 0);
    let _ = std::fs::remove_dir_all(&dir);
}

/// Folder packages built in memory (the web app's folder import) have the
/// size limits of a ZIP.
#[test]
fn in_memory_packages_have_the_size_limits() {
    let mut files = media_deck();
    files.insert(
        "assets/audio/big.mp3".into(),
        vec![0; inza_core::deck::MAX_FILE_BYTES as usize + 1],
    );
    let Err(inza_core::Error::Deck(r)) = inza_core::import::prepare_files(files) else {
        panic!("a file over the limit")
    };
    assert_eq!(r.problems[0].file.as_deref(), Some("assets/audio/big.mp3"));
}

/// A store from before keeps `core_media` WITHOUT ROWID; opening it moves
/// the blobs into the rowid table once, and they read back.
#[test]
fn an_old_media_table_moves_to_rowids() {
    let dir = temp_dir("migrate");
    let path = dir.join("inza.db");
    let blob: Vec<u8> = (0..200_000u32).map(|i| i as u8).collect();
    let sha = inza_core::codec::hex(&inza_core::sync::types::sha256(&blob));
    {
        let c = rusqlite::Connection::open(&path).unwrap();
        c.execute_batch(
            "CREATE TABLE core_media(sha256 BLOB PRIMARY KEY NOT NULL, bytes BLOB NOT NULL) WITHOUT ROWID",
        )
        .unwrap();
        c.execute(
            "INSERT INTO core_media VALUES (?1, ?2)",
            rusqlite::params![inza_core::sync::types::sha256(&blob).to_vec(), blob],
        )
        .unwrap();
    }
    for _ in 0..2 {
        let s = Store::open_path(&path).unwrap();
        assert_eq!(s.get_media(&sha).unwrap().as_ref(), Some(&blob));
        let mut out = Vec::new();
        assert!(s.read_media(&sha, &mut out).unwrap());
        assert!(out == blob);
        let sql: String = s
            .device()
            .connection()
            .query_row(
                "SELECT sql FROM sqlite_schema WHERE name='core_media'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert!(!sql.contains("WITHOUT ROWID"), "{sql}");
    }
    let _ = std::fs::remove_dir_all(&dir);
}

/// The asset map of a note comes from sync, where any device (or a broken
/// build) may have written it. A key that is not one of the note's media
/// paths, such as `../../x`, is refused by the validator, and an export
/// never writes it: an export to a folder writes only inside the folder.
#[test]
fn an_asset_path_from_sync_never_leaves_the_export_folder() {
    use inza_core::schema::{NOTE, note as nf};
    use inza_core::sync::types::RecordKey;
    let dir = temp_dir("escape");
    let (mut s, _c) = new_store();
    import(&mut s, &media_deck(), &ImportChoices::default());
    let key = RecordKey::new(NOTE, "t/m:a");
    let mut assets = s.note("t/m:a").unwrap().assets;
    let a = assets["assets/audio/a.mp3"].clone();
    assets.insert("../../escape.txt".into(), a);
    let body = s
        .device()
        .edit_body(
            &key,
            vec![(nf::ASSETS, inza_core::model::encode_assets(&assets))],
        )
        .unwrap();
    assert!(matches!(
        s.device_mut().commit(vec![body.clone()], false),
        Err(inza_core::sync::Error::Rejected(_))
    ));
    s.device_mut().config_mut().check_commits = false;
    s.device_mut().commit(vec![body], false).unwrap();
    let out = dir.join("a").join("b");
    s.export_dir("t/m", &Default::default(), &out).unwrap();
    assert!(!dir.join("escape.txt").exists());
    assert!(!dir.join("a").join("escape.txt").exists());
    let zip = s.export_zip("t/m", &Default::default()).unwrap();
    let files = inza_core::deck::files_from_zip(&zip).unwrap();
    assert!(
        files.keys().all(|k| !k.contains("..")),
        "{:?}",
        files.keys()
    );
    let _ = std::fs::remove_dir_all(&dir);
}
