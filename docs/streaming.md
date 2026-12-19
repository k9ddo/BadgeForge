# Go Live Streaming & Watcher Guide

## How Streaming Works

For Discord to count **Go Live Streaming** badge hours:

1. Another account (a friend or your **Watcher** alt account) must be in the **same voice channel**. Streaming alone in an empty channel does not count.
2. **Use data to personalize my Discord experience** must be enabled in Discord (`User Settings → Data & Privacy`).

## Integrated Streamer + Watcher

When you start **Go Live Streamer**:
1. **Guild ID / Channel ID:** Press Enter to use `auto` (picks the first voice channel in a server you're already in), or paste a Guild ID and Channel ID/link.
2. **Duration:** Enter minutes (`0` to run until you stop it with `Esc`, `q`, or `Ctrl+C`).
3. **Run Watcher alt in this session too?:** Answer `y` to run your alt account inside the same `LogBox` window alongside `[stream]`.

## Media & Preview

- BadgeForge uploads the embedded stream preview image to `/streams/{key}/preview` on `STREAM_CREATE` and every `60s` after.
- If `ffmpeg` is on `PATH`, BadgeForge also encodes `320×180 @ 10fps` Constrained Baseline H.264 frames, encrypts them with **DAVE E2EE** (`davey::DaveSession`), packetizes into RTP, and sends them over UDP (`aead_aes256_gcm_rtpsize`).
- Badge progress on Discord typically syncs within **24–48 hours**.
