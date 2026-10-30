//! A profile: one local store (`inza.sqlite`, a full replica of the
//! account) and its settings (`config.json`: the server and the sign-in),
//! in one directory.
//!
//! The directory is `--data-dir`, else `$INZA_DATA_DIR`, else
//! `<platform data dir>/profiles/<profile>`.

use std::io::Write;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::error::{Error, Result};

/// The saved settings of a profile. `config.json` holds tokens, so it is
/// readable by its owner only.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Config {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub server: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub account: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub token: Option<Token>,
}

/// A sign-in: the access token, and what is needed to refresh it.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Token {
    pub access_token: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub refresh_token: Option<String>,
    /// Unix seconds.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expires_at: Option<i64>,
    /// Where the refresh token is redeemed, with which client ID.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub token_endpoint: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub client_id: Option<String>,
}

/// How long a command waits for another one's write to the store.
const BUSY_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(30);

pub struct Profile {
    pub dir: PathBuf,
    pub cfg: Config,
    /// `--server` or `$INZA_SERVER` for this run; it overrides the saved
    /// server, and `inza login` saves it.
    server_override: Option<String>,
}

impl Profile {
    /// Opens the profile directory. Nothing is created until a command
    /// writes.
    pub fn open(data_dir: Option<PathBuf>, name: &str, server: Option<&str>) -> Result<Profile> {
        let dir = match data_dir {
            Some(d) => d,
            None => {
                check_name(name)?;
                directories::ProjectDirs::from("app", "Inza", "inza")
                    .ok_or_else(|| Error::usage("no home directory: pass --data-dir DIR"))?
                    .data_dir()
                    .join("profiles")
                    .join(name)
            }
        };
        Ok(Profile {
            cfg: read_config(&dir)?,
            dir,
            // An empty `INZA_SERVER` is the same as none.
            server_override: server
                .filter(|s| !s.trim().is_empty())
                .map(normalize_server)
                .transpose()?,
        })
    }

    /// Reads `config.json` again.
    pub fn reload(&mut self) -> Result {
        self.cfg = read_config(&self.dir)?;
        Ok(())
    }

    /// Holds `sync.lock` in the profile directory until the guard drops,
    /// waiting while another process holds it.
    pub fn lock_sync(&self) -> Result<std::fs::File> {
        std::fs::create_dir_all(&self.dir).map_err(|e| Error::io(&self.dir, e))?;
        let path = self.dir.join("sync.lock");
        let f = std::fs::OpenOptions::new()
            .create(true)
            .truncate(false)
            .write(true)
            .open(&path)
            .map_err(|e| Error::io(&path, e))?;
        match f.try_lock() {
            Ok(()) => {}
            Err(std::fs::TryLockError::WouldBlock) => {
                eprintln!(
                    "Waiting for another `inza sync` or `inza login` on this profile to end…"
                );
                f.lock().map_err(|e| Error::io(&path, e))?;
            }
            Err(std::fs::TryLockError::Error(e)) => return Err(Error::io(&path, e)),
        }
        Ok(f)
    }

    /// The server of this run, if any.
    pub fn server(&self) -> Option<&str> {
        self.server_override
            .as_deref()
            .or(self.cfg.server.as_deref())
    }

    /// The server of this run; a saved one that is not a URL (a hand-edited
    /// `config.json`) is an error.
    pub fn require_server(&self) -> Result<String> {
        let s = self.server().ok_or_else(|| {
            Error::usage("no server for this profile: run `inza login --server URL`")
        })?;
        normalize_server(s).map_err(|e| e.context("the server in config.json"))
    }

    /// Opens (or creates) the local store.
    pub fn store(&self) -> Result<inza_core::Store> {
        std::fs::create_dir_all(&self.dir).map_err(|e| Error::io(&self.dir, e))?;
        let path = self.dir.join("inza.sqlite");
        let s = inza_core::Store::open_path(&path).map_err(|e| match &e {
            inza_core::Error::Sqlite(sq)
            | inza_core::Error::Sync(inza_core::sync::Error::Sqlite(sq))
                if sq
                    .sqlite_error_code()
                    .is_some_and(|c| c != rusqlite::ErrorCode::CannotOpen) =>
            {
                crate::error::storage(sq).context(path.display())
            }
            _ => Error::io(&path, format!("cannot open the local store: {e}")),
        })?;
        // Another inza command can hold the write lock for a while (a large
        // import, a sync): wait for it rather than fail at once.
        s.device()
            .connection()
            .busy_timeout(BUSY_TIMEOUT)
            .map_err(|e| crate::error::storage(&e))?;
        Ok(s)
    }

    /// Saves a sign-in, with the server of this run.
    pub fn save_sign_in(&mut self, account: String, token: Token) -> Result {
        if let Some(s) = &self.server_override {
            self.cfg.server = Some(s.clone());
        }
        self.cfg.account = Some(account);
        self.cfg.token = Some(token);
        self.save()
    }

    /// Writes `config.json` atomically, readable by its owner only.
    pub fn save(&self) -> Result {
        std::fs::create_dir_all(&self.dir).map_err(|e| Error::io(&self.dir, e))?;
        let path = self.dir.join("config.json");
        let tmp = self.dir.join("config.json.tmp");
        let bytes = serde_json::to_vec_pretty(&self.cfg).expect("config serializes");
        write_private(&tmp, &bytes).map_err(|e| Error::io(&tmp, e))?;
        std::fs::rename(&tmp, &path).map_err(|e| Error::io(&path, e))
    }
}

/// `config.json` of a profile directory; none is the default.
fn read_config(dir: &Path) -> Result<Config> {
    let path = dir.join("config.json");
    match std::fs::read(&path) {
        Ok(b) => serde_json::from_slice(&b).map_err(|e| {
            Error::io(
                &path,
                format!("{e}. Fix the file, or move it away and sign in again with `inza login`"),
            )
        }),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Config::default()),
        Err(e) => Err(Error::io(&path, e)),
    }
}

/// Creates (or replaces) `path` with mode 0600 from the start, so a token
/// is never readable by others, not even for a moment.
fn write_private(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    // `mode` applies only to a new file; a leftover one could be wider.
    match std::fs::remove_file(path) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(e),
        _ => {}
    }
    let mut o = std::fs::OpenOptions::new();
    o.write(true).create(true).truncate(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        o.mode(0o600);
    }
    let mut f = o.open(path)?;
    f.write_all(bytes)?;
    f.sync_all()
}

/// A profile name is one path segment: letters, digits, `-`, `_`, `.`.
fn check_name(name: &str) -> Result {
    let ok = !name.is_empty()
        && !name.starts_with('.')
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'));
    if ok {
        Ok(())
    } else {
        Err(Error::usage(format!(
            "profile name `{name}`: use letters, digits, `-`, `_`, and `.` (not first)"
        )))
    }
}

/// `https://host[:port][/path]` without a trailing `/`.
pub fn normalize_server(s: &str) -> Result<String> {
    let t = s.trim().trim_end_matches('/');
    let rest = t
        .strip_prefix("https://")
        .or_else(|| t.strip_prefix("http://"));
    match rest {
        Some(host) if !host.is_empty() && !host.contains(char::is_whitespace) => Ok(t.to_string()),
        _ => Err(Error::usage(format!(
            "server `{s}`: give an http:// or https:// URL, such as https://inza.example.com"
        ))),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn server_urls() {
        assert_eq!(
            normalize_server("https://inza.example.com/").unwrap(),
            "https://inza.example.com"
        );
        assert_eq!(
            normalize_server(" http://localhost:18200 ").unwrap(),
            "http://localhost:18200"
        );
        for bad in ["inza.example.com", "ftp://x", "https://", "https://a b"] {
            assert!(normalize_server(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn profile_names_stay_inside_the_profiles_directory() {
        for ok in ["default", "work", "laptop-2", "a_b.c"] {
            assert!(check_name(ok).is_ok(), "{ok}");
        }
        for bad in ["", "..", "../x", "a/b", ".hidden", "a b"] {
            assert!(check_name(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn config_is_private_and_round_trips() {
        let dir = tempfile::tempdir().unwrap();
        let mut p =
            Profile::open(Some(dir.path().into()), "default", Some("https://x.test/")).unwrap();
        p.save_sign_in(
            "alice".into(),
            Token {
                access_token: "at".into(),
                refresh_token: Some("rt".into()),
                expires_at: Some(10),
                token_endpoint: None,
                client_id: None,
            },
        )
        .unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(dir.path().join("config.json"))
                .unwrap()
                .permissions()
                .mode();
            assert_eq!(mode & 0o777, 0o600);
        }
        let q = Profile::open(Some(dir.path().into()), "default", None).unwrap();
        assert_eq!(q.cfg, p.cfg);
        assert_eq!(q.server(), Some("https://x.test"));
    }

    #[test]
    fn unreadable_config_is_an_error_not_a_silent_sign_out() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("config.json"), b"{not json").unwrap();
        assert!(Profile::open(Some(dir.path().into()), "default", None).is_err());
    }
}

#[cfg(test)]
mod props {
    use super::*;
    use proptest::prelude::*;

    proptest! {
        /// A valid profile name is one segment under the profiles folder.
        #[test]
        fn profile_names_never_leave_the_profiles_folder(name in "[a-zA-Z0-9._/\\\\ -]{0,12}|.*") {
            if check_name(&name).is_ok() {
                let base = Path::new("/base/profiles");
                let p = base.join(&name);
                prop_assert_eq!(p.parent(), Some(base), "{}", name);
                prop_assert!(name != "." && name != "..");
            }
        }

        /// Normalizing is idempotent, keeps the scheme, and never leaves a
        /// trailing `/` or whitespace; a URL without a host is refused.
        #[test]
        fn server_urls_normalize_once(s in "( |\t)?(https?://|ftp://|)[a-z0-9.:/ \t-]{0,20}/*( )?") {
            match normalize_server(&s) {
                Ok(n) => {
                    prop_assert_eq!(normalize_server(&n).ok(), Some(n.clone()));
                    prop_assert!(!n.ends_with('/') && n.trim() == n, "{:?}", n);
                    let host = n.strip_prefix("https://").or_else(|| n.strip_prefix("http://"));
                    prop_assert!(host.is_some_and(|h| !h.is_empty() && !h.contains(char::is_whitespace)), "{:?}", n);
                }
                Err(e) => prop_assert_eq!(e.kind, "usage"),
            }
        }
    }
}
