use anyhow::{Context, Result};
use base64::{Engine as _, engine::general_purpose::STANDARD};
use sha2::{Digest, Sha256};
use std::io::Write;
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::{Mutex, OnceLock};

pub const DPAPI_TAG: &str = "dpapi1:";
pub const KEYRING_TAG: &str = "keyring:";
const SERVICE: &str = "badgeforge";

static SCOPE: OnceLock<String> = OnceLock::new();
static RESTRICTED: OnceLock<Mutex<std::collections::HashSet<String>>> = OnceLock::new();

fn scope() -> &'static str {
    SCOPE.get_or_init(|| {
        let exe_dir = std::env::current_exe()
            .ok()
            .and_then(|p| p.parent().map(|d| d.to_string_lossy().into_owned()))
            .unwrap_or_else(|| ".".to_string());
        let mut h = Sha256::new();
        h.update(exe_dir.as_bytes());
        let hex = format!("{:x}", h.finalize());
        hex[..12].to_string()
    })
}

fn item_name(name: &str) -> String {
    format!("{name}@{}", scope())
}

pub fn is_protected(stored: &str) -> bool {
    stored.starts_with(DPAPI_TAG) || stored.starts_with(KEYRING_TAG)
}

pub fn available() -> bool {
    cfg!(windows) || keyring_tool_present()
}

fn keyring_tool_present() -> bool {
    if cfg!(windows) {
        return false;
    }
    Command::new("which")
        .arg("secret-tool")
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .map(|s| s.success())
        .unwrap_or(false)
}

#[cfg(windows)]
fn dpapi_crypt(encrypt: bool, data: &[u8], name: &str) -> Option<Vec<u8>> {
    use windows::Win32::Foundation::{HLOCAL, LocalFree};
    use windows::Win32::Security::Cryptography::{
        CRYPT_INTEGER_BLOB, CRYPTPROTECT_UI_FORBIDDEN, CryptProtectData, CryptUnprotectData,
    };
    use windows::core::PCWSTR;

    let mut in_buf = data.to_vec();
    let mut ent_buf = format!("BadgeForge:{name}").into_bytes();

    let in_blob = CRYPT_INTEGER_BLOB {
        cbData: in_buf.len() as u32,
        pbData: in_buf.as_mut_ptr(),
    };
    let ent_blob = CRYPT_INTEGER_BLOB {
        cbData: ent_buf.len() as u32,
        pbData: ent_buf.as_mut_ptr(),
    };
    let mut out_blob = CRYPT_INTEGER_BLOB::default();

    unsafe {
        let ok = if encrypt {
            let desc: Vec<u16> = "BadgeForge\0".encode_utf16().collect();
            CryptProtectData(
                &in_blob,
                PCWSTR(desc.as_ptr()),
                Some(&ent_blob),
                None,
                None,
                CRYPTPROTECT_UI_FORBIDDEN,
                &mut out_blob,
            )
        } else {
            CryptUnprotectData(
                &in_blob,
                None,
                Some(&ent_blob),
                None,
                None,
                CRYPTPROTECT_UI_FORBIDDEN,
                &mut out_blob,
            )
        };
        if ok.is_err() || out_blob.pbData.is_null() {
            return None;
        }
        let slice = std::slice::from_raw_parts(out_blob.pbData, out_blob.cbData as usize);
        let res = slice.to_vec();
        let _ = LocalFree(HLOCAL(out_blob.pbData as *mut _));
        Some(res)
    }
}

#[cfg(not(windows))]
fn dpapi_crypt(_encrypt: bool, _data: &[u8], _name: &str) -> Option<Vec<u8>> {
    None
}

fn secret_tool(args: &[&str], input: Option<&[u8]>) -> Option<Vec<u8>> {
    let mut cmd = Command::new("secret-tool");
    cmd.args(args)
        .stdin(if input.is_some() { Stdio::piped() } else { Stdio::null() })
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    let mut child = cmd.spawn().ok()?;
    if let (Some(bytes), Some(mut stdin)) = (input, child.stdin.take()) {
        let _ = stdin.write_all(bytes);
    }
    let out = child.wait_with_output().ok()?;
    if out.status.success() { Some(out.stdout) } else { None }
}

pub fn protect(name: &str, value: &str) -> String {
    if value.is_empty() {
        return String::new();
    }
    if cfg!(windows) {
        if let Some(blob) = dpapi_crypt(true, value.as_bytes(), name) {
            return format!("{DPAPI_TAG}{}", STANDARD.encode(blob));
        }
        return value.to_string();
    }
    if keyring_tool_present() {
        let label = format!("BadgeForge {name}");
        let item = item_name(name);
        if secret_tool(
            &["store", "--label", &label, "service", SERVICE, "name", &item],
            Some(value.as_bytes()),
        )
        .is_some()
        {
            return format!("{KEYRING_TAG}{item}");
        }
    }
    value.to_string()
}

pub fn reveal(name: &str, stored: &str) -> String {
    if stored.is_empty() {
        return String::new();
    }
    if let Some(b64) = stored.strip_prefix(DPAPI_TAG) {
        if !cfg!(windows) {
            return String::new();
        }
        let Ok(raw) = STANDARD.decode(b64) else {
            return String::new();
        };
        return dpapi_crypt(false, &raw, name)
            .map(|b| String::from_utf8_lossy(&b).into_owned())
            .unwrap_or_default();
    }
    if let Some(item) = stored.strip_prefix(KEYRING_TAG) {
        return secret_tool(&["lookup", "service", SERVICE, "name", item], None)
            .map(|b| String::from_utf8_lossy(&b).into_owned())
            .unwrap_or_default();
    }
    stored.to_string()
}

pub fn restrict_file(path: &Path, force: bool) -> Result<()> {
    #[cfg(windows)]
    {
        let key = path.canonicalize().unwrap_or_else(|_| path.to_path_buf()).to_string_lossy().into_owned();
        let set = RESTRICTED.get_or_init(|| Mutex::new(Default::default()));
        {
            let mut g = set.lock().unwrap();
            if g.contains(&key) && path.exists() && !force {
                return Ok(());
            }
            g.insert(key);
        }
        let user = std::env::var("USERNAME").context("USERNAME missing")?;
        let domain = std::env::var("USERDOMAIN").unwrap_or_default();
        let who = if domain.is_empty() { user } else { format!("{domain}\\{user}") };
        if !path.exists() {
            let _ = std::fs::OpenOptions::new().create(true).write(true).open(path);
        }
        let _ = Command::new("icacls")
            .arg(path)
            .args(["/inheritance:r", "/grant:r", &format!("{who}:F")])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
    }
    #[cfg(unix)]
    {
        let _ = force;
        use std::os::unix::fs::PermissionsExt;
        if path.exists() {
            let _ = std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600));
        }
    }
    Ok(())
}

