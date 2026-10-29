//! A profile: a local store (`inza.sqlite`) and its settings
//! (`config.json`: server URL and sign-in) in one directory.
//!
//! The directory is `--data-dir`, else `$INZA_DATA_DIR`, else
//! `<platform data dir>/profiles/<profile>` (profile `default`, or
//! `--profile`, or `$INZA_PROFILE`).

use std::path::PathBuf;

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::net::Res;

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct Config {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub server: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub account: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub access_token: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub refresh_token: Option<String>,
    /// Unix seconds.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expires_at: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub token_endpoint: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub client_id: Option<String>,
}

pub struct Profile {
    pub dir: PathBuf,
    pub cfg: Config,
    /// `--server` / `$INZA_SERVER` for this run (overrides the saved one).
    pub server_override: Option<String>,
}

/// The default server when none is configured.
pub const DEFAULT_SERVER: &str = "http://localhost:8080";

impl Profile {
    pub fn open(data_dir: Option<PathBuf>, profile: &str, server: Option<String>) -> Res<Profile> {
        let dir = match data_dir {
            Some(d) => d,
            None => directories::ProjectDirs::from("app", "Inza", "inza")
                .ok_or("no home directory: pass --data-dir")?
                .data_dir()
                .join("profiles")
                .join(profile),
        };
        let cfg = match std::fs::read(dir.join("config.json")) {
            Ok(b) => serde_json::from_slice(&b)
                .map_err(|e| format!("{}: {e}", dir.join("config.json").display()))?,
            Err(_) => Config::default(),
        };
        Ok(Profile {
            dir,
            cfg,
            server_override: server.map(|s| s.trim_end_matches('/').to_string()),
        })
    }

    pub fn server(&self) -> Res<String> {
        Ok(self
            .server_override
            .clone()
            .or_else(|| self.cfg.server.clone())
            .unwrap_or_else(|| DEFAULT_SERVER.into()))
    }

    pub fn store_path(&self) -> PathBuf {
        self.dir.join("inza.sqlite")
    }

    pub fn store(&self) -> Res<inza_core::Store> {
        std::fs::create_dir_all(&self.dir).map_err(|e| format!("{}: {e}", self.dir.display()))?;
        inza_core::Store::open_path(self.store_path())
            .map_err(|e| format!("open {}: {e}", self.store_path().display()))
    }

    pub fn save(&self) -> Res<()> {
        std::fs::create_dir_all(&self.dir).map_err(|e| format!("{}: {e}", self.dir.display()))?;
        let p = self.dir.join("config.json");
        let tmp = self.dir.join("config.json.tmp");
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
    pub fn set_token(
        &mut self,
        t: &Value,
        token_endpoint: Option<String>,
        client_id: Option<String>,
    ) -> Res<()> {
        let at = t["access_token"]
            .as_str()
            .ok_or_else(|| format!("no access token in the response: {t}"))?;
        self.cfg.access_token = Some(at.to_string());
        if let Some(rt) = t["refresh_token"].as_str() {
            self.cfg.refresh_token = Some(rt.to_string());
        }
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_secs() as i64);
        self.cfg.expires_at = t["expires_in"].as_i64().map(|s| now + s);
        self.cfg.token_endpoint = token_endpoint;
        if client_id.is_some() {
            self.cfg.client_id = client_id;
        }
        if let Some(s) = &self.server_override {
            self.cfg.server = Some(s.clone());
        }
        Ok(())
    }
}
