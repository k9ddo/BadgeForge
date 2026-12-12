use anyhow::{Result, anyhow};
use serde::Deserialize;
use sha2::{Digest, Sha256};
use std::path::PathBuf;
use std::time::Duration;

const REPO: &str = "k9ddo/BadgeForge";

#[derive(Debug, Deserialize)]
struct ReleaseResp {
    tag_name: String,
}

fn parse_semver(v: &str) -> Option<(u64, u64, u64)> {
    let clean = v.trim().trim_start_matches('v').split('-').next()?;
    let mut parts = clean.split('.');
    let maj = parts.next()?.parse().ok()?;
    let min = parts.next().unwrap_or("0").parse().ok()?;
    let pat = parts.next().unwrap_or("0").parse().ok()?;
    Some((maj, min, pat))
}

pub fn cleanup_old_binary() {
    if let Ok(exe) = std::env::current_exe() {
        let old = exe.with_extension("exe.old");
        if old.exists() {
            let _ = std::fs::remove_file(old);
        }
        let old_unix = PathBuf::from(format!("{}.old", exe.display()));
        if old_unix.exists() {
            let _ = std::fs::remove_file(old_unix);
        }
    }
}

pub async fn check_latest_version(client: &reqwest::Client, current_ver: &str) -> Option<String> {
    let url = format!("https://api.github.com/repos/{REPO}/releases/latest");
    let resp = client
        .get(url)
        .header("User-Agent", "BadgeForge")
        .timeout(Duration::from_secs(4))
        .send()
        .await
        .ok()?;
    if !resp.status().is_success() {
        return None;
    }
    let rel: ReleaseResp = resp.json().await.ok()?;
    let latest_clean = rel.tag_name.trim().trim_start_matches('v').to_string();
    let cur_t = parse_semver(current_ver)?;
    let lat_t = parse_semver(&latest_clean)?;
    if lat_t > cur_t {
        Some(rel.tag_name)
    } else {
        None
    }
}

pub async fn download_and_replace(client: &reqwest::Client, tag: &str) -> Result<PathBuf> {
    let bin_name = if cfg!(windows) {
        "badgeforge-windows-x86_64.exe"
    } else {
        "badgeforge-linux-x86_64"
    };
    let base = format!("https://github.com/{REPO}/releases/download/{tag}");

    let sums_text = client
        .get(format!("{base}/SHA256SUMS"))
        .header("User-Agent", "BadgeForge")
        .timeout(Duration::from_secs(15))
        .send()
        .await?
        .error_for_status()?
        .text()
        .await?;

    let expected_hash = sums_text
        .lines()
        .find_map(|line| {
            let mut it = line.split_whitespace();
            let hash = it.next()?;
            let name = it.next()?.trim_start_matches('*');
            if name == bin_name {
                Some(hash.to_ascii_lowercase())
            } else {
                None
            }
        })
        .ok_or_else(|| anyhow!("Checksum for {bin_name} not found in SHA256SUMS"))?;

    let bytes = client
        .get(format!("{base}/{bin_name}"))
        .header("User-Agent", "BadgeForge")
        .timeout(Duration::from_secs(120))
        .send()
        .await?
        .error_for_status()?
        .bytes()
        .await?;

    let mut hasher = Sha256::new();
    hasher.update(&bytes);
    let actual_hash = format!("{:x}", hasher.finalize());
    if actual_hash != expected_hash {
        return Err(anyhow!(
            "SHA256 mismatch (expected {expected_hash}, got {actual_hash})"
        ));
    }

    let exe = std::env::current_exe()?;
    let dir = exe.parent().ok_or_else(|| anyhow!("Missing exe parent dir"))?;
    let tmp_path = dir.join(format!("{bin_name}.download"));
    std::fs::write(&tmp_path, &bytes)?;

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(&tmp_path, std::fs::Permissions::from_mode(0o755));
    }

    let backup = PathBuf::from(format!("{}.old", exe.display()));
    let _ = std::fs::remove_file(&backup);
    std::fs::rename(&exe, &backup)?;
    if let Err(e) = std::fs::rename(&tmp_path, &exe) {
        let _ = std::fs::rename(&backup, &exe);
        return Err(e.into());
    }
    Ok(exe)
}

