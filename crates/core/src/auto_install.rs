use std::process::Command;

pub fn ffmpeg_available() -> bool {
    Command::new("ffmpeg")
        .arg("-version")
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status()
        .map(|s| s.success())
        .unwrap_or(false)
}

pub fn install_ffmpeg_hint() -> &'static str {
    if cfg!(windows) {
        "winget install --id Gyan.FFmpeg --exact"
    } else if cfg!(target_os = "macos") {
        "brew install ffmpeg"
    } else {
        "sudo apt-get install -y ffmpeg  (or dnf/pacman/apk)"
    }
}

pub fn install_ffmpeg() -> Result<(), String> {
    if ffmpeg_available() {
        return Ok(());
    }
    if cfg!(windows) {
        let status = Command::new("winget")
            .args([
                "install",
                "--id",
                "Gyan.FFmpeg",
                "--exact",
                "--silent",
                "--accept-package-agreements",
                "--accept-source-agreements",
            ])
            .status()
            .map_err(|e| format!("winget failed: {e}"))?;
        if status.success() {
            return Ok(());
        }
        return Err("winget exited with non-zero status; install ffmpeg manually".into());
    }
    Err(format!("Install ffmpeg manually: {}", install_ffmpeg_hint()))
}

