//! Helpers for the binary tests: run `inza` on a profile directory and
//! read its JSON, exit status, and error kind.

#![allow(dead_code)]

pub mod mock;
pub mod proxy;
#[cfg(unix)]
pub mod pty;

use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};

use serde_json::Value;

pub fn bin() -> &'static str {
    env!("CARGO_BIN_EXE_inza")
}

/// A working directory with one default profile in `profile/`.
pub struct Env {
    pub tmp: tempfile::TempDir,
}

impl Env {
    pub fn new() -> Env {
        Env {
            tmp: tempfile::tempdir().unwrap(),
        }
    }

    pub fn dir(&self) -> &Path {
        self.tmp.path()
    }

    pub fn profile_dir(&self, name: &str) -> PathBuf {
        self.dir().join(name)
    }

    /// `inza ARGS` on the profile `profile`.
    pub fn run(&self, args: &[&str]) -> Output {
        self.run_in("profile", args, None)
    }

    /// `inza ARGS` on the profile directory `profile`, not started yet.
    pub fn command(&self, profile: &str, args: &[&str]) -> Command {
        let mut c = Command::new(bin());
        c.args(args)
            .current_dir(self.dir())
            .env("INZA_DATA_DIR", self.profile_dir(profile))
            .env_remove("INZA_SERVER")
            .env_remove("INZA_PROFILE")
            .env_remove("INZA_CLIENT_ID")
            .env_remove("NO_COLOR");
        c
    }

    /// `inza ARGS` on the profile directory `profile`, with `stdin`.
    pub fn run_in(&self, profile: &str, args: &[&str], stdin: Option<&str>) -> Output {
        let mut c = self.command(profile, args);
        c.stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        let mut child = c.spawn().expect("inza runs");
        {
            let mut i = child.stdin.take().unwrap();
            if let Some(s) = stdin {
                i.write_all(s.as_bytes()).unwrap();
            }
        }
        child.wait_with_output().unwrap()
    }

    /// Runs with `--json`, asserts success, returns the JSON.
    pub fn ok(&self, args: &[&str]) -> Value {
        self.ok_in("profile", args)
    }

    pub fn ok_in(&self, profile: &str, args: &[&str]) -> Value {
        let o = self.run_in(profile, &with_json(args), None);
        assert!(
            o.status.success(),
            "{args:?} failed: {}{}",
            String::from_utf8_lossy(&o.stdout),
            String::from_utf8_lossy(&o.stderr)
        );
        json(&o)
    }

    /// Runs with `--json`, asserts exit status 1 and the error `kind`,
    /// returns the error message.
    pub fn err(&self, args: &[&str], kind: &str) -> String {
        self.err_in("profile", args, kind)
    }

    pub fn err_in(&self, profile: &str, args: &[&str], kind: &str) -> String {
        let o = self.run_in(profile, &with_json(args), None);
        error_of(&o, args, kind)
    }

    pub fn write(&self, rel: &str, text: &str) {
        let p = self.dir().join(rel);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, text).unwrap();
    }

    /// The profile's `config.json`.
    pub fn config(&self, profile: &str) -> Value {
        let b = std::fs::read(self.profile_dir(profile).join("config.json")).unwrap();
        serde_json::from_slice(&b).unwrap()
    }

    pub fn set_config(&self, profile: &str, v: &Value) {
        let d = self.profile_dir(profile);
        std::fs::create_dir_all(&d).unwrap();
        std::fs::write(d.join("config.json"), v.to_string()).unwrap();
    }
}

fn with_json<'a>(args: &[&'a str]) -> Vec<&'a str> {
    let mut v = args.to_vec();
    if !v.contains(&"--json") {
        v.push("--json");
    }
    v
}

pub fn json(o: &Output) -> Value {
    serde_json::from_slice(&o.stdout).unwrap_or_else(|e| {
        panic!(
            "not JSON ({e}): {}\nstderr: {}",
            String::from_utf8_lossy(&o.stdout),
            String::from_utf8_lossy(&o.stderr)
        )
    })
}

/// Asserts an error with `kind` (exit 1, the JSON envelope on stdout);
/// returns its message.
pub fn error_of(o: &Output, args: &[&str], kind: &str) -> String {
    assert_eq!(
        o.status.code(),
        Some(1),
        "{args:?}: {}{}",
        String::from_utf8_lossy(&o.stdout),
        String::from_utf8_lossy(&o.stderr)
    );
    let v = json(o);
    assert_eq!(v["error"]["kind"], kind, "{args:?}: {v}");
    v["error"]["message"].as_str().unwrap().to_string()
}

pub fn stdout(o: &Output) -> String {
    String::from_utf8_lossy(&o.stdout).into_owned()
}

/// The `field` strings of each item of a JSON array.
pub fn strings(v: &Value, field: &str) -> Vec<String> {
    v.as_array()
        .unwrap_or_else(|| panic!("not an array: {v}"))
        .iter()
        .map(|x| x[field].as_str().unwrap_or_default().to_string())
        .collect()
}
