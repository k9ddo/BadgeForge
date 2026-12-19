use anyhow::{Result, bail};
use serde::Deserialize;
use std::time::{Duration, Instant};

pub const STAR_REPO: &str = "k9ddo/BadgeForge";
pub const FOLLOW_USER: &str = "k9ddo";
pub const GITHUB_CLIENT_ID: &str = "Ov23liZNV16wPooLNspZ";

#[derive(Debug, Deserialize)]
pub struct DeviceCodeResp {
    pub device_code: String,
    pub user_code: String,
    #[serde(default = "default_verify_uri")]
    pub verification_uri: String,
    #[serde(default = "default_expires")]
    pub expires_in: u64,
    #[serde(default = "default_interval")]
    pub interval: u64,
}

fn default_verify_uri() -> String {
    "https://github.com/login/device".to_string()
}
fn default_expires() -> u64 {
    900
}
fn default_interval() -> u64 {
    5
}

#[derive(Debug, Deserialize)]
struct TokenPollResp {
    access_token: Option<String>,
    error: Option<String>,
    error_description: Option<String>,
    interval: Option<u64>,
}

#[derive(Debug, Deserialize)]
struct GitHubUser {
    login: String,
}

pub async fn start_device_flow(client: &reqwest::Client) -> Result<DeviceCodeResp> {
    let resp = client
        .post("https://github.com/login/device/code")
        .header("User-Agent", "BadgeForge")
        .header("Accept", "application/json")
        .form(&[("client_id", GITHUB_CLIENT_ID), ("scope", "")])
        .timeout(Duration::from_secs(15))
        .send()
        .await?;

    let status = resp.status();
    if !status.is_success() {
        let body = resp.text().await.unwrap_or_default();
        bail!("GitHub device code request failed (HTTP {status}): {body}");
    }
    let parsed: DeviceCodeResp = resp.json().await?;
    Ok(parsed)
}

pub async fn poll_device_token(
    client: &reqwest::Client,
    device_code: &str,
    mut interval_sec: u64,
    expires_in: u64,
) -> Result<String> {
    let deadline = Instant::now() + Duration::from_secs(expires_in.max(60));
    interval_sec = interval_sec.max(2);

    while Instant::now() < deadline {
        tokio::time::sleep(Duration::from_secs(interval_sec)).await;

        let resp = match client
            .post("https://github.com/login/oauth/access_token")
            .header("User-Agent", "BadgeForge")
            .header("Accept", "application/json")
            .form(&[
                ("client_id", GITHUB_CLIENT_ID),
                ("device_code", device_code),
                ("grant_type", "urn:ietf:params:oauth:grant-type:device_code"),
            ])
            .timeout(Duration::from_secs(15))
            .send()
            .await
        {
            Ok(r) => r,
            Err(_) => continue,
        };

        let status = resp.status().as_u16();
        if status == 429 {
            interval_sec += 5;
            continue;
        }
        if status >= 500 {
            continue;
        }

        let Ok(body) = resp.json::<TokenPollResp>().await else {
            continue;
        };

        if let Some(tok) = body.access_token {
            if !tok.is_empty() {
                return Ok(tok);
            }
        }

        match body.error.as_deref() {
            Some("authorization_pending") => continue,
            Some("slow_down") => {
                interval_sec = body.interval.unwrap_or(interval_sec + 5);
                continue;
            }
            Some("access_denied") => bail!("GitHub login was cancelled"),
            Some("expired_token") => bail!("GitHub login timed out"),
            Some(other) => {
                let desc = body.error_description.unwrap_or_default();
                if desc.is_empty() {
                    bail!("GitHub login failed ({other})");
                }
                bail!("GitHub login failed ({other}: {desc})");
            }
            None => bail!("GitHub login failed (HTTP {status})"),
        }
    }

    bail!("GitHub login timed out")
}

pub async fn check_star(client: &reqwest::Client, token: &str) -> (Option<bool>, u16, Option<String>) {
    let url = format!("https://api.github.com/user/starred/{STAR_REPO}");
    let resp = match client
        .get(url)
        .header("User-Agent", "BadgeForge")
        .header("Accept", "application/vnd.github+json")
        .bearer_auth(token)
        .timeout(Duration::from_secs(15))
        .send()
        .await
    {
        Ok(r) => r,
        Err(e) => return (None, 0, Some(e.to_string())),
    };

    let st = resp.status().as_u16();
    match st {
        204 => (Some(true), st, None),
        404 => (Some(false), st, None),
        403 | 429 => (None, st, Some(format!("GitHub rate limit hit (HTTP {st})"))),
        _ => (None, st, Some(format!("HTTP {st}"))),
    }
}

pub async fn check_follow(
    client: &reqwest::Client,
    token: &str,
) -> (Option<bool>, String, u16, Option<String>) {
    let me_resp = match client
        .get("https://api.github.com/user")
        .header("User-Agent", "BadgeForge")
        .header("Accept", "application/vnd.github+json")
        .bearer_auth(token)
        .timeout(Duration::from_secs(15))
        .send()
        .await
    {
        Ok(r) => r,
        Err(e) => return (None, String::new(), 0, Some(e.to_string())),
    };

    let me_status = me_resp.status().as_u16();
    if me_status != 200 {
        return (None, String::new(), me_status, Some(format!("HTTP {me_status}")));
    }

    let Ok(me) = me_resp.json::<GitHubUser>().await else {
        return (None, String::new(), me_status, Some("invalid user payload".to_string()));
    };
    let login = me.login;
    if login.is_empty() {
        return (None, String::new(), me_status, Some("empty GitHub login".to_string()));
    }
    if login.eq_ignore_ascii_case(FOLLOW_USER) {
        return (Some(true), login, 204, None);
    }

    let url = format!("https://api.github.com/users/{login}/following/{FOLLOW_USER}");
    let f_resp = match client
        .get(url)
        .header("User-Agent", "BadgeForge")
        .header("Accept", "application/vnd.github+json")
        .bearer_auth(token)
        .timeout(Duration::from_secs(15))
        .send()
        .await
    {
        Ok(r) => r,
        Err(e) => return (None, login, 0, Some(e.to_string())),
    };

    let fst = f_resp.status().as_u16();
    match fst {
        204 => (Some(true), login, fst, None),
        404 => (Some(false), login, fst, None),
        403 | 429 => (None, login, fst, Some(format!("GitHub rate limit hit (HTTP {fst})"))),
        _ => (None, login, fst, Some(format!("HTTP {fst}"))),
    }
}

pub fn open_browser(url: &str) -> bool {
    use std::process::{Command, Stdio};
    #[cfg(windows)]
    {
        Command::new("rundll32")
            .args(["url.dll,FileProtocolHandler", url])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .is_ok()
    }
    #[cfg(target_os = "macos")]
    {
        Command::new("open")
            .arg(url)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .is_ok()
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        Command::new("xdg-open")
            .arg(url)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .is_ok()
    }
}

