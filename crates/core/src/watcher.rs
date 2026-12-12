use crate::discord::RuntimeClientContext;
use anyhow::{Result, anyhow};
use davey::{DaveSession, ProposalsOperationType};
use futures_util::{SinkExt, StreamExt};
use serde_json::{Value, json};
use std::collections::HashMap;
use std::num::NonZeroU16;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::net::UdpSocket;
use tokio_tungstenite::{
    connect_async_with_config,
    tungstenite::{Message, protocol::WebSocketConfig},
};

fn ws_config() -> WebSocketConfig {
    let mut cfg = WebSocketConfig::default();
    cfg.max_message_size = None;
    cfg.max_frame_size = None;
    cfg
}

pub async fn connect_unbounded_ws(
    url: &str,
) -> Result<(
    tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>>,
    tokio_tungstenite::tungstenite::handshake::client::Response,
)> {
    Ok(connect_async_with_config(url, Some(ws_config()), false).await?)
}

pub const GATEWAY_URL: &str = "wss://gateway.discord.gg/?v=9&encoding=json";
pub const CAPABILITIES: u64 = 16381;
const MODES: &[&str] = &["aead_aes256_gcm_rtpsize", "aead_xchacha20_poly1305_rtpsize"];

async fn discover_ip(endpoint: &str, ssrc: u32) -> Result<(Arc<UdpSocket>, String, u16)> {
    let sock = UdpSocket::bind("0.0.0.0:0").await?;
    sock.connect(endpoint).await?;
    let mut pkt = [0u8; 74];
    pkt[0..2].copy_from_slice(&1u16.to_be_bytes());
    pkt[2..4].copy_from_slice(&70u16.to_be_bytes());
    pkt[4..8].copy_from_slice(&ssrc.to_be_bytes());

    let mut resp = [0u8; 74];
    for _ in 0..3 {
        sock.send(&pkt).await?;
        if let Ok(Ok(n)) = tokio::time::timeout(Duration::from_secs(5), sock.recv(&mut resp)).await {
            if n >= 74 && resp[1] == 2 {
                let ip_end = resp[8..72].iter().position(|&b| b == 0).unwrap_or(64);
                let ip = String::from_utf8_lossy(&resp[8..8 + ip_end]).into_owned();
                let port = u16::from_be_bytes([resp[72], resp[73]]);
                return Ok((Arc::new(sock), ip, port));
            }
        }
    }
    Err(anyhow!("No reply to UDP discovery"))
}

pub async fn connect_voice_ws(
    label: &str,
    endpoint: &str,
    server_id: &str,
    user_id: &str,
    session_id: &str,
    token: &str,
    group_id: u64,
    channel_id: Option<&str>,
    video: bool,
    preview_jpg: Option<&'static [u8]>,
    stop: Arc<AtomicBool>,
    log: Arc<dyn Fn(String) + Send + Sync>,
) -> Result<()> {
    let host = endpoint.split(':').next().unwrap_or(endpoint);
    let port = endpoint.split(':').nth(1);
    let url = match port {
        Some(p) if !p.is_empty() && p != "80" => format!("wss://{host}:{p}/?v=8"),
        _ => format!("wss://{host}/?v=8"),
    };

    let (ws, _) = connect_unbounded_ws(&url).await?;
    let (mut write, mut read) = ws.split();

    let mut ident_d = json!({
        "server_id": server_id,
        "user_id": user_id,
        "session_id": session_id,
        "token": token,
        "max_dave_protocol_version": davey::DAVE_PROTOCOL_VERSION,
    });
    if let Some(cid) = channel_id {
        ident_d["channel_id"] = Value::String(cid.to_string());
    }
    if video {
        ident_d["video"] = Value::Bool(true);
        ident_d["streams"] = json!([{ "type": "screen", "rid": "100", "quality": 100 }]);
    }
    write
        .send(Message::Text(json!({ "op": 0, "d": ident_d }).to_string().into()))
        .await?;

    let uid_num: u64 = user_id.parse().unwrap_or(0);
    let mut hb_timer = tokio::time::interval(Duration::from_secs(15));
    let mut seq_ack: i64 = -1;
    let dave: Arc<Mutex<Option<DaveSession>>> = Arc::new(Mutex::new(None));
    let mut dave_version: u16 = 0;
    let mut pending_transitions: HashMap<u16, u16> = HashMap::new();
    let mut dave_announced = false;
    let mut mls_failures = 0u8;
    let mut udp_sock: Option<Arc<UdpSocket>> = None;
    let mut audio_ssrc: u32 = 0;
    let mut video_ssrc: u32 = 0;
    let mut rtx_ssrc: u32 = 0;
    let mut video_started = false;

    while !stop.load(Ordering::Relaxed) {
        tokio::select! {
            _ = hb_timer.tick() => {
                let hb = json!({ "op": 3, "d": { "t": crate::discord::now_ms(), "seq_ack": seq_ack } });
                if write.send(Message::Text(hb.to_string().into())).await.is_err() {
                    break;
                }
            }
            msg = read.next() => {
                let Some(Ok(frame)) = msg else { break };
                match frame {
                    Message::Close(_) => break,
                    Message::Binary(bin) => {
                        if bin.len() < 3 {
                            continue;
                        }
                        seq_ack = u16::from_be_bytes([bin[0], bin[1]]) as i64;
                        let op = bin[2];
                        match op {
                            25 => {
                                let mut g = dave.lock().unwrap();
                                if let Some(ds) = g.as_mut() {
                                    let _ = ds.set_external_sender(&bin[3..]);
                                }
                            }
                            27 => {
                                if bin.len() < 4 {
                                    continue;
                                }
                                let kind = if bin[3] == 0 {
                                    ProposalsOperationType::APPEND
                                } else {
                                    ProposalsOperationType::REVOKE
                                };
                                let pkt = {
                                    let mut g = dave.lock().unwrap();
                                    g.as_mut()
                                        .and_then(|ds| ds.process_proposals(kind, &bin[4..], None).ok().flatten())
                                        .map(|cw| {
                                            let mut body = Vec::with_capacity(
                                                1 + cw.commit.len() + cw.welcome.as_ref().map(|w| w.len()).unwrap_or(0),
                                            );
                                            body.push(28);
                                            body.extend_from_slice(&cw.commit);
                                            if let Some(w) = cw.welcome {
                                                body.extend_from_slice(&w);
                                            }
                                            body
                                        })
                                };
                                if let Some(body) = pkt {
                                    let _ = write.send(Message::Binary(body.into())).await;
                                }
                            }
                            29 | 30 => {
                                if bin.len() < 5 {
                                    continue;
                                }
                                let tid = u16::from_be_bytes([bin[3], bin[4]]);
                                let (res, ready_now) = {
                                    let mut g = dave.lock().unwrap();
                                    let Some(ds) = g.as_mut() else { continue };
                                    let r: Result<(), String> = if op == 29 {
                                        ds.process_commit(&bin[5..]).map(|_| ()).map_err(|e| e.to_string())
                                    } else {
                                        ds.process_welcome(&bin[5..], None).map_err(|e| e.to_string())
                                    };
                                    if r.is_ok() {
                                        pending_transitions.insert(tid, dave_version);
                                        let _ = ds.prepare_transition(tid, dave_version);
                                        if tid == 0 {
                                            if let Some(ver) = pending_transitions.remove(&0) {
                                                dave_version = ver;
                                                let _ = ds.execute_transition(0);
                                            }
                                        }
                                    }
                                    (r, ds.is_ready())
                                };
                                match res {
                                    Ok(()) => {
                                        mls_failures = 0;
                                        if tid != 0 {
                                            let _ = write.send(Message::Text(json!({ "op": 23, "d": { "transition_id": tid } }).to_string().into())).await;
                                        }
                                        if ready_now && !dave_announced {
                                            dave_announced = true;
                                            log(format!("[{label}] DAVE E2EE established"));
                                        }
                                    }
                                    Err(e) => {
                                        mls_failures += 1;
                                        if mls_failures >= 3 {
                                            log(format!("[{label}] DAVE MLS failed ({e}), closing link"));
                                            break;
                                        }
                                        let _ = write.send(Message::Text(json!({ "op": 31, "d": { "transition_id": tid } }).to_string().into())).await;
                                        let kp_pkt = if let Some(nz) = NonZeroU16::new(dave_version) {
                                            let mut g = dave.lock().unwrap();
                                            g.as_mut().and_then(|ds| {
                                                ds.reinit(nz, uid_num, group_id, None).ok()?;
                                                let kp = ds.create_key_package().ok()?;
                                                let mut pkt = Vec::with_capacity(1 + kp.len());
                                                pkt.push(26);
                                                pkt.extend_from_slice(&kp);
                                                Some(pkt)
                                            })
                                        } else {
                                            None
                                        };
                                        if let Some(pkt) = kp_pkt {
                                            let _ = write.send(Message::Binary(pkt.into())).await;
                                        }
                                    }
                                }
                            }
                            _ => {}
                        }
                    }
                    Message::Text(text) => {
                        let Ok(v) = serde_json::from_str::<Value>(&text) else { continue };
                        let op = v.get("op").and_then(|x| x.as_u64()).unwrap_or(99);
                        if let Some(s) = v.get("seq").and_then(|x| x.as_i64()) {
                            seq_ack = s;
                        }
                        match op {
                            8 => {
                                let ms = v.pointer("/d/heartbeat_interval").and_then(|x| x.as_u64()).unwrap_or(5000).min(5000);
                                hb_timer = tokio::time::interval(Duration::from_millis(ms));
                            }
                            2 => {
                                let ssrc = v.pointer("/d/ssrc").and_then(|x| x.as_u64()).unwrap_or(0) as u32;
                                audio_ssrc = ssrc;
                                video_ssrc = v
                                    .pointer("/d/streams/0/ssrc")
                                    .and_then(|x| x.as_u64())
                                    .unwrap_or(ssrc as u64 + 1) as u32;
                                rtx_ssrc = v
                                    .pointer("/d/streams/0/rtx_ssrc")
                                    .and_then(|x| x.as_u64())
                                    .unwrap_or(video_ssrc as u64 + 1) as u32;
                                let ip = v.pointer("/d/ip").and_then(|x| x.as_str()).unwrap_or("");
                                let port = v.pointer("/d/port").and_then(|x| x.as_u64()).unwrap_or(0) as u16;
                                let modes: Vec<&str> = v
                                    .pointer("/d/modes")
                                    .and_then(|x| x.as_array())
                                    .map(|a| a.iter().filter_map(|m| m.as_str()).collect())
                                    .unwrap_or_default();
                                let mode = MODES.iter().copied().find(|m| modes.contains(m)).unwrap_or(MODES[0]);
                                if !ip.is_empty() && port > 0 {
                                    match discover_ip(&format!("{ip}:{port}"), ssrc).await {
                                        Ok((sock, ext_ip, ext_port)) => {
                                            let sel = json!({
                                                "op": 1,
                                                "d": {
                                                    "protocol": "udp",
                                                    "address": ext_ip,
                                                    "port": ext_port,
                                                    "mode": mode,
                                                    "data": { "address": ext_ip, "port": ext_port, "mode": mode },
                                                    "codecs": [
                                                        { "name": "opus", "type": "audio", "priority": 1000, "payload_type": 120 },
                                                        { "name": "H264", "type": "video", "priority": 1000, "payload_type": 101, "rtx_payload_type": 102 },
                                                    ],
                                                    "rtc_connection_id": uuid::Uuid::new_v4().to_string(),
                                                    "experiments": [],
                                                }
                                            });
                                            let _ = write.send(Message::Text(sel.to_string().into())).await;
                                            log(format!("[{label}] UDP ready ({ext_ip}:{ext_port}, {mode})"));
                                            let ka_sock = sock.clone();
                                            let ka_stop = stop.clone();
                                            udp_sock = Some(sock);
                                            tokio::spawn(async move {
                                                let mut counter = 0u64;
                                                while !ka_stop.load(Ordering::Relaxed) {
                                                    tokio::time::sleep(Duration::from_secs(5)).await;
                                                    counter += 1;
                                                    if ka_sock.send(&counter.to_be_bytes()).await.is_err() {
                                                        break;
                                                    }
                                                }
                                            });
                                        }
                                        Err(e) => log(format!("[{label}] UDP handshake failed: {e}")),
                                    }
                                }
                            }
                            4 => {
                                dave_version = v.pointer("/d/dave_protocol_version").and_then(|x| x.as_u64()).unwrap_or(0) as u16;
                                let secret_key: Option<[u8; 32]> = v
                                    .pointer("/d/secret_key")
                                    .and_then(|x| x.as_array())
                                    .and_then(|arr| {
                                        if arr.len() != 32 {
                                            return None;
                                        }
                                        let mut key = [0u8; 32];
                                        for (idx, val) in arr.iter().enumerate() {
                                            key[idx] = val.as_u64()? as u8;
                                        }
                                        Some(key)
                                    });
                                log(format!("[{label}] connected (DAVE v{dave_version})"));
                                let kp_pkt = if let Some(nz) = NonZeroU16::new(dave_version) {
                                    let mut g = dave.lock().unwrap();
                                    let ok = match g.as_mut() {
                                        None => match DaveSession::new(nz, uid_num, group_id, None) {
                                            Ok(s) => {
                                                *g = Some(s);
                                                true
                                            }
                                            Err(_) => false,
                                        },
                                        Some(ds) => ds.reinit(nz, uid_num, group_id, None).is_ok(),
                                    };
                                    if ok {
                                        g.as_mut().and_then(|ds| ds.create_key_package().ok()).map(|kp| {
                                            let mut pkt = Vec::with_capacity(1 + kp.len());
                                            pkt.push(26);
                                            pkt.extend_from_slice(&kp);
                                            pkt
                                        })
                                    } else {
                                        None
                                    }
                                } else {
                                    None
                                };
                                if let Some(pkt) = kp_pkt {
                                    let _ = write.send(Message::Binary(pkt.into())).await;
                                }
                                if let (Some(jpg), Some(sock), Some(sk)) = (preview_jpg, udp_sock.as_ref(), secret_key) {
                                    if !video_started && video_ssrc > 0 {
                                        video_started = true;
                                        let video_ann = json!({
                                            "op": 12,
                                            "d": {
                                                "audio_ssrc": audio_ssrc,
                                                "video_ssrc": video_ssrc,
                                                "rtx_ssrc": rtx_ssrc,
                                                "streams": [{
                                                    "type": "video",
                                                    "rid": "100",
                                                    "ssrc": video_ssrc,
                                                    "rtx_ssrc": rtx_ssrc,
                                                    "active": true,
                                                    "quality": 100,
                                                    "max_bitrate": 500000,
                                                    "max_framerate": 10,
                                                    "max_resolution": { "type": "fixed", "width": 320, "height": 180 }
                                                }]
                                            }
                                        });
                                        let _ = write.send(Message::Text(video_ann.to_string().into())).await;
                                        let sock_c = sock.clone();
                                        let dave_c = dave.clone();
                                        let stop_c = stop.clone();
                                        let log_c = log.clone();
                                        tokio::spawn(async move {
                                            crate::video_stream::run_ffmpeg_h264_sender(
                                                jpg, sock_c, sk, video_ssrc, dave_c, stop_c, log_c,
                                            )
                                            .await;
                                        });
                                    }
                                }
                            }
                            21 => {
                                let tid = v.pointer("/d/transition_id").and_then(|x| x.as_u64()).unwrap_or(0) as u16;
                                let ver = v.pointer("/d/protocol_version").and_then(|x| x.as_u64()).unwrap_or(0) as u16;
                                pending_transitions.insert(tid, ver);
                                {
                                    let mut g = dave.lock().unwrap();
                                    if let Some(ds) = g.as_mut() {
                                        let _ = ds.prepare_transition(tid, ver);
                                        if ver == 0 {
                                            ds.set_passthrough_mode(true, Some(120));
                                        }
                                    }
                                    if tid == 0 {
                                        if let Some(ver0) = pending_transitions.remove(&0) {
                                            dave_version = ver0;
                                            if let Some(ds) = g.as_mut() {
                                                let _ = ds.execute_transition(0);
                                            }
                                        }
                                    }
                                }
                                if tid != 0 {
                                    let _ = write.send(Message::Text(json!({ "op": 23, "d": { "transition_id": tid } }).to_string().into())).await;
                                }
                            }
                            22 => {
                                let tid = v.pointer("/d/transition_id").and_then(|x| x.as_u64()).unwrap_or(0) as u16;
                                if let Some(ver) = pending_transitions.remove(&tid) {
                                    dave_version = ver;
                                    let ready_now = {
                                        let mut g = dave.lock().unwrap();
                                        if let Some(ds) = g.as_mut() {
                                            let _ = ds.execute_transition(tid);
                                            ds.is_ready()
                                        } else {
                                            false
                                        }
                                    };
                                    if ready_now && !dave_announced {
                                        dave_announced = true;
                                        log(format!("[{label}] DAVE E2EE established"));
                                    }
                                }
                            }
                            24 => {
                                if v.pointer("/d/epoch").and_then(|x| x.as_u64()) == Some(1) {
                                    let ver = v.pointer("/d/protocol_version").and_then(|x| x.as_u64()).unwrap_or(dave_version as u64) as u16;
                                    dave_version = ver;
                                    let kp_pkt = if let Some(nz) = NonZeroU16::new(ver) {
                                        let mut g = dave.lock().unwrap();
                                        g.as_mut().and_then(|ds| {
                                            ds.reinit(nz, uid_num, group_id, None).ok()?;
                                            let kp = ds.create_key_package().ok()?;
                                            let mut pkt = Vec::with_capacity(1 + kp.len());
                                            pkt.push(26);
                                            pkt.extend_from_slice(&kp);
                                            Some(pkt)
                                        })
                                    } else {
                                        None
                                    };
                                    if let Some(pkt) = kp_pkt {
                                        let _ = write.send(Message::Binary(pkt.into())).await;
                                    }
                                }
                            }
                            _ => {}
                        }
                    }
                    _ => {}
                }
            }
        }
    }
    drop(udp_sock);
    Ok(())
}

pub async fn run_watcher<F: Fn(String) + Send + Sync + 'static>(
    alt_token: String,
    target_user_id: String,
    guild_id: Option<String>,
    channel_id: Option<String>,
    stop: Arc<AtomicBool>,
    log: Arc<F>,
) -> Result<()> {
    let client = reqwest::Client::new();
    let ctx = RuntimeClientContext::initialize(&client).await;

    while !stop.load(Ordering::Relaxed) {
        log("Connecting alt account to Discord Gateway...".into());
        let (ws, _) = match connect_unbounded_ws(GATEWAY_URL).await {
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
        let mut alt_user_id = String::new();
        let mut session_id = String::new();
        let mut active_guild = guild_id.clone().unwrap_or_default();
        let mut active_channel = channel_id.clone().unwrap_or_default();
        let mut joined = false;
        let mut stream_joined = false;

        while !stop.load(Ordering::Relaxed) {
            tokio::select! {
                _ = hb_timer.tick() => {
                    let hb = json!({ "op": 1, "d": seq });
                    if write.send(Message::Text(hb.to_string().into())).await.is_err() {
                        break;
                    }
                }
                msg = read.next() => {
                    let Some(Ok(frame)) = msg else { break };
                    let text = match frame {
                        Message::Text(t) => t.to_string(),
                        Message::Close(_) => break,
                        _ => continue,
                    };
                    let Ok(v) = serde_json::from_str::<Value>(&text) else { continue };
                    if let Some(s) = v.get("s").and_then(|x| x.as_u64()) {
                        seq = Some(s);
                    }
                    let op = v.get("op").and_then(|x| x.as_u64()).unwrap_or(99);
                    if op == 10 {
                        let ms = v.pointer("/d/heartbeat_interval").and_then(|x| x.as_u64()).unwrap_or(41250);
                        hb_timer = tokio::time::interval(Duration::from_millis(ms));
                        let ident = json!({
                            "op": 2,
                            "d": {
                                "token": alt_token,
                                "capabilities": CAPABILITIES,
                                "properties": ctx.raw_properties,
                                "presence": { "status": "online", "since": 0, "activities": [], "afk": false },
                            }
                        });
                        let _ = write.send(Message::Text(ident.to_string().into())).await;
                    } else if op == 0 {
                        let t = v.get("t").and_then(|x| x.as_str()).unwrap_or("");
                        let d = &v["d"];
                        match t {
                            "READY" => {
                                alt_user_id = d.pointer("/user/id").and_then(|x| x.as_str()).unwrap_or("").to_string();
                                session_id = d.get("session_id").and_then(|x| x.as_str()).unwrap_or("").to_string();
                                log(format!("Watcher READY as user {alt_user_id}"));
                                if let (Some(g), Some(c)) = (&guild_id, &channel_id) {
                                    let vs = json!({
                                        "op": 4,
                                        "d": { "guild_id": g, "channel_id": c, "self_mute": true, "self_deaf": false }
                                    });
                                    let _ = write.send(Message::Text(vs.to_string().into())).await;
                                    joined = true;
                                    log(format!("Joining preset voice {g}/{c}"));
                                }
                            }
                            "VOICE_STATE_UPDATE" => {
                                let uid = d.get("user_id").and_then(|x| x.as_str()).unwrap_or("");
                                if uid == target_user_id && !joined {
                                    if let (Some(g), Some(c)) = (
                                        d.get("guild_id").and_then(|x| x.as_str()),
                                        d.get("channel_id").and_then(|x| x.as_str()),
                                    ) {
                                        active_guild = g.to_string();
                                        active_channel = c.to_string();
                                        let vs = json!({
                                            "op": 4,
                                            "d": { "guild_id": g, "channel_id": c, "self_mute": true, "self_deaf": false }
                                        });
                                        let _ = write.send(Message::Text(vs.to_string().into())).await;
                                        joined = true;
                                        log(format!("Following target into voice {g}/{c}"));
                                    }
                                }
                                if uid == target_user_id && d.get("self_stream").and_then(|x| x.as_bool()) == Some(true) && !stream_joined {
                                    if let (Some(g), Some(c)) = (
                                        d.get("guild_id").and_then(|x| x.as_str()),
                                        d.get("channel_id").and_then(|x| x.as_str()),
                                    ) {
                                        let sk = format!("guild:{g}:{c}:{target_user_id}");
                                        let sw = json!({ "op": 20, "d": { "stream_key": sk } });
                                        let _ = write.send(Message::Text(sw.to_string().into())).await;
                                        stream_joined = true;
                                        log(format!("Watching Go Live stream {sk}"));
                                    }
                                }
                            }
                            "VOICE_SERVER_UPDATE" => {
                                let voice_token = d.get("token").and_then(|x| x.as_str()).unwrap_or("").to_string();
                                let voice_endpoint = d.get("endpoint").and_then(|x| x.as_str()).unwrap_or("").to_string();
                                let voice_guild = d.get("guild_id").and_then(|x| x.as_str()).unwrap_or("").to_string();
                                if !voice_endpoint.is_empty() && !voice_token.is_empty() {
                                    let uid = alt_user_id.clone();
                                    let sid = session_id.clone();
                                    let grp: u64 = active_channel.parse().unwrap_or(0);
                                    let cid = if active_channel.is_empty() { None } else { Some(active_channel.clone()) };
                                    let st_flag = stop.clone();
                                    let lg = log.clone();
                                    tokio::spawn(async move {
                                        let _ = connect_voice_ws(
                                            "voice",
                                            &voice_endpoint,
                                            &voice_guild,
                                            &uid,
                                            &sid,
                                            &voice_token,
                                            grp,
                                            cid.as_deref(),
                                            false,
                                            None,
                                            st_flag,
                                            lg,
                                        )
                                        .await;
                                    });
                                }
                            }
                            "STREAM_SERVER_UPDATE" => {
                                let s_token = d.get("token").and_then(|x| x.as_str()).unwrap_or("").to_string();
                                let s_endpoint = d.get("endpoint").and_then(|x| x.as_str()).unwrap_or("").to_string();
                                let s_key = d.get("stream_key").and_then(|x| x.as_str()).unwrap_or("").to_string();
                                let rtc_id = d
                                    .get("rtc_server_id")
                                    .and_then(|x| x.as_str())
                                    .map(|s| s.to_string())
                                    .unwrap_or_else(|| active_guild.clone());
                                if !s_endpoint.is_empty() && !s_token.is_empty() {
                                    let uid = alt_user_id.clone();
                                    let sid = session_id.clone();
                                    let grp: u64 = active_channel.parse().unwrap_or(0);
                                    let cid = if active_channel.is_empty() { None } else { Some(active_channel.clone()) };
                                    let st_flag = stop.clone();
                                    let lg = log.clone();
                                    log(format!("Connecting stream link for {s_key}..."));
                                    tokio::spawn(async move {
                                        let _ = connect_voice_ws(
                                            "stream",
                                            &s_endpoint,
                                            &rtc_id,
                                            &uid,
                                            &sid,
                                            &s_token,
                                            grp,
                                            cid.as_deref(),
                                            true,
                                            None,
                                            st_flag,
                                            lg,
                                        )
                                        .await;
                                    });
                                }
                            }
                            _ => {}
                        }
                    }
                }
            }
        }
        if !stop.load(Ordering::Relaxed) {
            log("Watcher gateway disconnected; reconnecting in 3s...".into());
            tokio::time::sleep(Duration::from_secs(3)).await;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::ws_config;

    #[test]
    fn ws_config_has_no_message_limit() {
        let cfg = ws_config();
        assert_eq!(cfg.max_message_size, None);
        assert_eq!(cfg.max_frame_size, None);
    }
}
