use crate::discord::{RuntimeClientContext, STREAM_TIERS, USER_AGENT_IDENTIFIER};
use crate::session::{AccountSessionState, data_dir};
use anyhow::{Result, anyhow};
use futures_util::{SinkExt, StreamExt};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};
use tokio_tungstenite::tungstenite::Message;

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct StreamerStats {
    pub hours: f64,
    pub sessions: u64,
}

pub fn stats_path() -> PathBuf {
    data_dir().join("Streamer").join("streamer_stats.json")
}

impl StreamerStats {
    pub fn load() -> Self {
        std::fs::read_to_string(stats_path())
            .ok()
            .and_then(|s| serde_json::from_str(&s).ok())
            .unwrap_or_default()
    }

    pub fn save(&self) {
        let p = stats_path();
        if let Some(parent) = p.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        if let Ok(json) = serde_json::to_string_pretty(self) {
            let _ = std::fs::write(p, json);
        }
    }
}

pub fn tier_for_hours(hours: f64) -> (u8, &'static str, Option<(u8, &'static str, u64)>) {
    let mut current = (0u8, "None");
    let mut next = Some(STREAM_TIERS[0]);
    for (idx, &(lvl, name, req)) in STREAM_TIERS.iter().enumerate() {
        if hours >= req as f64 {
            current = (lvl, name);
            next = STREAM_TIERS.get(idx + 1).copied();
        }
    }
    (current.0, current.1, next)
}

pub fn parse_voice_channel_ref(raw: &str) -> String {
    let trimmed = raw.trim();
    if let Some(idx) = trimmed.rfind('/') {
        let tail = trimmed[idx + 1..].trim();
        if (17..=21).contains(&tail.len()) && tail.chars().all(|c| c.is_ascii_digit()) {
            return tail.to_string();
        }
    }
    if (17..=21).contains(&trimmed.len()) && trimmed.chars().all(|c| c.is_ascii_digit()) {
        return trimmed.to_string();
    }
    String::new()
}

pub async fn find_first_voice_channel(
    client: &reqwest::Client,
    token: &str,
    super_props_b64: &str,
) -> Option<(String, String, String)> {
    let guilds: Vec<Value> = client
        .get("https://discord.com/api/v9/users/@me/guilds")
        .header("authorization", token)
        .header("user-agent", USER_AGENT_IDENTIFIER)
        .header("x-super-properties", super_props_b64)
        .timeout(Duration::from_secs(10))
        .send()
        .await
        .ok()?
        .json()
        .await
        .ok()?;

    for g in guilds.into_iter().take(15) {
        let gid = g.get("id").and_then(|v| v.as_str()).unwrap_or("").to_string();
        if gid.is_empty() {
            continue;
        }
        let Ok(resp) = client
            .get(format!("https://discord.com/api/v9/guilds/{gid}/channels"))
            .header("authorization", token)
            .header("user-agent", USER_AGENT_IDENTIFIER)
            .header("x-super-properties", super_props_b64)
            .timeout(Duration::from_secs(10))
            .send()
            .await
        else {
            continue;
        };
        let Ok(chans) = resp.json::<Vec<Value>>().await else { continue };
        for ch in chans {
            if ch.get("type").and_then(|v| v.as_u64()) == Some(2) {
                let cid = ch.get("id").and_then(|v| v.as_str()).unwrap_or("").to_string();
                let cname = ch.get("name").and_then(|v| v.as_str()).unwrap_or("voice").to_string();
                if !cid.is_empty() {
                    return Some((gid, cid, cname));
                }
            }
        }
    }
    None
}

use base64::{Engine as _, engine::general_purpose::STANDARD};

const STREAM_PREVIEW_JPG: &[u8] = include_bytes!("../../../assets/stream_preview.jpg");

fn stream_preview_data_uri() -> String {
    format!("data:image/jpeg;base64,{}", STANDARD.encode(STREAM_PREVIEW_JPG))
}

async fn post_stream_preview(
    client: &reqwest::Client,
    token: &str,
    super_props_b64: &str,
    stream_key: &str,
) -> u16 {
    let encoded_key = stream_key.replace(':', "%3A");
    let url = format!("https://discord.com/api/v9/streams/{encoded_key}/preview");
    match client
        .post(url)
        .header("authorization", token)
        .header("user-agent", USER_AGENT_IDENTIFIER)
        .header("x-super-properties", super_props_b64)
        .header("origin", "https://discord.com")
        .header("referer", "https://discord.com/channels/@me")
        .json(&json!({ "thumbnail": stream_preview_data_uri() }))
        .timeout(Duration::from_secs(10))
        .send()
        .await
    {
        Ok(r) => r.status().as_u16(),
        Err(_) => 0,
    }
}

pub async fn run_stream_session<F: Fn(String) + Send + Sync + 'static>(
    state: &mut AccountSessionState,
    mut guild_id: String,
    mut channel_id: String,
    duration_minutes: u64,
    stop: Arc<AtomicBool>,
    log: Arc<F>,
) -> Result<()> {
    if state.token.is_empty() {
        return Err(anyhow!("Account token is required"));
    }

    let client = reqwest::Client::new();
    let ctx = RuntimeClientContext::initialize(&client).await;

    if guild_id.is_empty() || channel_id.is_empty() {
        log("Auto-detecting a voice channel from your servers...".into());
        match find_first_voice_channel(&client, &state.token, &ctx.encoded_properties).await {
            Some((g, c, name)) => {
                log(format!("Selected voice channel #{name} ({g}/{c})"));
                guild_id = g;
                channel_id = c;
            }
            None => return Err(anyhow!("No voice channel found; enter Guild ID and Channel ID manually")),
        }
    }

    let started = Instant::now();
    let target_dur = if duration_minutes > 0 {
        Some(Duration::from_secs(duration_minutes * 60))
    } else {
        None
    };
    let group_id: u64 = channel_id.parse().unwrap_or(0);

    while !stop.load(Ordering::Relaxed) {
        if let Some(limit) = target_dur {
            if started.elapsed() >= limit {
                log("Requested stream duration reached, stopping cleanly".into());
                break;
            }
        }

        log(format!("Connecting Go Live gateway for {guild_id}/{channel_id}..."));
        let (ws, _) = match crate::watcher::connect_unbounded_ws(crate::watcher::GATEWAY_URL).await {
            Ok(pair) => pair,
            Err(e) => {
                log(format!("Gateway connect failed: {e}; retrying in 5s"));
                tokio::time::sleep(Duration::from_secs(5)).await;
                continue;
            }
        };
        let (mut write, mut read) = ws.split();

        let mut hb_timer = tokio::time::interval(Duration::from_secs(41));
        let mut seq: Option<u64> = None;
        let mut user_id = String::new();
        let mut session_id = String::new();
        let mut stream_requested = false;
        let mut active_stream_key = String::new();
        let mut preview_timer = tokio::time::interval(Duration::from_secs(60));
        let mut fatal = false;

        while !stop.load(Ordering::Relaxed) {
            if let Some(limit) = target_dur {
                if started.elapsed() >= limit {
                    break;
                }
            }
            tokio::select! {
                _ = hb_timer.tick() => {
                    let hb = json!({ "op": 1, "d": seq });
                    if write.send(Message::Text(hb.to_string().into())).await.is_err() {
                        break;
                    }
                }
                _ = preview_timer.tick(), if !active_stream_key.is_empty() => {
                    let st = post_stream_preview(&client, &state.token, &ctx.encoded_properties, &active_stream_key).await;
                    if st == 204 || st == 200 {
                        log("Stream preview heartbeat sent".into());
                    }
                }
                msg = read.next() => {
                    let frame = match msg {
                        Some(Ok(f)) => f,
                        Some(Err(e)) => {
                            log(format!("Gateway read error: {e}"));
                            break;
                        }
                        None => {
                            log("Gateway stream ended".into());
                            break;
                        }
                    };
                    let text = match frame {
                        Message::Text(t) => t.to_string(),
                        Message::Close(cf) => {
                            if let Some(c) = cf {
                                let code_num: u16 = c.code.into();
                                log(format!("Gateway closed ({code_num}): {}", c.reason));
                                if matches!(code_num, 4004 | 4010 | 4011 | 4013 | 4014) {
                                    fatal = true;
                                }
                            } else {
                                log("Gateway closed by remote".into());
                            }
                            break;
                        }
                        _ => continue,
                    };
                    let Ok(v) = serde_json::from_str::<Value>(&text) else { continue };
                    if let Some(s) = v.get("s").and_then(|x| x.as_u64()) {
                        seq = Some(s);
                    }
                    let op = v.get("op").and_then(|x| x.as_u64()).unwrap_or(99);
                    if op == 7 {
                        log("Gateway requested reconnect (op 7)".into());
                        break;
                    } else if op == 9 {
                        let resumable = v.get("d").and_then(|x| x.as_bool()).unwrap_or(false);
                        log(format!("Gateway invalid session (op 9, resumable={resumable})"));
                        break;
                    } else if op == 10 {
                        let ms = v.pointer("/d/heartbeat_interval").and_then(|x| x.as_u64()).unwrap_or(41250);
                        hb_timer = tokio::time::interval(Duration::from_millis(ms));
                        let ident = json!({
                            "op": 2,
                            "d": {
                                "token": state.token,
                                "capabilities": crate::watcher::CAPABILITIES,
                                "properties": ctx.raw_properties,
                                "presence": { "status": "online", "since": 0, "activities": [], "afk": false }
                            }
                        });
                        let _ = write.send(Message::Text(ident.to_string().into())).await;
                    } else if op == 0 {
                        let t = v.get("t").and_then(|x| x.as_str()).unwrap_or("");
                        let d = &v["d"];
                        match t {
                            "READY" => {
                                user_id = d.pointer("/user/id").and_then(|x| x.as_str()).unwrap_or("").to_string();
                                session_id = d.get("session_id").and_then(|x| x.as_str()).unwrap_or("").to_string();
                                let vs = json!({
                                    "op": 4,
                                    "d": { "guild_id": guild_id, "channel_id": channel_id, "self_mute": true, "self_deaf": false }
                                });
                                let _ = write.send(Message::Text(vs.to_string().into())).await;
                                log(format!("Joining voice channel (user {user_id})..."));
                            }
                            "VOICE_STATE_UPDATE" => {
                                let uid = d.get("user_id").and_then(|x| x.as_str()).unwrap_or("");
                                let cid = d.get("channel_id").and_then(|x| x.as_str()).unwrap_or("");
                                if uid == user_id && cid == channel_id && !stream_requested {
                                    stream_requested = true;
                                    let sc = json!({
                                        "op": 18,
                                        "d": { "type": "guild", "guild_id": guild_id, "channel_id": channel_id, "preferred_region": Value::Null }
                                    });
                                    let _ = write.send(Message::Text(sc.to_string().into())).await;
                                    log("Voice joined — requesting Go Live stream (op 18)...".into());
                                }
                            }
                            "VOICE_SERVER_UPDATE" => {
                                let v_tok = d.get("token").and_then(|x| x.as_str()).unwrap_or("").to_string();
                                let v_ep = d.get("endpoint").and_then(|x| x.as_str()).unwrap_or("").to_string();
                                let v_gid = d.get("guild_id").and_then(|x| x.as_str()).unwrap_or("").to_string();
                                if !stream_requested {
                                    stream_requested = true;
                                    let sc = json!({
                                        "op": 18,
                                        "d": { "type": "guild", "guild_id": guild_id, "channel_id": channel_id, "preferred_region": Value::Null }
                                    });
                                    let _ = write.send(Message::Text(sc.to_string().into())).await;
                                    log("Requesting Go Live stream (op 18)...".into());
                                }
                                if !v_ep.is_empty() && !v_tok.is_empty() {
                                    let uid = user_id.clone();
                                    let sid = session_id.clone();
                                    let cid = channel_id.clone();
                                    let st_flag = stop.clone();
                                    let lg = log.clone();
                                    tokio::spawn(async move {
                                        let _ = crate::watcher::connect_voice_ws(
                                            "voice", &v_ep, &v_gid, &uid, &sid, &v_tok, group_id, Some(&cid), false, None, st_flag, lg,
                                        ).await;
                                    });
                                }
                            }
                            "STREAM_CREATE" => {
                                let sk = d.get("stream_key").and_then(|x| x.as_str()).unwrap_or("").to_string();
                                log(format!("STREAM_CREATE confirmed: {sk}"));
                                if !sk.is_empty() {
                                    let unpause = json!({ "op": 22, "d": { "stream_key": sk, "paused": false } });
                                    let _ = write.send(Message::Text(unpause.to_string().into())).await;
                                    let st = post_stream_preview(&client, &state.token, &ctx.encoded_properties, &sk).await;
                                    if st == 204 || st == 200 {
                                        log("Stream preview image uploaded".into());
                                    }
                                    active_stream_key = sk;
                                }
                            }
                            "STREAM_SERVER_UPDATE" => {
                                let s_tok = d.get("token").and_then(|x| x.as_str()).unwrap_or("").to_string();
                                let s_ep = d.get("endpoint").and_then(|x| x.as_str()).unwrap_or("").to_string();
                                let rtc_id = d
                                    .get("rtc_server_id")
                                    .and_then(|x| x.as_str())
                                    .map(|s| s.to_string())
                                    .unwrap_or_else(|| guild_id.clone());
                                if !s_ep.is_empty() && !s_tok.is_empty() {
                                    let uid = user_id.clone();
                                    let sid = session_id.clone();
                                    let cid = channel_id.clone();
                                    let st_flag = stop.clone();
                                    let lg = log.clone();
                                    log("Connecting Go Live stream voice/DAVE transport...".into());
                                    tokio::spawn(async move {
                                        let _ = crate::watcher::connect_voice_ws(
                                            "stream", &s_ep, &rtc_id, &uid, &sid, &s_tok, group_id, Some(&cid), true, Some(STREAM_PREVIEW_JPG), st_flag, lg,
                                        ).await;
                                    });
                                }
                            }
                            _ => {}
                        }
                    }
                }
            }
        }

        if !user_id.is_empty() {
            let sk = format!("guild:{guild_id}:{channel_id}:{user_id}");
            let sd = json!({ "op": 19, "d": { "stream_key": sk } });
            let _ = write.send(Message::Text(sd.to_string().into())).await;
            let leave = json!({ "op": 4, "d": { "guild_id": Value::Null, "channel_id": Value::Null, "self_mute": false, "self_deaf": false } });
            let _ = write.send(Message::Text(leave.to_string().into())).await;
        }

        if fatal || stop.load(Ordering::Relaxed) {
            break;
        }
        if let Some(limit) = target_dur {
            if started.elapsed() >= limit {
                log("Requested stream duration reached, stopping cleanly".into());
                break;
            }
        }
        log("Gateway disconnected; reconnecting in 3s...".into());
        tokio::time::sleep(Duration::from_secs(3)).await;
    }

    let elapsed_hours = started.elapsed().as_secs_f64() / 3600.0;
    let mut stats = StreamerStats::load();
    stats.hours += elapsed_hours;
    stats.sessions += 1;
    stats.save();

    state.total_stream_hours_claimed += elapsed_hours;
    state.total_stream_sessions += 1;
    let _ = state.persist();
    log(format!("Stream ended ({elapsed_hours:.3}h recorded)"));
    Ok(())
}
