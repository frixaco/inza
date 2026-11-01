//! `inza`: the Inza command line. It links the Rust core directly and
//! works on a local store, a full replica of the account (ABOUT.md, Sync
//! and data); `inza sync` exchanges events with the server.

mod auth;
mod card;
mod cli;
mod conflicts;
mod deck;
mod error;
mod help;
mod net;
mod note;
mod note_input;
mod output;
mod package;
mod paint;
mod profile;
mod settings;
mod stats;
mod study;
mod sync;
mod text;

use std::path::PathBuf;
use std::process::ExitCode;

use clap::Parser;
use inza_core::Store;
use serde::Serialize;

use crate::cli::{Cli, Cmd};
use crate::error::{Error, Result};
use crate::output::{Ansi, Out, print_json, stderr_line};
use crate::profile::Profile;

fn main() -> ExitCode {
    let cli = Cli::parse();
    let json = cli.json;
    match run(cli) {
        Ok(code) => code,
        Err(e) => {
            if json {
                #[derive(Serialize)]
                struct Envelope<'a> {
                    error: &'a Error,
                }
                print_json(&Envelope { error: &e });
            } else {
                stderr_line(format_args!("{} {e}", Ansi::stderr().sgr("1;31", "error:")));
            }
            ExitCode::FAILURE
        }
    }
}

/// What a command needs: the output, and the profile, opened on first use
/// (so `inza help` and `inza deck check` never touch it).
pub struct Ctx {
    pub out: Out,
    data_dir: Option<PathBuf>,
    profile_name: String,
    server: Option<String>,
    profile: Option<Profile>,
}

impl Ctx {
    pub fn profile(&mut self) -> Result<&mut Profile> {
        if self.profile.is_none() {
            self.profile = Some(Profile::open(
                self.data_dir.clone(),
                &self.profile_name,
                self.server.as_deref(),
            )?);
        }
        Ok(self.profile.as_mut().expect("opened above"))
    }

    pub fn store(&mut self) -> Result<Store> {
        self.profile()?.store()
    }
}

fn run(cli: Cli) -> Result<ExitCode> {
    let mut cx = Ctx {
        out: Out::new(cli.json),
        data_dir: cli.data_dir,
        profile_name: cli.profile,
        server: cli.server,
        profile: None,
    };
    let cx = &mut cx;
    match cli.command {
        // `deck check` exits with status 1 when it finds problems.
        Cmd::Deck { command } => return deck::run(cx, command),
        Cmd::Note { command } => note::run(cx, command)?,
        Cmd::Card { command } => card::run(cx, command)?,
        Cmd::Study(args) => study::run(cx, args)?,
        Cmd::Tags { command } => note::tags(cx, command)?,
        Cmd::Stats { deck, tag, days } => stats::run(cx, deck, tag, days)?,
        Cmd::Conflicts { command } => conflicts::run(cx, command)?,
        Cmd::Settings { command } => settings::run(cx, command)?,
        Cmd::Optimize { deck } => settings::optimize(cx, &deck)?,
        Cmd::Undo => undo(cx)?,
        Cmd::Sync { media } => sync::run(cx, media)?,
        Cmd::Login {
            client_id,
            account,
            token,
        } => auth::login(cx, client_id, account, token)?,
        Cmd::Logout => auth::logout(cx)?,
        Cmd::Status => sync::status(cx)?,
        Cmd::Help { topic } => help::run(cx, &topic)?,
    }
    Ok(ExitCode::SUCCESS)
}

fn undo(cx: &mut Ctx) -> Result {
    let label = cx.store()?.undo()?;
    cx.out.emit(&serde_json::json!({ "undone": label }), |_| {
        format!("Undone: {label}.")
    });
    Ok(())
}

/// A uniform random number, for backoff jitter and shuffles: each
/// `RandomState` has new keys (seeded from the OS), so the hash of nothing
/// is a new number.
pub fn random_u64() -> u64 {
    use std::hash::BuildHasher;
    std::collections::hash_map::RandomState::new().hash_one(())
}
