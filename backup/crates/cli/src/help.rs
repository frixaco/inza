//! `inza help`: the deck format topics, and each command's help.

use clap::CommandFactory;
use inza_core::deck as format;
use serde::Serialize;

use crate::Ctx;
use crate::cli::Cli;
use crate::error::{Error, Result};

/// A format topic, the topic list, or a command's help.
pub fn run(cx: &mut Ctx, words: &[String]) -> Result {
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
