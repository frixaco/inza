//! The command line definition. Every command's `--help` is complete, with
//! examples: the help output is the documentation.

use std::path::PathBuf;

use clap::{Parser, Subcommand, ValueEnum};

const ABOUT: &str = "Inza: spaced repetition for people and AI agents. Write decks, study, and manage your account from a terminal.";

const LONG_ABOUT: &str = "\
Inza: spaced repetition for people and AI agents.

`inza` works on a local store (a full replica of your account on this machine)
and syncs it with your Inza server. Deck commands that only read files
(`deck new`, `deck check`, `help`) need no store and no account.

The deck format (Open Deck) is plain YAML with safe HTML. Learn it from:
  inza deck new my-deck      a starter deck with one example of each note type
  inza deck check my-deck    every problem, with the file, note, field, and fix
  inza help                  the format topics; `inza help cloze` for one topic

Every command takes --json for output that programs and agents can read.
Errors with --json are {\"error\": {\"kind\", \"message\", \"problems\"?}} and exit 1.";

const AFTER: &str = "\
Getting started:
  inza deck new spanish --id me/spanish --title \"Spanish verbs\"
  inza deck check spanish
  inza deck import spanish --yes
  inza study

Using a server:
  inza login --server https://inza.example.com
  inza sync

Profiles: each profile is a separate local store and sign-in. Use
--profile NAME (or INZA_PROFILE), or --data-dir DIR (or INZA_DATA_DIR).

Environment:
  INZA_SERVER     server URL (default: the saved one, else http://localhost:8080)
  INZA_PROFILE    profile name (default: default)
  INZA_DATA_DIR   data directory (overrides the profile directory)
  INZA_CLIENT_ID  OAuth client ID for `inza login`";

#[derive(Parser)]
#[command(name = "inza", version, about = ABOUT, long_about = LONG_ABOUT, after_long_help = AFTER, disable_help_subcommand = true, propagate_version = true)]
pub struct Cli {
    /// Print JSON instead of text.
    #[arg(long, global = true)]
    pub json: bool,
    /// The profile: a separate local store and sign-in.
    #[arg(long, global = true, env = "INZA_PROFILE", default_value = "default")]
    pub profile: String,
    /// The data directory of the profile (default: the platform data
    /// directory, `.../inza/profiles/<profile>`).
    #[arg(long, global = true, env = "INZA_DATA_DIR", value_name = "DIR")]
    pub data_dir: Option<PathBuf>,
    /// The server URL. `inza login` saves it in the profile.
    #[arg(long, global = true, env = "INZA_SERVER", value_name = "URL")]
    pub server: Option<String>,
    #[command(subcommand)]
    pub command: Cmd,
}

#[derive(Subcommand)]
pub enum Cmd {
    /// Create, check, import, export, and list decks.
    #[command(after_long_help = "\
Examples:
  inza deck new kana --id me/kana --title Kana
  inza deck check kana --json
  inza deck import kana --preview
  inza deck import kana --yes
  inza deck export me/kana kana-export.zip
  inza deck list")]
    Deck {
        #[command(subcommand)]
        command: DeckCmd,
    },
    /// Add, edit, remove, list, and show notes of stored decks.
    #[command(after_long_help = "\
Notes use the deck format (`inza help notes`). Give a note as YAML or JSON,
in a file, on stdin (`-`), or with --note.

Examples:
  inza note add me/chem --note '{id: oxygen, type: prompt_response, prompt: Symbol for oxygen?, answer: O}'
  inza note add me/chem note.yaml
  cat note.yaml | inza note add me/chem -
  inza note edit me/chem:oxygen --set 'answer=O (atomic number 8)'
  inza note rm me/chem:oxygen
  inza note list me/chem --tag elements")]
    Note {
        #[command(subcommand)]
        command: NoteCmd,
    },
    /// Show the deck format rules: `inza help <topic>`.
    #[command(
        long_about = "\
Shows the rules of the deck format with examples. Without a topic: the topic
list. A command name (`inza help deck import`) shows that command's help.

Topics: package, yaml, deck, notes, content, ids, tags, html, color, media,
prompt_response, cloze, occlusion, cards, updating.",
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
    /// Sign in to the server (OAuth device authorization).
    #[command(
        long_about = "\
Signs in to the server and saves the sign-in in the profile.

The server names its authorization server (OIDC issuer). With an issuer that
offers device authorization (WorkOS AuthKit and most OIDC providers), `inza`
shows a URL and a code: open the URL on any device, sign in, and enter the
code. The CLI then gets a token and refreshes it when it expires.

Local mode: when the server runs its development issuer (DEV_ISSUER=1, only
for local development), `inza login` mints a token for --account directly.

With --token, the given access token (a JWT) is saved as is.",
        after_long_help = "\
Examples:
  inza login --server https://inza.example.com
  inza login --server http://localhost:8080 --account alice    (local dev issuer)
  inza login --token eyJhbGciOi..."
    )]
    Login {
        /// OAuth client ID registered with the issuer.
        #[arg(long, env = "INZA_CLIENT_ID")]
        client_id: Option<String>,
        /// Local mode only: the account to sign in as.
        #[arg(long)]
        account: Option<String>,
        /// Save this access token instead of signing in.
        #[arg(long, conflicts_with_all = ["client_id", "account"])]
        token: Option<String>,
    },
    /// Forget the saved sign-in of the profile.
    Logout,
    /// Show the profile: data directory, server, account, unsent changes.
    #[command(after_long_help = "Examples:\n  inza status\n  inza status --profile work --json")]
    Status,
    /// Sync the local store with the server (changes and media).
    #[command(
        long_about = "\
Sends the local changes to the server, gets the changes of your other
devices, MCP, and the API, then uploads and downloads media. Conflicting
edits of the same field become conflicts: see `inza conflicts`.",
        after_long_help = "\
Examples:
  inza sync
  inza sync --json
  inza sync --profile laptop"
    )]
    Sync,
    /// Study due cards in the terminal: show the front, reveal, grade 1–4.
    #[command(
        long_about = "\
Studies due cards. Interactive in a terminal: the front shows, Enter reveals
the answer (or type it, for typed answers), then grade:

  1 Again   2 Hard   3 Good   4 Easy      u undo the last answer   q quit

Without a terminal, or with --json or --card, it prints one card instead.
With --grade it answers one card (the next due card, or --card) and exits.
Agents use this pair: `inza study --json --show-back`, then
`inza study --card ID --grade N`.",
        after_long_help = "\
Examples:
  inza study
  inza study --deck me/kana --tag hiragana
  inza study --json --show-back
  inza study --card 'me/chem:oxygen:' --grade 3"
    )]
    Study {
        /// Only cards of these decks (repeat for several).
        #[arg(long)]
        deck: Vec<String>,
        /// Only cards of notes with these tags; a tag includes its children.
        #[arg(long)]
        tag: Vec<String>,
        /// A card ID (`<deck>:<note>:<variant>`; forward card: trailing `:`).
        #[arg(long)]
        card: Option<String>,
        /// Answer with this grade: 1 Again, 2 Hard, 3 Good, 4 Easy.
        #[arg(long, value_parser = clap::value_parser!(u32).range(1..=4))]
        grade: Option<u32>,
        /// Also print the back when printing one card.
        #[arg(long)]
        show_back: bool,
    },
    /// List, add, remove, and rename tags.
    #[command(after_long_help = "\
Tags are hierarchical: `jlpt/n5` is a child of `jlpt`, and a tag includes its
children. Tags have no whitespace and no empty level (`inza help tags`).

Examples:
  inza tags
  inza tags add --note me/kana:a --note me/kana:i hiragana/vowels
  inza tags remove --note me/kana:a todo
  inza tags rename jlpt jp/jlpt")]
    Tags {
        #[command(subcommand)]
        command: Option<TagsCmd>,
    },
    /// Show counts, due cards, reviews today, a forecast, and retention.
    #[command(
        after_long_help = "Examples:\n  inza stats\n  inza stats --deck me/kana --days 14 --json"
    )]
    Stats {
        /// Only these decks.
        #[arg(long)]
        deck: Vec<String>,
        /// Only notes with these tags.
        #[arg(long)]
        tag: Vec<String>,
        /// Days of forecast.
        #[arg(long, default_value_t = 30)]
        days: u32,
    },
    /// Show and resolve sync conflicts and rejected changes.
    #[command(
        long_about = "\
When two devices change the same field differently, the first to sync wins
on the server and the other value becomes a conflict. Nothing is lost: both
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
Account settings (timezone, day_start_hour, learn_ahead_mins, new_per_day,
reviews_per_day, typed_answers, ...) apply to every device. Deck study
settings (new_per_day, reviews_per_day, learning_steps_mins,
relearning_steps_mins, maximum_interval_days, desired_retention, leech_threshold,
leech_action, bury_new, bury_reviews, bury_interday_learning, autoplay, ...)
belong to the deck's preset.

`set` takes KEY=VALUE; VALUE is JSON when it parses as JSON, else text.",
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
    /// Undo the last change made on this device (answer, edit, import of a note, ...).
    #[command(after_long_help = "Examples:\n  inza undo")]
    Undo,
}

#[derive(Subcommand)]
pub enum DeckCmd {
    /// Create a starter deck: one example of each note type.
    #[command(
        long_about = "\
Writes a starter deck to DIR: deck.yaml, notes/examples.yaml with one
prompt_response, cloze, and occlusion note, and the occlusion image. Edit it,
then check it with `inza deck check DIR`.",
        after_long_help = "\
Examples:
  inza deck new kana
  inza deck new kana --id tofugu/kana --title \"Kana\""
    )]
    New {
        /// The directory to create.
        dir: PathBuf,
        /// The deck ID, `author/name` (default: `me/<dir name>`).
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
field, says what is wrong, and shows the corrected text. Exits 1 when there
are problems.

--json prints {\"problems\": [{\"code\", \"message\", \"file\"?, \"line\"?, \"column\"?,
\"note_id\"?, \"note_index\"?, \"field\"?, \"fix\"?}]}; codes are stable (such as
`html.class_attribute`).",
        after_long_help = "\
Examples:
  inza deck check kana
  inza deck check kana.zip --json"
    )]
    Check {
        /// The deck folder or ZIP file.
        path: PathBuf,
    },
    /// Import or update a deck in the local store, with a preview.
    #[command(
        long_about = "\
Imports a deck package into the local store. If a stored deck has the same
deck ID, the import updates it (DECK_DESIGN §11):

- new notes are added; changed notes merge per field;
- your own edits are kept; when you and the package changed the same field
  differently, that is a conflict, and your version is kept by default;
- notes missing from the package are kept unless you choose --remove-missing;
- scheduling and review history never change.

The preview shows all of this first. --preview only shows it. Without --yes,
`inza` asks before applying in a terminal; otherwise it prints the preview and
applies nothing. Run `inza sync` afterwards to send the deck to your devices.",
        after_long_help = "\
Examples:
  inza deck import kana --preview
  inza deck import kana --yes
  inza deck import kana.zip --yes --conflicts package --remove-missing
  inza deck import kana --yes --separate-id me/kana-copy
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
        /// Update this stored deck.
        #[arg(long, value_name = "DECK")]
        update: Option<String>,
        /// Import as a separate deck (with a generated ID).
        #[arg(long)]
        separate: bool,
        /// Import as a separate deck with this ID.
        #[arg(long, value_name = "DECK", conflicts_with = "update")]
        separate_id: Option<String>,
        /// For every conflict, keep this version.
        #[arg(long, value_enum)]
        conflicts: Option<PickArg>,
        /// Remove notes that the package no longer contains (they go to the
        /// archive and can be restored).
        #[arg(long)]
        remove_missing: bool,
        /// All choices as JSON (per note and field), as the API takes them.
        #[arg(long, value_name = "JSON")]
        choices: Option<String>,
    },
    /// Export a stored deck as a package folder or ZIP, with every ID kept.
    #[command(
        long_about = "\
Writes a stored deck as a package: a folder, or a ZIP when OUT ends in .zip
or with --zip. Every deck, note, cloze, and mask ID is kept, so an edited
export can be imported again as an update. Media must be on this device
(`inza sync` downloads it).",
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
    },
    /// List the decks of the local store with note and due counts.
    #[command(after_long_help = "Examples:\n  inza deck list\n  inza deck list --json")]
    List,
    /// Create an empty deck in the local store.
    #[command(after_long_help = "Examples:\n  inza deck create me/chem \"Chemistry\"")]
    Create {
        /// The deck ID, `author/name`.
        id: String,
        /// The title.
        title: String,
    },
    /// Change the title of a stored deck.
    #[command(after_long_help = "Examples:\n  inza deck rename me/chem \"Chemistry 101\"")]
    Rename { deck: String, title: String },
    /// Delete a stored deck and its notes (answered cards are archived).
    #[command(after_long_help = "Examples:\n  inza deck delete me/chem --yes\n  inza undo")]
    Delete {
        deck: String,
        /// Confirm.
        #[arg(long, short = 'y')]
        yes: bool,
    },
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
    /// Add a note to a stored deck.
    #[command(
        long_about = "\
Adds a note to a stored deck. The note is YAML or JSON in the deck format
(`inza help notes`), without the `notes:` list (a note file with one note
also works). Without `id`, one is generated. Media paths (`assets/...`) are
read relative to the note file, or to --assets-dir. Invalid notes are
rejected with the validator's problems.",
        after_long_help = "\
Examples:
  inza note add me/chem --note '{id: oxygen, type: prompt_response, prompt: Symbol for oxygen?, answer: O, tags: [elements]}'
  inza note add me/rust --note '{\"type\": \"cloze\", \"text\": \"Each value has <span data-cloze=\\\"c1\\\">one owner</span>.\"}'
  inza note add me/anatomy knee.yaml --assets-dir ./anatomy"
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
        #[arg(long)]
        assets_dir: Option<PathBuf>,
    },
    /// Change a note: the whole note, or some fields with --set.
    #[command(
        long_about = "\
Changes a stored note. Give the whole note (as for `note add`; the ID must
stay), or replace top-level fields with --set FIELD=VALUE (VALUE is JSON when
it parses, else text). Cloze and mask IDs keep their cards and history.",
        after_long_help = "\
Examples:
  inza note edit me/chem:oxygen --set 'answer=O (atomic number 8)'
  inza note edit me/chem:oxygen --set 'tags=[\"elements\", \"gases\"]'
  inza note show me/chem:oxygen > n.yaml && $EDITOR n.yaml && inza note edit me/chem:oxygen n.yaml"
    )]
    Edit {
        /// The note key `<deck>:<note>`.
        key: String,
        /// A file with the whole note, or `-` for stdin.
        file: Option<PathBuf>,
        /// The whole note inline.
        #[arg(long, conflicts_with = "file")]
        note: Option<String>,
        /// FIELD=VALUE to replace (repeat).
        #[arg(long, conflicts_with_all = ["file", "note"])]
        set: Vec<String>,
        /// The folder that holds `assets/...`.
        #[arg(long)]
        assets_dir: Option<PathBuf>,
    },
    /// Delete notes (answered cards are archived with their history).
    #[command(after_long_help = "Examples:\n  inza note rm me/chem:oxygen\n  inza undo")]
    Rm {
        /// Note keys `<deck>:<note>`.
        #[arg(required = true)]
        keys: Vec<String>,
    },
    /// List the notes of a deck in new-card order.
    #[command(
        after_long_help = "Examples:\n  inza note list me/kana\n  inza note list me/kana --tag hiragana --json"
    )]
    List {
        deck: String,
        /// Only notes with this tag (or a child of it).
        #[arg(long)]
        tag: Option<String>,
        /// Include archived notes.
        #[arg(long)]
        archived: bool,
    },
    /// Show one note in the deck format.
    #[command(after_long_help = "Examples:\n  inza note show me/chem:oxygen")]
    Show { key: String },
}

#[derive(Subcommand)]
pub enum TagsCmd {
    /// List every tag with its number of notes (the default).
    List,
    /// Add tags to notes.
    Add {
        /// A note key (repeat).
        #[arg(long = "note", required = true)]
        notes: Vec<String>,
        #[arg(required = true)]
        tags: Vec<String>,
    },
    /// Remove tags from notes.
    Remove {
        /// A note key (repeat).
        #[arg(long = "note", required = true)]
        notes: Vec<String>,
        #[arg(required = true)]
        tags: Vec<String>,
    },
    /// Rename a tag and its children on every note.
    Rename { from: String, to: String },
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
    Resolve {
        /// The conflict ID (a prefix is enough).
        id: String,
        /// Which value to keep: `current` (the server's) or `proposed`.
        #[arg(long, value_enum, default_value = "current")]
        keep: KeepArg,
        /// Only this field (name or ID).
        #[arg(long)]
        field: Option<String>,
        /// A new value instead (JSON, or text).
        #[arg(long)]
        value: Option<String>,
        /// For "deleted here, edited there": restore the record.
        #[arg(long)]
        restore: bool,
    },
}

#[derive(Clone, Copy, ValueEnum)]
pub enum KeepArg {
    Current,
    Proposed,
}

#[derive(Subcommand)]
pub enum SettingsCmd {
    /// Show account settings, or a deck's study settings (the default).
    Show {
        #[arg(long)]
        deck: Option<String>,
    },
    /// Change settings: KEY=VALUE ...
    Set {
        /// A deck's study settings instead of the account settings.
        #[arg(long)]
        deck: Option<String>,
        #[arg(required = true, value_name = "KEY=VALUE")]
        values: Vec<String>,
    },
}
