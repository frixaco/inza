//! The desktop account: one local store (`inza.sqlite`) and its settings
//! (`desktop.json`: server URL, sign-in, theme) in the platform data
//! directory, next to but separate from the CLI's profiles.
//!
//! The directory is `--data-dir`, else `$INZA_DESKTOP_DIR`, else
//! `<platform data dir>/desktop` (on macOS
//! `~/Library/Application Support/app.Inza.inza/desktop`; the CLI uses
//! `.../profiles/<name>` under the same root).

use std::path::PathBuf;

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::format::now_ms;

/// The server when none is configured (a local `inza-server`).
pub const DEFAULT_SERVER: &str = "http://localhost:8080";

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ThemeChoice {
    /// The design system's default.
    #[default]
    Light,
    Dark,
    /// Follow the system appearance.
    System,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct Config {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub server: Option<String>,
    /// The account ID the server reported at sign-in.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub account: Option<String>,
    /// The name the learner signed in with (`sub`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub user: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub access_token: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub refresh_token: Option<String>,
    /// Unix seconds.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expires_at: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub token_endpoint: Option<String>,
    /// The OAuth client ID for PKCE or device sign-in (`$INZA_CLIENT_ID`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub client_id: Option<String>,
    #[serde(default)]
    pub theme: ThemeChoice,
}

#[derive(Clone, Debug)]
pub struct Account {
    pub dir: PathBuf,
    pub cfg: Config,
    /// `desktop.json` as this handle last read or wrote it. Another app
    /// instance, or another handle of this one, may have written since;
    /// [`Account::reload`] then reads it again.
    seen: Option<Vec<u8>>,
}

impl Account {
    pub fn default_dir() -> Result<PathBuf, String> {
        if let Some(d) = std::env::var_os("INZA_DESKTOP_DIR") {
            return Ok(PathBuf::from(d));
        }
        Ok(directories::ProjectDirs::from("app", "Inza", "inza")
            .ok_or("no home directory: pass --data-dir")?
            .data_dir()
            .join("desktop"))
    }

    /// Opens the account directory. A `desktop.json` that does not parse
    /// (cut by a power loss, edited by hand) moves to
    /// `desktop.json.damaged`, and the settings start over: the learner
    /// signs in again, and nothing in the database is lost.
    pub fn open(dir: PathBuf) -> Result<Account, String> {
        std::fs::create_dir_all(&dir).map_err(|e| format!("{}: {e}", dir.display()))?;
        let mut acct = Account {
            dir,
            cfg: Config::default(),
            seen: None,
        };
        acct.reload();
        if acct.cfg.client_id.is_none() {
            acct.cfg.client_id = std::env::var("INZA_CLIENT_ID").ok();
        }
        Ok(acct)
    }

    /// Reads `desktop.json` again if it changed since this handle last
    /// read or wrote it.
    pub fn reload(&mut self) {
        let path = self.dir.join("desktop.json");
        let Ok(bytes) = std::fs::read(&path) else {
            return;
        };
        if self.seen.as_ref() == Some(&bytes) {
            return;
        }
        match serde_json::from_slice::<Config>(&bytes) {
            Ok(mut cfg) => {
                if cfg.client_id.is_none() {
                    cfg.client_id = self.cfg.client_id.take();
                }
                self.cfg = cfg;
            }
            Err(e) => {
                eprintln!(
                    "inza-desktop: {} is damaged ({e}); moved to desktop.json.damaged",
                    path.display()
                );
                let _ = std::fs::rename(&path, self.dir.join("desktop.json.damaged"));
            }
        }
        self.seen = Some(bytes);
    }

    /// Changes the settings and saves them. Another app instance on this
    /// directory may have saved since this one read them: `f` applies to
    /// what is on disk, so a theme change here does not undo a sign-in
    /// there.
    pub fn update(
        &mut self,
        f: impl FnOnce(&mut Config) -> Result<(), String>,
    ) -> Result<(), String> {
        self.reload();
        f(&mut self.cfg)?;
        self.save()
    }

    pub fn server(&self) -> String {
        self.cfg
            .server
            .clone()
            .unwrap_or_else(|| DEFAULT_SERVER.into())
            .trim_end_matches('/')
            .to_string()
    }

    pub fn signed_in(&self) -> bool {
        self.cfg.access_token.is_some()
    }

    pub fn store_path(&self) -> PathBuf {
        self.dir.join("inza.sqlite")
    }

    /// Opens the database as `Store::open_path` does, but waits up to 5 s
    /// for a lock that another connection or process holds (the sync
    /// worker creating the store, the CLI with --data-dir), also while
    /// opening. Setting WAL and the schema write upgrade a read lock, and
    /// SQLite fails such an upgrade at once instead of waiting, so a busy
    /// open is tried again.
    pub fn open_store(&self) -> Result<inza_core::Store, String> {
        use std::time::{Duration, Instant};
        let path = self.store_path();
        let open = || -> inza_core::Result<inza_core::Store> {
            let conn = rusqlite::Connection::open(&path)?;
            conn.busy_timeout(Duration::from_secs(5))?;
            conn.pragma_update(None, "journal_mode", "WAL")?;
            inza_core::Store::open(
                conn,
                Box::new(inza_core::sync::device::SystemEnv::default()),
            )
        };
        let end = Instant::now() + Duration::from_secs(5);
        loop {
            match open() {
                Err(inza_core::Error::Sqlite(e))
                    if matches!(
                        e.sqlite_error_code(),
                        Some(
                            rusqlite::ErrorCode::DatabaseBusy | rusqlite::ErrorCode::DatabaseLocked
                        )
                    ) && Instant::now() < end =>
                {
                    std::thread::sleep(Duration::from_millis(50));
                }
                r => return r.map_err(|e| format!("open {}: {e}", path.display())),
            }
        }
    }

    pub fn save(&mut self) -> Result<(), String> {
        let bytes = serde_json::to_vec_pretty(&self.cfg).unwrap_or_default();
        self.write(&bytes)
            .map_err(|e| format!("Inza could not save the settings of this computer: {e}"))?;
        self.seen = Some(bytes);
        Ok(())
    }

    fn write(&self, bytes: &[u8]) -> Result<(), String> {
        std::fs::create_dir_all(&self.dir).map_err(|e| format!("{}: {e}", self.dir.display()))?;
        let p = self.dir.join("desktop.json");
        // Per process: two instances saving at once do not share it.
        let tmp = self
            .dir
            .join(format!("desktop.json.tmp-{}", std::process::id()));
        std::fs::write(&tmp, bytes).map_err(|e| {
            let _ = std::fs::remove_file(&tmp);
            format!("{}: {e}", tmp.display())
        })?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = std::fs::set_permissions(&tmp, std::fs::Permissions::from_mode(0o600));
        }
        std::fs::rename(&tmp, &p).map_err(|e| format!("{}: {e}", p.display()))
    }
}

impl Config {
    /// Stores a token response (`access_token`, `expires_in`,
    /// `refresh_token`).
    pub fn set_token(&mut self, t: &Value, token_endpoint: Option<String>) -> Result<(), String> {
        let at = t["access_token"]
            .as_str()
            .ok_or_else(|| format!("no access token in the response: {t}"))?;
        self.access_token = Some(at.to_string());
        if let Some(rt) = t["refresh_token"].as_str() {
            self.refresh_token = Some(rt.to_string());
        }
        self.expires_at = t["expires_in"].as_i64().map(|s| now_ms() / 1000 + s);
        self.token_endpoint = token_endpoint;
        Ok(())
    }

    pub fn sign_out(&mut self) -> Result<(), String> {
        self.access_token = None;
        self.refresh_token = None;
        self.expires_at = None;
        self.token_endpoint = None;
        self.account = None;
        self.user = None;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tests::TempDir;

    /// A settings file cut by a power loss (empty) or broken by hand: the
    /// app starts with default settings, and the broken file stays beside
    /// for a look.
    #[test]
    fn a_damaged_settings_file_moves_aside_and_the_app_starts() {
        for bad in ["", "{\"server\": \"http://x\", \"access_tok"] {
            let dir = TempDir::new();
            std::fs::write(dir.0.join("desktop.json"), bad).unwrap();
            let mut a = Account::open(dir.0.clone()).unwrap();
            assert!(!a.signed_in());
            assert_eq!(a.server(), DEFAULT_SERVER);
            assert_eq!(
                std::fs::read_to_string(dir.0.join("desktop.json.damaged")).unwrap(),
                bad
            );
            a.update(|c| {
                c.theme = ThemeChoice::Dark;
                Ok(())
            })
            .unwrap();
            assert_eq!(
                Account::open(dir.0.clone()).unwrap().cfg.theme,
                ThemeChoice::Dark
            );
        }
    }

    /// Two app instances on one directory: each one's change keeps the
    /// other's. A sign-in in one is not undone by a theme change in the
    /// other, which read the settings before it.
    #[test]
    fn two_instances_keep_each_others_settings() {
        let dir = TempDir::new();
        let mut one = Account::open(dir.0.clone()).unwrap();
        let mut two = Account::open(dir.0.clone()).unwrap();
        one.update(|c| {
            c.access_token = Some("t".into());
            c.user = Some("ann".into());
            Ok(())
        })
        .unwrap();
        two.update(|c| {
            c.theme = ThemeChoice::Dark;
            Ok(())
        })
        .unwrap();
        one.update(|c| {
            c.server = Some("http://127.0.0.1:18600".into());
            Ok(())
        })
        .unwrap();
        let on_disk = Account::open(dir.0.clone()).unwrap();
        assert_eq!(on_disk.cfg.access_token.as_deref(), Some("t"));
        assert_eq!(on_disk.cfg.theme, ThemeChoice::Dark);
        assert_eq!(on_disk.server(), "http://127.0.0.1:18600");
        assert!(two.signed_in(), "the second instance sees the sign-in");
    }
}
