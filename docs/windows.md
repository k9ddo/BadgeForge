# Windows Guide

## Quick Install

```powershell
irm https://github.com/k9ddo/BadgeForge/releases/latest/download/install.ps1 | iex
```

- Installs `badgeforge.exe` to `%LOCALAPPDATA%\BadgeForge\badgeforge.exe`.
- Verifies `SHA256SUMS` before writing anything.
- Re-running the installer skips downloading if your installed binary already matches the latest release's SHA256.
- Your `session.json` is never overwritten.

## Optional: Live Video Frames (`ffmpeg`)

Go Live Streamer uploads `stream_preview.jpg` to `/streams/{key}/preview` automatically. To also stream live `320×180 @ 10fps` Constrained Baseline H.264 video frames over UDP/DAVE, install `ffmpeg`:

```powershell
winget install --id Gyan.FFmpeg --exact
```

Restart your terminal after installing so `ffmpeg` is on `PATH`.

## Daily Game Time Scheduler

From **Game Time → Install Daily Task**, BadgeForge registers a Windows Task Scheduler job (`BadgeForge Game Time`) that runs:

```powershell
badgeforge.exe --run-gametime
```

This submits up to Discord's `24h`/day cap (`0.472h` per detectable title) and resumes from `GameTime\gametime_auto.json`.

## Credential Storage

`session.json` encrypts your Discord token, `cf_clearance` cookie, analytics token, Watcher alt token, and GitHub token using **Windows DPAPI** (`CryptProtectData`, tied to your Windows user account) and restricts file permissions with `icacls`.

## Taskbar & Terminal Icon

`badgeforge.exe` embeds `assets/icon.ico` in its PE resources and calls `WM_SETICON` on `GetConsoleWindow()`.
- Classic `conhost.exe` / double-click shortcuts display the BadgeForge icon in the titlebar and taskbar.
- **Windows Terminal (`wt.exe`)** owns its own tab/taskbar icon and ignores `WM_SETICON` from child CLI processes.
