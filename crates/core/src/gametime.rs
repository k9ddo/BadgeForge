use crate::discord::{
    DISPATCH_BATCH_LIMIT, DetectableTitle, NETWORK_COOLDOWN_MS, RuntimeClientContext,
    TelemetryEventFabricator, fetch_base_cookies, load_game_catalog, synchronize_credentials,
};
use crate::session::{AccountSessionState, data_dir};
use anyhow::{Result, anyhow};
use chrono::Local;
use serde::{Deserialize, Serialize};
use std::path::PathBuf;
use std::process::Command;
use std::time::Duration;

pub const AUTO_GAME_HOURS: f64 = 0.472;
pub const AUTO_DAILY_HOURS: f64 = 24.0;
pub const SCHEDULE_NAME: &str = "BadgeForge Game Time";
pub const CRON_MARK: &str = "# BadgeForge Game Time";
pub const SCHEDULE_DEFAULT_TIME: &str = "09:00";

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct AutoProgress {
    pub index: usize,
    pub last_id: String,
    pub games: u64,
    pub hours: f64,
    pub runs: u64,
    pub updated: String,
    pub last_result: String,
    pub day: String,
    pub day_hours: f64,
}

pub fn progress_path() -> PathBuf {
    data_dir().join("GameTime").join("gametime_auto.json")
}

pub fn lock_path() -> PathBuf {
    data_dir().join("GameTime").join("gametime_auto.lock")
}

fn today_str() -> String {
    Local::now().format("%Y-%m-%d").to_string()
}

impl AutoProgress {
    pub fn load() -> Self {
        let p = progress_path();
        std::fs::read_to_string(p)
            .ok()
            .and_then(|s| serde_json::from_str(&s).ok())
            .unwrap_or_default()
    }

    pub fn save(&self) {
        let p = progress_path();
        if let Some(parent) = p.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        let tmp = p.with_file_name("gametime_auto.json.tmp");
        if let Ok(json) = serde_json::to_string_pretty(self) {
            if std::fs::write(&tmp, json).is_ok() {
                let _ = std::fs::rename(&tmp, &p);
            }
        }
    }

    pub fn resume_index(&self, titles: &[DetectableTitle]) -> usize {
        let idx = self.index.min(titles.len());
        if !self.last_id.is_empty() && idx > 0 && titles[idx - 1].title_id != self.last_id {
            if let Some(pos) = titles.iter().position(|t| t.title_id == self.last_id) {
                return pos + 1;
            }
        }
        idx
    }

    pub fn hours_today(&self) -> f64 {
        if self.day == today_str() { self.day_hours } else { 0.0 }
    }

    pub fn titles_left_today(&self) -> usize {
        let left = (AUTO_DAILY_HOURS - self.hours_today()).max(0.0);
        (left / AUTO_GAME_HOURS + 1e-9).floor() as usize
    }

    pub fn mark(&mut self, position: usize, title: &DetectableTitle, hours: f64) {
        let today = today_str();
        if self.day != today {
            self.day = today.clone();
            self.day_hours = 0.0;
        }
        self.index = position + 1;
        self.last_id = title.title_id.clone();
        self.games += 1;
        self.hours += hours;
        self.day_hours += hours;
        self.updated = Local::now().format("%Y-%m-%d %H:%M:%S").to_string();
    }
}

pub struct RunLock {
    path: PathBuf,
    held: bool,
}

impl RunLock {
    pub fn acquire() -> Option<Self> {
        let path = lock_path();
        if let Some(parent) = path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        if let Ok(mut f) = std::fs::OpenOptions::new().write(true).create_new(true).open(&path) {
            use std::io::Write;
            let _ = writeln!(f, "{}", std::process::id());
            return Some(Self { path, held: true });
        }
        // stale lock cleanup if older than 2 hours
        if let Ok(meta) = std::fs::metadata(&path) {
            if let Ok(mod_time) = meta.modified() {
                if mod_time.elapsed().unwrap_or_default() > Duration::from_secs(7200) {
                    let _ = std::fs::remove_file(&path);
                    return Self::acquire();
                }
            }
        }
        None
    }
}

impl Drop for RunLock {
    fn drop(&mut self) {
        if self.held {
            let _ = std::fs::remove_file(&self.path);
        }
    }
}

pub async fn run_endpoint_batch<F: FnMut(String)>(
    client: &reqwest::Client,
    state: &mut AccountSessionState,
    mut log: F,
) -> Result<(usize, bool)> {
    let _lock = RunLock::acquire().ok_or_else(|| anyhow!("Another Game Time run is already active"))?;

    if state.token.is_empty() {
        return Err(anyhow!("Account token is required"));
    }

    let ctx = RuntimeClientContext::initialize(client).await;
    state.fetched_at = 0;
    synchronize_credentials(client, state, &ctx.encoded_properties).await?;

    let fresh_cookie = fetch_base_cookies(client).await;
    if !fresh_cookie.is_empty() {
        state.cookie = fresh_cookie;
        let _ = state.persist();
        log("Fetched fresh cookie from discord.com".into());
    }

    log("Loading detectable games catalog...".into());
    let titles = load_game_catalog(client).await?;
    if titles.is_empty() {
        return Err(anyhow!("Detectable games catalog is empty"));
    }

    let mut progress = AutoProgress::load();
    let start = progress.resume_index(&titles);
    let remaining = titles.len().saturating_sub(start);
    if remaining == 0 {
        log(format!("All {} titles already submitted ({:.1}h total)", progress.games, progress.hours));
        return Ok((0, false));
    }

    let per_run = progress.titles_left_today();
    if per_run == 0 {
        log(format!("Today's {AUTO_DAILY_HOURS}h cap already reached ({:.1}h)", progress.hours_today()));
        return Ok((0, false));
    }

    let batch_count = per_run.min(remaining);
    log(format!(
        "Submitting titles {}..{} of {} ({AUTO_GAME_HOURS}h each, {:.1}h this run)",
        start + 1,
        start + batch_count,
        titles.len(),
        batch_count as f64 * AUTO_GAME_HOURS
    ));

    let fabricator = TelemetryEventFabricator::default();
    let duration_ms = (AUTO_GAME_HOURS * 3_600_000.0).round() as u64;
    let mut done = 0usize;
    let mut failed = false;

    for (batch_idx, chunk) in titles[start..start + batch_count].chunks(DISPATCH_BATCH_LIMIT).enumerate() {
        let mut events = Vec::new();
        for title in chunk {
            events.extend(fabricator.assemble_complete_session(title, duration_ms, state, &ctx));
        }
        let status = fabricator.post_telemetry_batch(client, &events, state, &ctx).await;
        if status != 204 {
            log(format!(
                "Batch {} failed (HTTP {status}); stopping at title {}",
                batch_idx + 1,
                start + done + 1
            ));
            failed = true;
            break;
        }
        for (offset, title) in chunk.iter().enumerate() {
            progress.mark(start + done + offset, title, AUTO_GAME_HOURS);
        }
        progress.save();
        done += chunk.len();
        log(format!("Batch {}: {done}/{batch_count} titles accepted", batch_idx + 1));
        tokio::time::sleep(Duration::from_millis(NETWORK_COOLDOWN_MS)).await;
    }

    if done > 0 {
        let hours_done = done as f64 * AUTO_GAME_HOURS;
        progress.runs += 1;
        state.total_games_claimed += done as u64;
        state.total_hours_claimed += hours_done;
        let _ = state.persist();
        log(format!("Completed: {done} title(s), {hours_done:.1}h added"));
    }
    progress.last_result = format!(
        "{} {done} games, {:.1}h{}",
        today_str(),
        done as f64 * AUTO_GAME_HOURS,
        if failed { ", failed" } else { "" }
    );
    progress.save();
    Ok((done, failed))
}

pub fn normalize_time(text: &str) -> Option<String> {
    let t = text.trim();
    let (h, m) = t.split_once(':')?;
    let hh: u8 = h.parse().ok()?;
    let mm: u8 = m.parse().ok()?;
    if hh < 24 && mm < 60 {
        Some(format!("{hh:02}:{mm:02}"))
    } else {
        None
    }
}

pub fn install_schedule(at: &str) -> Result<()> {
    let when = normalize_time(at).ok_or_else(|| anyhow!("Invalid time '{at}', expected HH:MM"))?;
    let exe = std::env::current_exe()?;
    if cfg!(windows) {
        let tr = format!("\"{}\" --run-gametime", exe.display());
        let out = Command::new("schtasks")
            .args(["/Create", "/F", "/SC", "DAILY", "/ST", &when, "/TN", SCHEDULE_NAME, "/TR", &tr])
            .output()?;
        if !out.status.success() {
            return Err(anyhow!("{}", String::from_utf8_lossy(&out.stderr)));
        }
    } else {
        let (hh, mm) = when.split_once(':').unwrap();
        let line = format!("{mm} {hh} * * * \"{}\" --run-gametime {CRON_MARK}", exe.display());
        let existing = Command::new("crontab").arg("-l").output().ok().map(|o| String::from_utf8_lossy(&o.stdout).into_owned()).unwrap_or_default();
        let mut lines: Vec<&str> = existing.lines().filter(|l| !l.contains(CRON_MARK)).collect();
        lines.push(&line);
        let payload = lines.join("\n") + "\n";
        let mut child = Command::new("crontab").arg("-").stdin(std::process::Stdio::piped()).spawn()?;
        if let Some(mut stdin) = child.stdin.take() {
            use std::io::Write;
            stdin.write_all(payload.as_bytes())?;
        }
        let st = child.wait()?;
        if !st.success() {
            return Err(anyhow!("crontab update failed"));
        }
    }
    Ok(())
}

pub fn remove_schedule() -> Result<()> {
    if cfg!(windows) {
        let out = Command::new("schtasks")
            .args(["/Delete", "/F", "/TN", SCHEDULE_NAME])
            .output()?;
        if !out.status.success() {
            return Err(anyhow!("{}", String::from_utf8_lossy(&out.stderr)));
        }
    } else {
        let existing = Command::new("crontab").arg("-l").output().ok().map(|o| String::from_utf8_lossy(&o.stdout).into_owned()).unwrap_or_default();
        let lines: Vec<&str> = existing.lines().filter(|l| !l.contains(CRON_MARK)).collect();
        let payload = if lines.is_empty() { String::new() } else { lines.join("\n") + "\n" };
        let mut child = Command::new("crontab").arg("-").stdin(std::process::Stdio::piped()).spawn()?;
        if let Some(mut stdin) = child.stdin.take() {
            use std::io::Write;
            stdin.write_all(payload.as_bytes())?;
        }
        let _ = child.wait()?;
    }
    Ok(())
}

