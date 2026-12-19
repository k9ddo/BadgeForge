use crate::secret_store;
use anyhow::Result;
use serde::{Deserialize, Serialize};
use std::collections::HashSet;
use std::path::PathBuf;
use std::time::{SystemTime, UNIX_EPOCH};

pub const TOKEN_EXPIRY_THRESHOLD_SEC: u64 = 12 * 3600;
const SECRET_FIELDS: &[&str] = &["token", "cookie", "analytics_token", "watcher_token", "github_token"];

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct AccountSessionState {
    pub token: String,
    pub cookie: String,
    pub fingerprint: String,
    pub analytics_token: String,
    pub watcher_token: String,
    pub github_user: String,
    pub github_token: String,
    pub fetched_at: u64,
    pub used_games: Vec<String>,
    pub total_games_claimed: u64,
    pub total_hours_claimed: f64,
    pub total_stream_hours_claimed: f64,
    pub total_stream_sessions: u64,
    pub last_guild_id: String,
    pub last_channel_id: String,
    pub stream_mode: u8,
    pub stream_break_min: u32,
    pub stream_own_hours: f64,
    pub stream_own_break_min: u32,
    pub stream_channel_id: String,
    pub stream_channel_name: String,
    pub stream_debug: bool,
    pub theme: String,
    #[serde(skip)]
    unreadable: HashSet<String>,
}

impl Default for AccountSessionState {
    fn default() -> Self {
        Self {
            token: String::new(),
            cookie: String::new(),
            fingerprint: String::new(),
            analytics_token: String::new(),
            watcher_token: String::new(),
            github_user: String::new(),
            github_token: String::new(),
            fetched_at: 0,
            used_games: Vec::new(),
            total_games_claimed: 0,
            total_hours_claimed: 0.0,
            total_stream_hours_claimed: 0.0,
            total_stream_sessions: 0,
            last_guild_id: String::new(),
            last_channel_id: String::new(),
            stream_mode: 4,
            stream_break_min: 60,
            stream_own_hours: 2.0,
            stream_own_break_min: 20,
            stream_channel_id: String::new(),
            stream_channel_name: String::new(),
            stream_debug: false,
            theme: "Purple".to_string(),
            unreadable: HashSet::new(),
        }
    }
}

pub fn data_dir() -> PathBuf {
    if let Ok(dir) = std::env::var("BADGEFORGE_DIR") {
        return PathBuf::from(dir);
    }
    std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(|d| d.to_path_buf()))
        .unwrap_or_else(|| PathBuf::from("."))
}

pub fn session_path() -> PathBuf {
    data_dir().join("session.json")
}

fn now_sec() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

impl AccountSessionState {
    pub fn restore() -> Self {
        let path = session_path();
        let Ok(raw) = std::fs::read_to_string(&path) else {
            return Self::default();
        };
        let raw = raw.trim_start_matches('\u{feff}');
        let Ok(mut state) = serde_json::from_str::<Self>(raw) else {
            let broken = path.with_file_name(format!("session.json.broken-{}", now_sec()));
            let _ = std::fs::rename(&path, broken);
            return Self::default();
        };

        let mut migrate = false;
        let mut unreadable = HashSet::new();
        for &field in SECRET_FIELDS {
            let stored = state.get_secret(field).to_string();
            if !stored.is_empty() && !secret_store::is_protected(&stored) && secret_store::available() {
                migrate = true;
            }
            let revealed = secret_store::reveal(field, &stored);
            if revealed.is_empty() && secret_store::is_protected(&stored) {
                unreadable.insert(field.to_string());
            }
            state.set_secret(field, revealed);
        }
        state.unreadable = unreadable;
        if migrate {
            let _ = state.persist();
        }
        state
    }

    pub fn persist(&mut self) -> Result<()> {
        let path = session_path();
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let mut existing = std::fs::read_to_string(&path)
            .ok()
            .and_then(|s| serde_json::from_str::<serde_json::Value>(s.trim_start_matches('\u{feff}')).ok())
            .and_then(|v| v.as_object().cloned())
            .unwrap_or_default();

        let mut obj = serde_json::to_value(&*self)?
            .as_object()
            .cloned()
            .unwrap_or_default();

        for &field in SECRET_FIELDS {
            let val = self.get_secret(field).to_string();
            if val.is_empty() && self.unreadable.contains(field) {
                if let Some(prev) = existing.get(field).cloned() {
                    obj.insert(field.to_string(), prev);
                    continue;
                }
            } else {
                self.unreadable.remove(field);
            }
            obj.insert(
                field.to_string(),
                serde_json::Value::String(secret_store::protect(field, &val)),
            );
        }

        for (k, v) in obj {
            existing.insert(k, v);
        }

        let tmp = path.with_file_name("session.json.tmp");
        let json = serde_json::to_string_pretty(&serde_json::Value::Object(existing))?;
        std::fs::write(&tmp, json)?;
        let _ = secret_store::restrict_file(&tmp, true);
        std::fs::rename(&tmp, &path)?;
        Ok(())
    }

    pub fn requires_refresh(&self) -> bool {
        self.analytics_token.is_empty()
            || now_sec().saturating_sub(self.fetched_at) > TOKEN_EXPIRY_THRESHOLD_SEC
    }

    fn get_secret(&self, field: &str) -> &str {
        match field {
            "token" => &self.token,
            "cookie" => &self.cookie,
            "analytics_token" => &self.analytics_token,
            "watcher_token" => &self.watcher_token,
            "github_token" => &self.github_token,
            _ => "",
        }
    }

    fn set_secret(&mut self, field: &str, val: String) {
        match field {
            "token" => self.token = val,
            "cookie" => self.cookie = val,
            "analytics_token" => self.analytics_token = val,
            "watcher_token" => self.watcher_token = val,
            "github_token" => self.github_token = val,
            _ => {}
        }
    }
}

