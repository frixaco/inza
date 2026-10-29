//! `inza`: the Inza command line. It links the Rust core directly and
//! works on a local store, a full replica of the account (ABOUT.md, Sync
//! and data); `inza sync` exchanges events with the server.

mod account;
mod card;
mod cli;
mod deck;
mod error;
mod net;
mod note;
mod note_input;
mod output;
mod paint;
mod profile;
mod settings;
mod study;
mod text;

use std::path::PathBuf;
use std::process::ExitCode;

use clap::{CommandFactory, Parser};
use inza_core::{Store, deck as format};
use serde::Serialize;

use crate::cli::{Cli, Cmd};
use crate::error::{Error, Result};
use crate::output::{Ansi, Out, print_json};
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
                eprintln!("{} {e}", Ansi::stderr().sgr("1;31", "error:"));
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
        Cmd::Deck { command } => return deck::run(cx, command),
        Cmd::Note { command } => note::run(cx, command)?,
        Cmd::Card { command } => card::run(cx, command)?,
        Cmd::Study(args) => study::run(cx, args)?,
        Cmd::Tags { command } => note::tags(cx, command)?,
        Cmd::Stats { deck, tag, days } => card::stats(cx, deck, tag, days)?,
        Cmd::Conflicts { command } => account::conflicts(cx, command)?,
        Cmd::Settings { command } => settings::run(cx, command)?,
        Cmd::Optimize { deck } => card::optimize(cx, &deck)?,
        Cmd::Undo => undo(cx)?,
        Cmd::Sync { media } => account::sync(cx, media)?,
        Cmd::Login {
            client_id,
            account,
            token,
        } => account::login(cx, client_id, account, token)?,
        Cmd::Logout => account::logout(cx)?,
        Cmd::Status => account::status(cx)?,
        Cmd::Help { topic } => help(cx, &topic)?,
    }
    Ok(ExitCode::SUCCESS)
}

fn undo(cx: &mut Ctx) -> Result {
    let mut s = cx.store()?;
    let label = s.undo()?;
    #[derive(Serialize)]
    struct Undone {
        undone: String,
    }
    cx.out.emit(
        &Undone {
            undone: label.clone(),
        },
        |_| format!("Undone: {label}."),
    );
    Ok(())
}

/// A format topic, the topic list, or a command's help.
fn help(cx: &mut Ctx, words: &[String]) -> Result {
    #[derive(Serialize)]
    struct Topic {
        name: &'static str,
        summary: &'static str,
        #[serde(skip_serializing_if = "Option::is_none")]
        text: Option<&'static str>,
    }
    if words.is_empty() {
        let topics: Vec<Topic> = format::help_topics()
            .iter()
            .map(|t| Topic {
                name: t.name,
                summary: t.summary,
                text: None,
            })
            .collect();
        cx.out.emit(&serde_json::json!({ "topics": topics }), |a| {
            let width = topics.iter().map(|t| t.name.len()).max().unwrap_or(0);
            let mut s = String::from("Deck format topics. Run `inza help <topic>`:\n\n");
            for t in &topics {
                s.push_str(&format!(
                    "  {}  {}\n",
                    a.bold(&format!("{:<width$}", t.name)),
                    t.summary
                ));
            }
            s.push_str("\nCommands: `inza --help`, or `inza help <command>`.");
            s
        });
        return Ok(());
    }
    let joined = words.join(" ");
    if let Some(t) = format::help_topic(&joined) {
        cx.out.emit(
            &Topic {
                name: t.name,
                summary: t.summary,
                text: Some(t.text),
            },
            |_| t.text.to_string(),
        );
        return Ok(());
    }
    let mut cmd = Cli::command();
    // Building names the subcommands' usage lines `inza deck import ...`.
    cmd.build();
    for w in words {
        cmd = cmd.find_subcommand(w).cloned().ok_or_else(|| {
            let names: Vec<&str> = format::help_topics().iter().map(|t| t.name).collect();
            Error::usage(format!(
                "no help topic or command `{joined}`. Topics: {}",
                names.join(", ")
            ))
        })?;
    }
    let text = cmd.render_long_help().to_string();
    cx.out.emit(
        &serde_json::json!({ "command": joined, "text": text }),
        |_| text.clone(),
    );
    Ok(())
}
