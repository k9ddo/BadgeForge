use crate::session::{AccountSessionState, data_dir};
use anyhow::{Context, Result, anyhow};
use base64::{Engine as _, engine::general_purpose::STANDARD};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::HashSet;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use uuid::Uuid;

pub const REST_IDENTITY_URL: &str = "https://discord.com/api/v9/users/@me?with_analytics_token=true";
pub const DISCORD_USERS_API: &str = "https://discord.com/api/v9/users";
pub const TELEMETRY_INGEST_URL: &str = "https://discord.com/api/v9/science";
pub const UPSTREAM_METRICS_URL: &str = "https://cordapi.dolfi.es/api/v2/properties/windows";
pub const DISCORD_CATALOG_URL: &str = "https://cdn.discordapp.com/detectables/games.json";

pub const DESKTOP_CLIENT_VERSION: &str = "1.0.9228";
pub const DESKTOP_BUILD_IDENTIFIER: u64 = 594031;
pub const PLATFORM_BUILD_IDENTIFIER: u64 = 79580;
pub const PLATFORM_OS_REVISION: &str = "10.0.26200";
pub const CLIENT_LOCALE: &str = "en-US";
pub const CLIENT_TIMEZONE: &str = "UTC";
pub const USER_AGENT_IDENTIFIER: &str = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) discord/1.0.9228 Chrome/138.0.7204.251 Electron/37.6.0 Safari/537.36";

pub const DISPATCH_BATCH_LIMIT: usize = 50;
pub const NETWORK_COOLDOWN_MS: u64 = 300;
pub const VARIETY_DEFAULT_HOURS: f64 = 1.0;

pub const STREAM_TIERS: &[(u8, &str, u64)] = &[
    (1, "Newcomer", 1),
    (2, "Fledgling", 5),
    (3, "Breakout", 20),
    (4, "Standout", 75),
    (5, "Trendsetter", 150),
    (6, "Headliner", 300),
    (7, "Star", 500),
    (8, "Sensation", 1000),
    (9, "Visionary", 2000),
    (10, "Phenomenon", 5000),
];

#[derive(Debug, Clone)]
pub struct RuntimeClientContext {
    pub heartbeat_session_id: String,
    pub launch_signature_id: String,
    pub encoded_properties: String,
    pub raw_properties: Value,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DetectableTitle {
    pub title_id: String,
    pub display_name: String,
    pub binary_name: String,
}

#[derive(Debug, Clone)]
pub struct UserProfile {
    pub id: String,
    pub username: String,
    pub global_name: String,
    pub discriminator: String,
}

#[derive(Debug, Clone)]
pub struct BadgeInfo {
    pub id: String,
    pub description: String,
}

pub fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

pub fn now_sec() -> u64 {
    now_ms() / 1000
}

pub fn clean_token(raw: &str) -> String {
    let mut s = raw.trim().trim_matches('"').trim_matches('\'').to_string();
    for prefix in ["Bearer ", "Bot "] {
        if let Some(rest) = s.strip_prefix(prefix) {
            s = rest.trim().to_string();
        }
    }
    s
}

pub fn extract_cookie_header(raw: &str) -> String {
    let trimmed = raw.trim();
    for line in trimmed.lines() {
        let lower = line.to_ascii_lowercase();
        if let Some(idx) = lower.find("cookie:") {
            return line[idx + 7..].trim().trim_matches('"').trim_matches('\'').to_string();
        }
    }
    trimmed.to_string()
}

pub fn generate_fallback_properties() -> Value {
    json!({
        "os": "Windows",
        "browser": "Discord Client",
        "release_channel": "stable",
        "client_version": DESKTOP_CLIENT_VERSION,
        "os_version": PLATFORM_OS_REVISION,
        "os_arch": "x64",
        "app_arch": "x64",
        "system_locale": CLIENT_LOCALE,
        "has_client_mods": false,
        "browser_user_agent": USER_AGENT_IDENTIFIER,
        "browser_version": "42.7.1",
        "os_sdk_version": "26200",
        "client_build_number": DESKTOP_BUILD_IDENTIFIER,
        "native_build_number": PLATFORM_BUILD_IDENTIFIER,
        "client_event_source": Value::Null,
        "client_app_state": "focused"
    })
}

pub async fn assemble_super_properties(client: &reqwest::Client, signature_id: &str, session_id: &str) -> (String, Value) {
    let mut props = match client
        .post(UPSTREAM_METRICS_URL)
        .header("content-type", "application/json")
        .header("user-agent", USER_AGENT_IDENTIFIER)
        .body("{}")
        .timeout(Duration::from_secs(10))
        .send()
        .await
    {
        Ok(resp) => resp
            .json::<Value>()
            .await
            .ok()
            .and_then(|v| v.get("properties").cloned())
            .filter(|v| v.is_object())
            .unwrap_or_else(generate_fallback_properties),
        Err(_) => generate_fallback_properties(),
    };

    if let Some(obj) = props.as_object_mut() {
        obj.insert("client_launch_id".into(), Value::String(Uuid::new_v4().to_string()));
        obj.insert("launch_signature".into(), Value::String(signature_id.to_string()));
        obj.insert("client_heartbeat_session_id".into(), Value::String(session_id.to_string()));
    }
    let serialized = serde_json::to_string(&props).unwrap_or_else(|_| "{}".to_string());
    let b64 = STANDARD.encode(serialized.as_bytes());
    (b64, props)
}

impl RuntimeClientContext {
    pub async fn initialize(client: &reqwest::Client) -> Self {
        let hb_session = Uuid::new_v4().to_string();
        let launch_sig = Uuid::new_v4().to_string();
        let (encoded, raw) = assemble_super_properties(client, &launch_sig, &hb_session).await;
        Self {
            heartbeat_session_id: hb_session,
            launch_signature_id: launch_sig,
            encoded_properties: encoded,
            raw_properties: raw,
        }
    }
}

pub async fn fetch_base_cookies(client: &reqwest::Client) -> String {
    let Ok(resp) = client
        .get("https://discord.com/app")
        .header("user-agent", USER_AGENT_IDENTIFIER)
        .timeout(Duration::from_secs(15))
        .send()
        .await
    else {
        return String::new();
    };
    let mut pairs = Vec::new();
    for val in resp.headers().get_all(reqwest::header::SET_COOKIE) {
        if let Ok(s) = val.to_str() {
            if let Some(kv) = s.split(';').next() {
                if kv.contains('=') {
                    pairs.push(kv.trim().to_string());
                }
            }
        }
    }
    pairs.join("; ")
}

pub async fn request_analytics_credential(
    client: &reqwest::Client,
    auth_token: &str,
    super_properties_b64: &str,
) -> Result<(String, UserProfile)> {
    let resp = client
        .get(REST_IDENTITY_URL)
        .header("authorization", auth_token)
        .header("user-agent", USER_AGENT_IDENTIFIER)
        .header("x-super-properties", super_properties_b64)
        .timeout(Duration::from_secs(15))
        .send()
        .await
        .context("Failed to reach Discord @me")?;

    let status = resp.status();
    if status.as_u16() == 401 {
        return Err(anyhow!("Discord rejected the account token (HTTP 401)"));
    }
    if !status.is_success() {
        return Err(anyhow!("Authentication rejected by endpoint (HTTP {})", status.as_u16()));
    }
    let parsed: Value = resp.json().await?;
    let credential = parsed
        .get("analytics_token")
        .and_then(|v| v.as_str())
        .ok_or_else(|| anyhow!("Upstream response omitted analytics_token"))?
        .to_string();
    let profile = UserProfile {
        id: parsed.get("id").and_then(|v| v.as_str()).unwrap_or("").to_string(),
        username: parsed.get("username").and_then(|v| v.as_str()).unwrap_or("").to_string(),
        global_name: parsed.get("global_name").and_then(|v| v.as_str()).unwrap_or("").to_string(),
        discriminator: parsed.get("discriminator").and_then(|v| v.as_str()).unwrap_or("0").to_string(),
    };
    Ok((credential, profile))
}

pub async fn synchronize_credentials(
    client: &reqwest::Client,
    state: &mut AccountSessionState,
    super_props_b64: &str,
) -> Result<Option<UserProfile>> {
    if !state.requires_refresh() {
        return Ok(None);
    }
    let (cred, profile) = request_analytics_credential(client, &state.token, super_props_b64).await?;
    state.analytics_token = cred;
    state.fetched_at = now_sec();
    state.persist()?;
    Ok(Some(profile))
}

pub async fn fetch_user_profile_and_badges(
    client: &reqwest::Client,
    token: &str,
    super_props_b64: &str,
) -> Result<(UserProfile, Vec<BadgeInfo>)> {
    let resp = client
        .get(format!("{DISCORD_USERS_API}/@me"))
        .header("authorization", token)
        .header("user-agent", USER_AGENT_IDENTIFIER)
        .header("x-super-properties", super_props_b64)
        .timeout(Duration::from_secs(15))
        .send()
        .await?;
    if !resp.status().is_success() {
        return Err(anyhow!("HTTP {} fetching @me", resp.status().as_u16()));
    }
    let me: Value = resp.json().await?;
    let profile = UserProfile {
        id: me.get("id").and_then(|v| v.as_str()).unwrap_or("").to_string(),
        username: me.get("username").and_then(|v| v.as_str()).unwrap_or("").to_string(),
        global_name: me.get("global_name").and_then(|v| v.as_str()).unwrap_or("").to_string(),
        discriminator: me.get("discriminator").and_then(|v| v.as_str()).unwrap_or("0").to_string(),
    };
    let mut badges = Vec::new();
    if !profile.id.is_empty() {
        if let Ok(pr) = client
            .get(format!("{DISCORD_USERS_API}/{}/profile", profile.id))
            .header("authorization", token)
            .header("user-agent", USER_AGENT_IDENTIFIER)
            .header("x-super-properties", super_props_b64)
            .timeout(Duration::from_secs(15))
            .send()
            .await
        {
            if let Ok(pv) = pr.json::<Value>().await {
                if let Some(arr) = pv.get("badges").and_then(|b| b.as_array()) {
                    for b in arr {
                        let id = b.get("id").and_then(|v| v.as_str()).unwrap_or("").to_string();
                        let description = b.get("description").and_then(|v| v.as_str()).unwrap_or(&id).to_string();
                        if !id.is_empty() {
                            badges.push(BadgeInfo { id, description });
                        }
                    }
                }
            }
        }
    }
    Ok((profile, badges))
}

const WINDOWS_DEVICE_NAMES: &[&str] = &[
    "CON", "PRN", "AUX", "NUL",
    "COM1", "COM2", "COM3", "COM4", "COM5", "COM6", "COM7", "COM8", "COM9",
    "LPT1", "LPT2", "LPT3", "LPT4", "LPT5", "LPT6", "LPT7", "LPT8", "LPT9",
];

pub fn is_safe_binary_name(name: &str) -> bool {
    if name.is_empty() {
        return false;
    }
    name.split('/').all(|part| {
        !part.is_empty()
            && part != "."
            && part != ".."
            && part == part.trim_end_matches(['.', ' '])
            && !WINDOWS_DEVICE_NAMES.contains(&part.split('.').next().unwrap_or("").to_ascii_uppercase().as_str())
            && !part.chars().any(|c| "<>:\"\\|?*".contains(c) || (c as u32) < 32)
    })
}

pub fn catalog_cache_path() -> PathBuf {
    data_dir().join("data").join("games.json")
}

pub fn parse_catalog_entries(raw_json: &str) -> Result<Vec<DetectableTitle>> {
    let payload: Vec<Value> = serde_json::from_str(raw_json)?;
    let mut catalog = Vec::new();
    let mut registered_ids = HashSet::new();

    for item in payload {
        let record_id = match item.get("id") {
            Some(Value::String(s)) => s.clone(),
            Some(Value::Number(n)) => n.to_string(),
            _ => continue,
        };
        if record_id.is_empty() || !record_id.chars().all(|c| c.is_ascii_digit()) || !registered_ids.insert(record_id.clone()) {
            continue;
        }
        let Some(exes) = item.get("executables").and_then(|e| e.as_array()) else {
            continue;
        };
        let win_bin = exes.iter().find_map(|entry| {
            if entry.get("os").and_then(|v| v.as_str()) == Some("win32") {
                let name = entry.get("name").and_then(|v| v.as_str())?;
                if is_safe_binary_name(name) {
                    return Some(name.to_string());
                }
            }
            None
        });
        let Some(binary_name) = win_bin else {
            continue;
        };
        let display_name = item
            .get("name")
            .and_then(|v| v.as_str())
            .unwrap_or("Unknown Game")
            .to_string();
        catalog.push(DetectableTitle {
            title_id: record_id,
            display_name,
            binary_name,
        });
    }
    Ok(catalog)
}

pub async fn load_game_catalog(client: &reqwest::Client) -> Result<Vec<DetectableTitle>> {
    let cache = catalog_cache_path();
    if let Ok(raw) = std::fs::read_to_string(&cache) {
        if let Ok(titles) = parse_catalog_entries(&raw) {
            if !titles.is_empty() {
                return Ok(titles);
            }
        }
    }
    let raw = client
        .get(DISCORD_CATALOG_URL)
        .header("User-Agent", "Mozilla/5.0")
        .timeout(Duration::from_secs(30))
        .send()
        .await?
        .text()
        .await?;
    if let Some(parent) = cache.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let _ = std::fs::write(&cache, &raw);
    parse_catalog_entries(&raw)
}

pub struct TelemetryEventFabricator {
    sequence: AtomicU64,
}

impl Default for TelemetryEventFabricator {
    fn default() -> Self {
        Self {
            sequence: AtomicU64::new(0),
        }
    }
}

impl TelemetryEventFabricator {
    fn next_seq(&self) -> u64 {
        self.sequence.fetch_add(1, Ordering::Relaxed) + 1
    }

    pub fn construct_launch_payload(
        &self,
        title: &DetectableTitle,
        state: &AccountSessionState,
        ctx: &RuntimeClientContext,
    ) -> Value {
        let ts = now_ms();
        let mut attrs = json!({
            "client_track_timestamp": ts,
            "client_heartbeat_session_id": ctx.heartbeat_session_id,
            "event_sequence_number": self.next_seq(),
            "game": title.display_name,
            "game_id": title.title_id,
            "verified": true,
            "elevated": false,
            "is_launcher": false,
            "game_platform": "desktop",
            "detection_method": "verified_game",
            "is_overlay_enabled": false,
            "is_overlay_game_enabled": true,
            "is_overlay_game_source": "OOP_DEFAULT_DATABASE",
            "fullscreen_type": "UNKNOWN",
            "hardware_display_count": 1,
            "overlay_method": "Disabled",
            "activity_status_enabled": true,
            "activity_status_shared_guilds": [],
            "current_user_status": "online",
            "game_detection_enabled": true,
            "executable_path": title.binary_name,
            "voice_channel_id": Value::Null,
            "voice_channel_type": Value::Null,
            "voice_channel_bitrate": Value::Null,
            "voice_channel_guild_id": Value::Null,
            "hidden_by_distributor": false,
            "game_metadata": Value::Null,
            "client_performance_cpu": Value::Null,
            "client_performance_memory": Value::Null,
            "cpu_core_count": Value::Null,
            "accessibility_features": 0,
            "rendered_locale": CLIENT_LOCALE,
            "launch_signature": ctx.launch_signature_id,
            "client_rtc_state": Value::Null,
            "client_app_state": "focused",
            "client_send_timestamp": ts
        });
        if !state.fingerprint.is_empty() {
            if let Some(obj) = attrs.as_object_mut() {
                obj.insert("executable_fingerprint".into(), Value::String(state.fingerprint.clone()));
            }
        }
        json!({ "type": "launch_game", "properties": attrs })
    }

    pub fn construct_heartbeat_payload(
        &self,
        title: &DetectableTitle,
        duration_ms: u64,
        session_id: &str,
        is_initial: bool,
        is_final: bool,
        event_time_ms: u64,
        ctx: &RuntimeClientContext,
    ) -> Value {
        json!({
            "type": "running_game_heartbeat",
            "properties": {
                "client_track_timestamp": event_time_ms,
                "client_heartbeat_session_id": ctx.heartbeat_session_id,
                "event_sequence_number": self.next_seq(),
                "game_id": title.title_id,
                "game_name": title.display_name,
                "game_metadata": Value::Null,
                "game_executable": title.binary_name,
                "game_detection_enabled": true,
                "initial_heartbeat": is_initial,
                "final_heartbeat": is_final,
                "game_session_id": session_id,
                "duration_tracked_ms": duration_ms,
                "rtc_connection_id": Value::Null,
                "media_session_id": Value::Null,
                "launch_signature": ctx.launch_signature_id,
                "client_app_state": "focused",
                "client_send_timestamp": event_time_ms
            }
        })
    }

    pub fn assemble_complete_session(
        &self,
        title: &DetectableTitle,
        duration_ms: u64,
        state: &AccountSessionState,
        ctx: &RuntimeClientContext,
    ) -> Vec<Value> {
        let session_id = Uuid::new_v4().to_string();
        let current_time = now_ms();
        let origin_time = current_time.saturating_sub(duration_ms);
        vec![
            self.construct_heartbeat_payload(title, 0, &session_id, true, false, origin_time, ctx),
            self.construct_launch_payload(title, state, ctx),
            self.construct_heartbeat_payload(title, duration_ms, &session_id, false, true, current_time, ctx),
        ]
    }

    pub async fn post_telemetry_batch(
        &self,
        client: &reqwest::Client,
        events: &[Value],
        state: &AccountSessionState,
        ctx: &RuntimeClientContext,
    ) -> u16 {
        let envelope = json!({
            "token": state.analytics_token,
            "events": events,
        });
        for attempt in 0..3 {
            let last = attempt == 2;
            let req = client
                .post(TELEMETRY_INGEST_URL)
                .header("accept", "*/*")
                .header("accept-language", CLIENT_LOCALE)
                .header("authorization", &state.token)
                .header("content-type", "application/json")
                .header("cookie", &state.cookie)
                .header("origin", "https://discord.com")
                .header("referer", "https://discord.com/channels/@me")
                .header("user-agent", USER_AGENT_IDENTIFIER)
                .header("x-debug-options", "bugReporterEnabled")
                .header("x-discord-locale", CLIENT_LOCALE)
                .header("x-discord-timezone", CLIENT_TIMEZONE)
                .header("x-super-properties", &ctx.encoded_properties)
                .json(&envelope)
                .timeout(Duration::from_secs(15));

            match req.send().await {
                Ok(resp) => {
                    let code = resp.status().as_u16();
                    if code == 429 && !last {
                        let retry_after = resp
                            .headers()
                            .get("retry-after")
                            .and_then(|v| v.to_str().ok())
                            .and_then(|s| s.parse::<f64>().ok())
                            .unwrap_or(5.0)
                            .clamp(1.0, 60.0);
                        tokio::time::sleep(Duration::from_secs_f64(retry_after)).await;
                        continue;
                    }
                    if code >= 500 && !last {
                        tokio::time::sleep(Duration::from_secs(2 * (attempt + 1))).await;
                        continue;
                    }
                    return code;
                }
                Err(_) if !last => {
                    tokio::time::sleep(Duration::from_secs(2 * (attempt + 1))).await;
                }
                Err(_) => return 0,
            }
        }
        0
    }
}

