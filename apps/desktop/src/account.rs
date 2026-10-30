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
}

pub fn now_s() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs() as i64)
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

    pub fn open(dir: PathBuf) -> Result<Account, String> {
        std::fs::create_dir_all(&dir).map_err(|e| format!("{}: {e}", dir.display()))?;
        let path = dir.join("desktop.json");
        let mut cfg: Config = match std::fs::read(&path) {
            Ok(b) => serde_json::from_slice(&b).map_err(|e| format!("{}: {e}", path.display()))?,
            Err(_) => Config::default(),
        };
        if cfg.client_id.is_none() {
            cfg.client_id = std::env::var("INZA_CLIENT_ID").ok();
        }
        Ok(Account { dir, cfg })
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

    pub fn save(&self) -> Result<(), String> {
        self.write()
            .map_err(|e| format!("Inza could not save the settings of this computer: {e}"))
    }

    fn write(&self) -> Result<(), String> {
        std::fs::create_dir_all(&self.dir).map_err(|e| format!("{}: {e}", self.dir.display()))?;
        let p = self.dir.join("desktop.json");
        let tmp = self.dir.join("desktop.json.tmp");
        std::fs::write(
            &tmp,
            serde_json::to_vec_pretty(&self.cfg).unwrap_or_default(),
        )
        .map_err(|e| format!("{}: {e}", tmp.display()))?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = std::fs::set_permissions(&tmp, std::fs::Permissions::from_mode(0o600));
        }
        std::fs::rename(&tmp, &p).map_err(|e| format!("{}: {e}", p.display()))
    }

    /// Stores a token response (`access_token`, `expires_in`,
    /// `refresh_token`).
    pub fn set_token(&mut self, t: &Value, token_endpoint: Option<String>) -> Result<(), String> {
        let at = t["access_token"]
            .as_str()
            .ok_or_else(|| format!("no access token in the response: {t}"))?;
        self.cfg.access_token = Some(at.to_string());
        if let Some(rt) = t["refresh_token"].as_str() {
            self.cfg.refresh_token = Some(rt.to_string());
        }
        self.cfg.expires_at = t["expires_in"].as_i64().map(|s| now_s() + s);
        self.cfg.token_endpoint = token_endpoint;
        Ok(())
    }

    pub fn sign_out(&mut self) {
        self.cfg.access_token = None;
        self.cfg.refresh_token = None;
        self.cfg.expires_at = None;
        self.cfg.token_endpoint = None;
        self.cfg.account = None;
        self.cfg.user = None;
    }
}
