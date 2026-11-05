//! The command line. Every command's `--help` is complete, with examples:
//! the help output is the documentation (ABOUT.md, Server and agent
//! access).

use std::path::PathBuf;

use clap::{Args, Parser, Subcommand, ValueEnum};

const ABOUT: &str = "Inza: spaced repetition for people and AI agents. Write decks, study, and manage your account from a terminal.";

const LONG_ABOUT: &str = "\
Inza: spaced repetition for people and AI agents.

`inza` works on a local store: a full replica of your account on this
machine. `inza sync` exchanges changes with your Inza server. `deck new`,
`deck check`, `deck schema`, and `help` read and write only files: they need
no store and no account.

Decks use the Open Deck format: plain YAML with safe HTML. Learn it from:
  inza deck new my-deck      a starter deck with one example of each note type
  inza deck check my-deck    every problem, with its file, line, note, field, and fix
  inza help                  the format topics; `inza help cloze` shows one
  inza deck schema notes     the JSON Schema, for an editor

IDs: a deck ID is `author/name`; a note key is `<deck>:<note>`, such as
`me/chem:oxygen`; a card ID is `<deck>:<note>:<variant>`, such as
`me/rust:ownership:c1`. The forward card of a prompt_response note has the
empty variant, so its ID ends in `:` (`me/chem:oxygen:`).

Every command takes --json for output that programs and agents read. An error
with --json prints {\"error\": {\"kind\", \"message\", \"problems\"?}} on stdout.
Kinds: usage (change the arguments as the message says), not_found, invalid
(the change breaks a rule of the store), deck (deck format problems, listed in
`problems`), io, storage (the local store), network, auth (run `inza login`),
update_required, nothing_due, nothing_to_undo, and the core's decode, sync,
scheduler (such as too few reviews for `inza optimize`), and render.
Exit status: 0 on success; 1 on an error, and when `deck check` finds
problems; 2 when the arguments do not parse (a `usage` error with --json).";

const AFTER: &str = "\
Getting started:
  inza deck new spanish --id me/spanish --title \"Spanish verbs\"
  inza deck check spanish
  inza deck import spanish --yes
  inza study

With a server:
  inza login --server https://inza.example.com
  inza sync

Profiles: each profile has its own local store and sign-in. Use --profile NAME
(or INZA_PROFILE) or --data-dir DIR (or INZA_DATA_DIR).

Environment:
  INZA_SERVER     the server URL (default: the one `inza login` saved)
  INZA_PROFILE    the profile name (default: default)
  INZA_DATA_DIR   the profile directory
  INZA_CLIENT_ID  the OAuth client ID for `inza login`
  NO_COLOR        plain text, even on a terminal";

#[derive(Parser)]
#[command(
    name = "inza",
    version,
    about = ABOUT,
    long_about = LONG_ABOUT,
    after_long_help = AFTER,
    disable_help_subcommand = true,
    propagate_version = true,
    max_term_width = 100
)]
pub struct Cli {
    /// Print JSON instead of text.
    #[arg(long, global = true)]
    pub json: bool,
    /// The profile: a separate local store and sign-in.
    #[arg(
        long,
        global = true,
        env = "INZA_PROFILE",
        default_value = "default",
        value_name = "NAME"
    )]
    pub profile: String,
    /// The profile directory (default: `profiles/<profile>` in the
    /// platform's data directory; `inza status` shows it).
    #[arg(long, global = true, env = "INZA_DATA_DIR", value_name = "DIR")]
    pub data_dir: Option<PathBuf>,
    /// The server URL for this run. `inza login` saves it in the profile.
    #[arg(long, global = true, env = "INZA_SERVER", value_name = "URL")]
    pub server: Option<String>,
    #[command(subcommand)]
    pub command: Cmd,
}

#[derive(Subcommand)]
pub enum Cmd {
    /// Create, check, import, export, list, and change decks; print the schemas.
    #[command(after_long_help = "\
Examples:
  inza deck new kana --id me/kana --title Kana
  inza deck check kana --json
  inza deck schema notes > notes.schema.json
  inza deck import kana --preview
  inza deck import kana --yes
  inza deck export me/kana kana-export.zip
  inza deck list")]
    Deck {
        #[command(subcommand)]
        command: DeckCmd,
    },
    /// Add, change, delete, archive, list, and show notes.
    #[command(after_long_help = "\
A note is YAML or JSON in the deck format (`inza help notes`): in a file, on
stdin (`-`), or inline with --note.

Examples:
  inza note add me/chem --note '{id: oxygen, type: prompt_response, prompt: Symbol for oxygen?, answer: O}'
  inza note add me/chem note.yaml
  inza note edit me/chem:oxygen --set 'answer=O (atomic number 8)'
  inza note show me/chem:oxygen
  inza note delete me/chem:oxygen
  inza note list me/chem --tag elements")]
    Note {
        #[command(subcommand)]
        command: NoteCmd,
    },
    /// List, show, suspend, bury, reschedule, and reposition cards; delete history.
    #[command(after_long_help = "\
Examples:
  inza card list --deck me/kana --state due
  inza card show 'me/chem:oxygen:' --back
  inza card history 'me/chem:oxygen:'
  inza card suspend me/rust:ownership:c1 me/rust:ownership:c2
  inza card set-due 'me/chem:oxygen:' --days 3-7
  inza card forget 'me/chem:oxygen:'")]
    Card {
        #[command(subcommand)]
        command: CardCmd,
    },
    /// Study due cards: show the front, reveal, grade 1–4.
    #[command(
        long_about = "\
Studies due cards. In a terminal it is interactive: the front shows, Enter
reveals the answer (for a typed answer, type it first), then grade:

  1 Again   2 Hard   3 Good (or Enter)   4 Easy
  b bury   s suspend   u undo the last answer, bury, or suspend of this
  session   q quit
  Before the reveal: h shows the hint (Enter alone at a typed answer); at a
  typed answer, only q works, since the other keys are text

Each grade shows the interval it gives. Without a terminal, or with --json or
--card, it prints one card and exits. With --grade it answers one card (--card,
or the next due card) and exits. Agents use the pair:
`inza study --json --show-back`, then `inza study --card ID --grade N`.",
        after_long_help = "\
Examples:
  inza study
  inza study --deck me/kana --tag hiragana
  inza study --json --show-back
  inza study --card 'me/chem:oxygen:' --grade good"
    )]
    Study(StudyArgs),
    /// List, add, remove, and rename tags.
    #[command(after_long_help = "\
Tags are hierarchical: `jlpt/n5` is a child of `jlpt`, and a tag includes its
children. A tag has no whitespace and no empty level (`inza help tags`).

Examples:
  inza tags
  inza tags add --note me/kana:a --note me/kana:i hiragana/vowels
  inza tags remove --note me/kana:a todo
  inza tags rename jlpt jp/jlpt")]
    Tags {
        #[command(subcommand)]
        command: Option<TagsCmd>,
    },
    /// Show card counts, due cards, today's reviews, the streak, a heatmap of
    /// recent weeks, retention, and a forecast.
    #[command(
        long_about = "\
Show card counts, due cards, today's reviews, the streak, a heatmap of
recent weeks, retention, and a forecast.

The streak is the days in a row, back from today, with at least one review;
today counts once it has one. The heatmap shows the last 22 weeks: a column
per week, Monday at the top, today at the end of the last column. Its heat
is the quartile of your own days with reviews: `·` none, `░ ▒ ▓ █` from
fewer to more (grey squares on a colour terminal, today on orange).

--json adds `reviews_per_day` (one year to today, oldest first: `day` is the
day number since 1970-01-01 at your day boundary, and `reviews`),
`streak_days`, and `total_reviews` (all reviews).",
        after_long_help = "Examples:\n  inza stats\n  inza stats --deck me/kana --days 14 --json"
    )]
    Stats {
        /// Only cards of this deck (repeat for several).
        #[arg(long, value_name = "DECK")]
        deck: Vec<String>,
        /// Only cards of notes with this tag or a child of it (repeat: any
        /// may match).
        #[arg(long)]
        tag: Vec<String>,
        /// Days in the forecast.
        #[arg(long, default_value_t = 30, value_parser = clap::value_parser!(u32).range(1..=3650))]
        days: u32,
    },
    /// Show and resolve sync conflicts and changes the server rejected.
    #[command(
        long_about = "\
When two devices change the same field differently, the first to sync wins on
the server and the other value becomes a conflict. Nothing is lost: both
values are kept until you choose. `inza conflicts` also lists changes that the
server rejected, with the reason.",
        after_long_help = "\
Examples:
  inza conflicts
  inza conflicts list --all --json
  inza conflicts resolve 3fa2 --keep proposed
  inza conflicts resolve 3fa2 --field answer --value 'O (oxygen)'"
    )]
    Conflicts {
        #[command(subcommand)]
        command: Option<ConflictsCmd>,
    },
    /// Show and change account settings and deck study settings.
    #[command(
        long_about = "\
Account settings apply on every device: timezone, day_start_hour,
learn_ahead_mins, new_per_day, reviews_per_day, new_cards_ignore_review_limit,
load_balancing, typed_answers.

Deck study settings belong to the deck's preset, which other decks can share
(`inza deck edit DECK --preset NAME` gives a deck its own): new_per_day,
reviews_per_day, learning_steps_mins, relearning_steps_mins,
maximum_interval_days, desired_retention, leech_threshold, leech_action,
bury_new, bury_reviews, bury_interday_learning, autoplay, name, and the queue
order (order.new_gather, order.review_order, order.new_review_mix,
order.interday_learning_mix). `inza optimize` sets the FSRS parameters.

`set` takes KEY=VALUE. VALUE is JSON when it parses as JSON, else text.",
        after_long_help = "\
Examples:
  inza settings
  inza settings show --deck me/kana
  inza settings set timezone=Europe/Berlin day_start_hour=4
  inza settings set --deck me/kana new_per_day=10 bury_new=true
  inza settings set --deck me/kana 'learning_steps_mins=[1, 10, 60]'"
    )]
    Settings {
        #[command(subcommand)]
        command: Option<SettingsCmd>,
    },
    /// Train the FSRS parameters of a deck's preset on your review history.
    #[command(
        long_about = "\
Trains FSRS parameters on the review history of every deck that uses the
deck's preset. The new parameters are kept only when they predict your
reviews better, and then sync to every device.",
        after_long_help = "Examples:\n  inza optimize me/kana"
    )]
    Optimize {
        /// A deck that uses the preset.
        deck: String,
    },
    /// Undo the newest change in this profile.
    #[command(
        long_about = "\
Takes back the newest change in this profile's local store, whichever inza
command made it (a study session, an agent's `note add`). Changes that came
from other devices by sync are not undone here, and an import or a review
history deletion cannot be undone. In `inza study`, `u` takes back only the
session's own changes.",
        after_long_help = "Examples:\n  inza undo"
    )]
    Undo,
    /// Sync the local store with the server: changes, then media.
    #[command(
        long_about = "\
Sends the local changes to the server, gets the changes of your other
devices, MCP, and the API, then uploads new media and downloads media.
Conflicting edits of the same field become conflicts: see `inza conflicts`.",
        after_long_help = "Examples:\n  inza sync\n  inza sync --media none --json"
    )]
    Sync {
        /// Which media to download.
        #[arg(long, value_enum, default_value = "all")]
        media: MediaArg,
    },
    /// Sign in to the server and save the sign-in in the profile.
    #[command(
        long_about = "\
Signs in to the server and saves the sign-in in the profile.

The server names its authorization server (OIDC issuer). With an issuer that
offers device authorization (WorkOS AuthKit and most OIDC providers), `inza`
shows a URL and a code: open the URL on any device, sign in, and confirm the
code. The CLI refreshes the sign-in when it expires.

Local mode: when the server runs its development issuer (DEV_ISSUER=1, only
for local development), `inza login` signs in as --account directly.

With --token, the given access token (a JWT) is saved as it is. `--token -`
reads it from stdin: other users of the machine can see a token in the
arguments.",
        after_long_help = "\
Examples:
  inza login --server https://inza.example.com
  inza login --server http://localhost:8080 --account alice    (development issuer)
  inza login --token - < token.txt"
    )]
    Login {
        /// The OAuth client ID registered with the issuer.
        #[arg(long, env = "INZA_CLIENT_ID")]
        client_id: Option<String>,
        /// Development issuer only: the account to sign in as.
        #[arg(long)]
        account: Option<String>,
        /// Save this access token instead of signing in; `-` reads it from
        /// stdin.
        #[arg(long, conflicts_with_all = ["client_id", "account"])]
        token: Option<String>,
    },
    /// Forget the sign-in of the profile (the local store stays).
    Logout,
    /// Show the profile: directory, server, account, unsent changes, media.
    #[command(after_long_help = "Examples:\n  inza status\n  inza status --profile work --json")]
    Status,
    /// Show the deck format rules: `inza help <topic>`.
    #[command(
        long_about = "\
Shows the rules of the deck format, with examples. Without a topic: the topic
list. A command name (`inza help deck import`) shows that command's help.",
        after_long_help = "\
Examples:
  inza help
  inza help cloze
  inza help color --json
  inza help deck import"
    )]
    Help {
        /// A format topic (or alias, such as `style`), or a command.
        #[arg(value_name = "TOPIC")]
        topic: Vec<String>,
    },
}

#[derive(Subcommand)]
pub enum DeckCmd {
    /// Write a starter deck: one example of each note type.
    #[command(
        long_about = "\
Writes a starter deck to DIR: deck.yaml, notes/examples.yaml with examples of
every note type, and the occlusion image. Edit it, then check it with
`inza deck check DIR`.",
        after_long_help = "\
Examples:
  inza deck new kana
  inza deck new kana --id tofugu/kana --title Kana"
    )]
    New {
        /// The directory to create.
        dir: PathBuf,
        /// The deck ID, `author/name` (default: `me/<directory name>`).
        #[arg(long)]
        id: Option<String>,
        /// The deck title (default: the directory name).
        #[arg(long)]
        title: Option<String>,
        /// Write into a directory that is not empty.
        #[arg(long)]
        force: bool,
    },
    /// Validate a deck folder or ZIP and list every problem with its fix.
    #[command(
        long_about = "\
Validates a deck package (a folder or a .zip) with the same validator as
import, MCP, and the apps. Every problem names the file, line, note ID, and
field, says what is wrong, and shows the corrected text. Exits with status 1
when there are problems.

--json prints {\"valid\", \"notes\"?, \"cards\"?, \"problems\": [{\"code\",
\"message\", \"file\"?, \"line\"?, \"column\"?, \"note_id\"?, \"note_index\"?,
\"field\"?, \"fix\"?}]}: the counts when the deck is valid, else the problems.
Codes are stable, such as `html.class_attribute`.",
        after_long_help = "\
Examples:
  inza deck check kana
  inza deck check kana.zip --json"
    )]
    Check {
        /// The deck folder or ZIP file.
        path: PathBuf,
    },
    /// Print the JSON Schema of deck.yaml or of a note file, for editors.
    #[command(
        long_about = "\
Prints the JSON Schema (draft 2020-12) of deck.yaml or of a note file. Give it
to an editor so it completes fields and marks mistakes while you type. The
schema cannot check the HTML inside strings: `inza deck check` does.",
        after_long_help = "\
Examples:
  inza deck schema deck > deck.schema.json
  inza deck schema notes > notes.schema.json
  (VS Code with the YAML extension: \"yaml.schemas\": {\"notes.schema.json\": \"notes/*.yaml\"})"
    )]
    Schema {
        /// Which file.
        #[arg(value_enum)]
        file: SchemaArg,
    },
    /// Import a deck package, or update a stored deck from it.
    #[command(
        long_about = "\
Imports a deck package into the local store. When a stored deck has the
package's deck ID, the import updates it:

- new notes are added, and changed notes merge field by field;
- your own edits are kept; when you and the package changed the same field
  differently, that is a conflict, and your version is kept unless you choose;
- notes missing from the package are kept unless you choose to remove them
  (removed notes go to the archive);
- scheduling and review history never change.

A preview shows all of this first. --preview only shows it. Without --yes,
`inza` asks before it applies the import in a terminal; elsewhere it prints the
preview and changes nothing. Run `inza sync` afterwards to send the deck to
your other devices.

--choices takes every choice as JSON: {\"target\", \"conflicts\": {note: {field:
\"learner\"|\"package\"}}, \"note_conflicts\", \"all_conflicts\", \"missing\": {note:
\"keep\"|\"remove\"}, \"all_missing\", \"rejected_renames\", \"type_maps\",
\"restore_deleted\"}. The flags set the same choices.",
        after_long_help = "\
Examples:
  inza deck import kana --preview
  inza deck import kana --yes
  inza deck import kana.zip --yes --conflicts package --remove-missing
  inza deck import kana --yes --separate=me/kana-copy
  inza deck import kana --yes --choices '{\"missing\": {\"old-note\": \"remove\"}}'"
    )]
    Import {
        /// The deck folder or ZIP file.
        path: PathBuf,
        /// Show what would change, and change nothing.
        #[arg(long)]
        preview: bool,
        /// Apply without asking.
        #[arg(long, short = 'y')]
        yes: bool,
        /// Update this stored deck (default: the deck with the package's ID).
        #[arg(long, value_name = "DECK", conflicts_with = "separate")]
        update: Option<String>,
        /// Import as a separate deck, with this ID or a generated one.
        #[arg(long, value_name = "DECK", num_args = 0..=1, default_missing_value = "", require_equals = true)]
        separate: Option<String>,
        /// For every conflict, keep this version.
        #[arg(long, value_enum, value_name = "VERSION")]
        conflicts: Option<PickArg>,
        /// Remove the notes that the package no longer has (to the archive).
        /// Notes kept in an earlier import stay kept; remove one with
        /// --choices '{"missing": {"NOTE": "remove"}}'.
        #[arg(long)]
        remove_missing: bool,
        /// All choices as JSON (see above).
        #[arg(long, value_name = "JSON")]
        choices: Option<String>,
    },
    /// Export a stored deck as a package folder or ZIP, with every ID kept.
    #[command(
        long_about = "\
Writes a stored deck as a package: a folder, or a ZIP when OUT ends in .zip or
with --zip. Every deck, note, cloze, and mask ID is kept, so an edited export
imports again as an update. The media must be on this device (`inza sync`
downloads it).",
        after_long_help = "\
Examples:
  inza deck export me/kana kana-export
  inza deck export me/kana kana.zip --include-personal"
    )]
    Export {
        /// The deck ID.
        deck: String,
        /// The output folder or .zip file.
        out: PathBuf,
        /// Include your `personal` field of each note.
        #[arg(long)]
        include_personal: bool,
        /// Write a ZIP file.
        #[arg(long)]
        zip: bool,
        /// Write into a folder that is not empty, or replace the ZIP file.
        #[arg(long)]
        force: bool,
    },
    /// List the stored decks with their note and due counts.
    #[command(after_long_help = "Examples:\n  inza deck list\n  inza deck list --archived --json")]
    List {
        /// Also list archived decks.
        #[arg(long)]
        archived: bool,
    },
    /// Create an empty deck.
    #[command(after_long_help = "Examples:\n  inza deck create me/chem Chemistry")]
    Create {
        /// The deck ID, `author/name`.
        id: String,
        /// The title.
        title: String,
    },
    /// Change a deck's title, description, language, license, or preset.
    #[command(after_long_help = "\
An empty value removes an optional field.

Examples:
  inza deck edit me/chem --title \"Chemistry 101\"
  inza deck edit me/chem --language en --description ''
  inza deck edit me/chem --preset chemistry")]
    Edit {
        /// The deck ID.
        deck: String,
        #[arg(long)]
        title: Option<String>,
        #[arg(long)]
        description: Option<String>,
        /// A BCP 47 language tag, such as `en` or `pt-BR`.
        #[arg(long)]
        language: Option<String>,
        #[arg(long)]
        license: Option<String>,
        /// The preset of study settings (a new name makes a new preset).
        #[arg(long)]
        preset: Option<String>,
    },
    /// Archive a deck: it leaves study and lists, with its history kept.
    #[command(
        after_long_help = "Examples:\n  inza deck archive me/chem\n  inza deck restore me/chem"
    )]
    Archive {
        /// The deck ID.
        deck: String,
    },
    /// Bring back an archived or deleted deck.
    Restore {
        /// The deck ID.
        deck: String,
    },
    /// Delete a deck and its notes (answered cards are archived).
    #[command(after_long_help = "Examples:\n  inza deck delete me/chem --yes\n  inza undo")]
    Delete {
        /// The deck ID.
        deck: String,
        /// Confirm the delete.
        #[arg(long, short = 'y')]
        yes: bool,
    },
}

#[derive(Clone, Copy, ValueEnum)]
pub enum SchemaArg {
    /// deck.yaml
    Deck,
    /// A file under notes/
    Notes,
}

#[derive(Clone, Copy, ValueEnum)]
pub enum PickArg {
    /// Your version (the default).
    Learner,
    /// The package version.
    Package,
}

#[derive(Subcommand)]
pub enum NoteCmd {
    /// Add a note to a deck.
    #[command(
        long_about = "\
Adds a note to a stored deck. The note is YAML or JSON in the deck format
(`inza help notes`), without the `notes:` list. Without `id`, the note gets a
generated one. A note file (`notes:`) with one note also works; it needs its
`id`. Media paths (`assets/...`) are read relative to the note file (or the
current directory), or to --assets-dir; a path the deck already has needs no
file. An invalid note is refused with the validator's problems.",
        after_long_help = "\
Examples:
  inza note add me/chem --note '{id: oxygen, type: prompt_response, prompt: Symbol for oxygen?, answer: O, tags: [elements]}'
  inza note add me/rust --note '{\"type\": \"cloze\", \"text\": \"Each value has <span data-cloze=\\\"c1\\\">one owner</span>.\"}'
  inza note add me/anatomy knee.yaml --assets-dir ./anatomy
  cat note.yaml | inza note add me/chem -"
    )]
    Add {
        /// The deck ID.
        deck: String,
        /// A file with the note, or `-` for stdin.
        file: Option<PathBuf>,
        /// The note inline.
        #[arg(long, conflicts_with = "file")]
        note: Option<String>,
        /// The folder that holds `assets/...`.
        #[arg(long, value_name = "DIR")]
        assets_dir: Option<PathBuf>,
    },
    /// Change a note: the whole note, or some fields with --set.
    #[command(
        long_about = "\
Changes a stored note. Give the whole note, as for `note add` (its `id` may be
left out, but cannot change), or replace top-level fields with --set
FIELD=VALUE (VALUE is JSON when it parses as JSON, else text; a number is
text; an empty VALUE removes the field). Cards whose cloze or mask ID stays
keep their history. A value that starts with `-` needs `=`:
`--set=answer=-2`.",
        after_long_help = "\
Examples:
  inza note edit me/chem:oxygen --set 'answer=O (atomic number 8)'
  inza note edit me/chem:oxygen --set 'tags=[\"elements\", \"gases\"]'
  inza note show me/chem:oxygen > n.yaml && $EDITOR n.yaml && inza note edit me/chem:oxygen n.yaml"
    )]
    Edit {
        /// The note key, `<deck>:<note>`.
        key: String,
        /// A file with the whole note, or `-` for stdin.
        file: Option<PathBuf>,
        /// The whole note inline.
        #[arg(long, conflicts_with = "file")]
        note: Option<String>,
        /// FIELD=VALUE to replace (repeat).
        #[arg(
            long,
            value_name = "FIELD=VALUE",
            conflicts_with_all = ["file", "note"]
        )]
        set: Vec<String>,
        /// The folder that holds `assets/...`.
        #[arg(long, value_name = "DIR")]
        assets_dir: Option<PathBuf>,
    },
    /// Show a note in the deck format, with its cards.
    #[command(
        after_long_help = "Examples:\n  inza note show me/chem:oxygen\n  inza note show me/chem:oxygen --json"
    )]
    Show {
        /// The note key, `<deck>:<note>`.
        key: String,
    },
    /// List a deck's notes in new-card order.
    #[command(
        after_long_help = "Examples:\n  inza note list me/kana\n  inza note list me/kana --tag hiragana --json\n  inza note list me/kana --offset 100 --limit 100"
    )]
    List {
        /// The deck ID.
        deck: String,
        /// Only notes with this tag or a child of it (repeat: any may
        /// match).
        #[arg(long)]
        tag: Vec<String>,
        /// Also list archived notes.
        #[arg(long)]
        archived: bool,
        /// Skip this many notes: the start of a page.
        #[arg(long, default_value_t = 0)]
        offset: u32,
        /// At most this many notes; 0 for all (default: 100 in text, all
        /// with --json).
        #[arg(long)]
        limit: Option<u32>,
    },
    /// Delete notes; answered cards are archived with their history.
    #[command(
        visible_alias = "rm",
        after_long_help = "Examples:\n  inza note delete me/chem:oxygen\n  inza undo"
    )]
    Delete {
        /// Note keys, `<deck>:<note>`.
        #[arg(required = true)]
        keys: Vec<String>,
    },
    /// Archive notes: their cards leave study, with their history kept.
    #[command(
        after_long_help = "Examples:\n  inza note archive me/chem:oxygen\n  inza note restore me/chem:oxygen"
    )]
    Archive {
        /// Note keys, `<deck>:<note>`.
        #[arg(required = true)]
        keys: Vec<String>,
    },
    /// Bring back archived notes and their cards.
    Restore {
        /// Note keys, `<deck>:<note>`.
        #[arg(required = true)]
        keys: Vec<String>,
    },
}

#[derive(Subcommand)]
pub enum CardCmd {
    /// List cards that match every given filter.
    #[command(after_long_help = "\
Examples:
  inza card list --deck me/kana
  inza card list --tag jlpt/n5 --state review --limit 20
  inza card list --deck me/kana --offset 100 --limit 100
  inza card list --text oxygen --json")]
    List {
        /// Only cards of this deck.
        #[arg(long)]
        deck: Option<String>,
        /// Only cards of notes with this tag or a child of it (repeat: any
        /// may match).
        #[arg(long)]
        tag: Vec<String>,
        /// Text in any content field, without case.
        #[arg(long)]
        text: Option<String>,
        /// Only cards in this state.
        #[arg(long, value_enum)]
        state: Option<StateArg>,
        /// The note type: prompt_response, cloze, or occlusion.
        #[arg(long = "type", value_name = "TYPE")]
        note_type: Option<String>,
        /// Include archived cards.
        #[arg(long)]
        archived: bool,
        /// Skip this many cards: the start of a page.
        #[arg(long, default_value_t = 0)]
        offset: u32,
        /// At most this many cards; 0 for all (default: 100 in text, all
        /// with --json).
        #[arg(long)]
        limit: Option<u32>,
    },
    /// Show a card's front, or its back.
    Show {
        /// The card ID, `<deck>:<note>:<variant>`.
        card: String,
        /// Show the back: the front, then the answer.
        #[arg(long)]
        back: bool,
    },
    /// Show a card's answers, oldest first.
    History {
        /// The card ID, `<deck>:<note>:<variant>`.
        card: String,
    },
    /// Take cards out of study until they are unsuspended.
    Suspend {
        /// Card IDs, `<deck>:<note>:<variant>`.
        #[arg(required = true)]
        cards: Vec<String>,
    },
    /// Bring suspended cards back into study.
    Unsuspend {
        /// Card IDs, `<deck>:<note>:<variant>`.
        #[arg(required = true)]
        cards: Vec<String>,
    },
    /// Hide cards until tomorrow.
    Bury {
        /// Card IDs, `<deck>:<note>:<variant>`.
        #[arg(required = true)]
        cards: Vec<String>,
    },
    /// Bring buried cards back today.
    Unbury {
        /// Card IDs, `<deck>:<note>:<variant>`.
        #[arg(required = true)]
        cards: Vec<String>,
    },
    /// Make cards new again (their history stays).
    Forget {
        /// Card IDs, `<deck>:<note>:<variant>`.
        #[arg(required = true)]
        cards: Vec<String>,
        /// Also set the answer and lapse counts to 0.
        #[arg(long)]
        reset_counts: bool,
    },
    /// Make cards review cards, due in some days.
    #[command(
        name = "set-due",
        after_long_help = "Examples:\n  inza card set-due 'me/chem:oxygen:' --days 0\n  inza card set-due me/kana:a: me/kana:i: --days 3-7\n  inza card set-due me/kana:a: --days '5!'"
    )]
    SetDue {
        /// Card IDs, `<deck>:<note>:<variant>`.
        #[arg(required = true)]
        cards: Vec<String>,
        /// Days from today, as in Anki: `0` is today, `1` tomorrow, `3-7` a
        /// day in the range for each card; a `!` suffix (`5!`, `3-7!`) also
        /// sets the interval to the delay.
        #[arg(long, value_name = "N|MIN-MAX[!]", allow_hyphen_values = true)]
        days: String,
        /// Also set the interval to the new delay (the same as `!`).
        #[arg(long)]
        reset_interval: bool,
    },
    /// Delete the review history of cards permanently.
    #[command(
        name = "delete-history",
        long_about = "\
Deletes every answer and schedule change of the cards, on every device after
`inza sync`. The cards become new again. This cannot be undone, so it needs
--yes. To make a card new and keep its history, use `inza card forget`.",
        after_long_help = "Examples:\n  inza card delete-history 'me/chem:oxygen:' --yes"
    )]
    DeleteHistory {
        /// Card IDs, `<deck>:<note>:<variant>`.
        #[arg(required = true)]
        cards: Vec<String>,
        /// Confirm the delete.
        #[arg(long, short = 'y')]
        yes: bool,
    },
    /// Give new cards new positions in the new-card order.
    #[command(
        after_long_help = "Examples:\n  inza card reposition me/kana:a: me/kana:i: --start 0 --shift"
    )]
    Reposition {
        /// Card IDs, `<deck>:<note>:<variant>`.
        #[arg(required = true)]
        cards: Vec<String>,
        /// The first position.
        #[arg(long, default_value_t = 0)]
        start: u32,
        /// The distance between positions.
        #[arg(long, default_value_t = 1)]
        step: u32,
        /// Shuffle the cards.
        #[arg(long)]
        shuffle: bool,
        /// Move other new cards back to make room.
        #[arg(long)]
        shift: bool,
    },
}

#[derive(Clone, Copy, ValueEnum)]
pub enum StateArg {
    New,
    Learning,
    Review,
    /// Due today or earlier.
    Due,
    Suspended,
    Buried,
    Archived,
}

#[derive(Args)]
pub struct StudyArgs {
    /// Only cards of this deck (repeat for several).
    #[arg(long, value_name = "DECK")]
    pub deck: Vec<String>,
    /// Only cards of notes with this tag or a child of it (repeat: any
    /// may match).
    #[arg(long)]
    pub tag: Vec<String>,
    /// One card: `<deck>:<note>:<variant>`.
    #[arg(long)]
    pub card: Option<String>,
    /// Answer with this grade: again (1), hard (2), good (3), or easy (4).
    #[arg(long, value_enum)]
    pub grade: Option<GradeArg>,
    /// Also print the back when printing one card.
    #[arg(long)]
    pub show_back: bool,
}

#[derive(Clone, Copy, ValueEnum)]
pub enum GradeArg {
    #[value(alias = "1")]
    Again,
    #[value(alias = "2")]
    Hard,
    #[value(alias = "3")]
    Good,
    #[value(alias = "4")]
    Easy,
}

#[derive(Subcommand)]
pub enum TagsCmd {
    /// List every tag with its number of notes (the default).
    List,
    /// Add tags to notes.
    Add {
        /// A note key (repeat).
        #[arg(long = "note", value_name = "KEY", required = true)]
        notes: Vec<String>,
        /// Tags, such as `jlpt/n5`.
        #[arg(required = true)]
        tags: Vec<String>,
    },
    /// Remove tags from notes.
    Remove {
        /// A note key (repeat).
        #[arg(long = "note", value_name = "KEY", required = true)]
        notes: Vec<String>,
        /// Tags, such as `jlpt/n5`.
        #[arg(required = true)]
        tags: Vec<String>,
    },
    /// Rename a tag and its children on every note.
    Rename {
        /// The tag to rename.
        from: String,
        /// The new name.
        to: String,
    },
}

#[derive(Subcommand)]
pub enum ConflictsCmd {
    /// List open conflicts and rejected changes (the default).
    List {
        /// Include resolved conflicts.
        #[arg(long)]
        all: bool,
    },
    /// Resolve a conflict: keep one value, or write a new one.
    #[command(long_about = "\
Resolves a conflict. For each field of the conflict, keeps the current value
(the server's) or the proposed one; --field limits the choice to one field
(the others keep the current value). --value writes a new value instead.")]
    Resolve {
        /// The conflict ID (a unique prefix is enough).
        id: String,
        /// Which value to keep.
        #[arg(long, value_enum, default_value = "current")]
        keep: KeepArg,
        /// Only this field (its name or number).
        #[arg(long)]
        field: Option<String>,
        /// A new value instead. A note field takes the deck format, as
        /// `inza note edit --set` (text is content); other fields take JSON
        /// or text. Needs --field when the conflict has several fields.
        #[arg(long, conflicts_with = "keep")]
        value: Option<String>,
        /// For "deleted here, edited there": restore the record with the edit.
        #[arg(long)]
        restore: bool,
    },
}

#[derive(Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum KeepArg {
    /// The value the server has.
    Current,
    /// The other device's value.
    Proposed,
}

#[derive(Subcommand)]
pub enum SettingsCmd {
    /// Show account settings, or a deck's study settings (the default).
    Show {
        /// Show this deck's study settings instead of the account settings.
        #[arg(long)]
        deck: Option<String>,
    },
    /// Change settings: KEY=VALUE ...
    Set {
        /// Change this deck's study settings instead of the account settings.
        #[arg(long)]
        deck: Option<String>,
        /// Settings to change; `inza settings --help` lists the keys.
        #[arg(required = true, value_name = "KEY=VALUE")]
        values: Vec<String>,
    },
}

#[derive(Clone, Copy, ValueEnum)]
pub enum MediaArg {
    /// Every file that a note uses.
    All,
    /// The files of cards due in the next 7 days.
    DueSoon,
    /// None; only upload.
    None,
}

#[cfg(test)]
mod tests {
    use super::*;
    use clap::CommandFactory;
    use proptest::prelude::*;

    #[test]
    fn the_command_line_is_consistent() {
        Cli::command().debug_assert();
    }

    fn word() -> impl Strategy<Value = String> {
        prop_oneof![
            prop::sample::select(vec![
                "deck",
                "note",
                "card",
                "study",
                "tags",
                "stats",
                "conflicts",
                "settings",
                "sync",
                "login",
                "help",
                "import",
                "export",
                "list",
                "add",
                "edit",
                "set",
                "set-due",
                "delete-history",
                "resolve",
                "--json",
                "--yes",
                "-y",
                "--days",
                "--set",
                "--note",
                "--grade",
                "--card",
                "--separate",
                "--separate=",
                "--choices",
                "--profile",
                "--data-dir",
                "--server",
                "--",
                "-",
                "--keep",
                "--value",
                "--field",
                "--media",
                "-h",
                "--help",
                "--version",
            ])
            .prop_map(str::to_string),
            ".{0,8}",
        ]
    }

    proptest! {
        /// Any arguments parse or give a clap error; never a panic.
        #[test]
        fn any_arguments_parse_or_fail_cleanly(args in proptest::collection::vec(word(), 0..8)) {
            let _ = Cli::try_parse_from(std::iter::once("inza".to_string()).chain(args));
        }
    }
}
