use aes_gcm::{
    Aes256Gcm, KeyInit, Nonce,
    aead::{Aead, Payload},
};
use davey::{Codec, DaveSession, MediaType};
use std::process::Stdio;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use tokio::io::AsyncReadExt;
use tokio::net::UdpSocket;
use tokio::process::Command;

const MAX_RTP_PAYLOAD: usize = 1150;

pub fn h264_rtp_packetize(
    au: &[u8],
    ssrc: u32,
    seq: &mut u16,
    timestamp: u32,
) -> Vec<(Vec<u8>, Vec<u8>)> {
    let nals = split_annex_b(au);
    let mut packets = Vec::new();
    let total_nals = nals.len();

    for (nal_idx, nal) in nals.into_iter().enumerate() {
        if nal.is_empty() {
            continue;
        }
        let is_last_nal = nal_idx + 1 == total_nals;
        if nal.len() <= MAX_RTP_PAYLOAD {
            let hdr = rtp_header(101, is_last_nal, *seq, timestamp, ssrc);
            *seq = seq.wrapping_add(1);
            packets.push((hdr, nal.to_vec()));
        } else {
            let nal_hdr = nal[0];
            let fu_indicator = (nal_hdr & 0xE0) | 28; // FU-A
            let nal_type = nal_hdr & 0x1F;
            let body = &nal[1..];
            let chunk_size = MAX_RTP_PAYLOAD - 2;
            let chunks: Vec<&[u8]> = body.chunks(chunk_size).collect();
            let n_chunks = chunks.len();
            for (c_idx, chunk) in chunks.into_iter().enumerate() {
                let start_bit = if c_idx == 0 { 0x80 } else { 0 };
                let end_bit = if c_idx + 1 == n_chunks { 0x40 } else { 0 };
                let marker = is_last_nal && (c_idx + 1 == n_chunks);
                let fu_header = start_bit | end_bit | nal_type;
                let mut payload = Vec::with_capacity(2 + chunk.len());
                payload.push(fu_indicator);
                payload.push(fu_header);
                payload.extend_from_slice(chunk);
                let hdr = rtp_header(101, marker, *seq, timestamp, ssrc);
                *seq = seq.wrapping_add(1);
                packets.push((hdr, payload));
            }
        }
    }
    packets
}

fn rtp_header(pt: u8, marker: bool, seq: u16, ts: u32, ssrc: u32) -> Vec<u8> {
    let mut h = Vec::with_capacity(12);
    h.push(0x80); // V=2
    h.push(if marker { pt | 0x80 } else { pt & 0x7F });
    h.extend_from_slice(&seq.to_be_bytes());
    h.extend_from_slice(&ts.to_be_bytes());
    h.extend_from_slice(&ssrc.to_be_bytes());
    h
}

fn split_annex_b(data: &[u8]) -> Vec<&[u8]> {
    let mut starts = Vec::new();
    let mut i = 0;
    while i + 3 <= data.len() {
        if i + 4 <= data.len() && data[i..i + 4] == [0, 0, 0, 1] {
            starts.push((i, 4));
            i += 4;
        } else if data[i..i + 3] == [0, 0, 1] {
            starts.push((i, 3));
            i += 3;
        } else {
            i += 1;
        }
    }
    let mut nals = Vec::new();
    for idx in 0..starts.len() {
        let (pos, sc_len) = starts[idx];
        let start = pos + sc_len;
        let end = starts.get(idx + 1).map(|&(p, _)| p).unwrap_or(data.len());
        if start < end {
            nals.push(&data[start..end]);
        }
    }
    nals
}

pub fn encrypt_rtpsize_aes256_gcm(
    cipher: &Aes256Gcm,
    header: &[u8],
    payload: &[u8],
    counter: u32,
) -> Option<Vec<u8>> {
    let mut nonce_bytes = [0u8; 12];
    nonce_bytes[0..4].copy_from_slice(&counter.to_be_bytes());
    let nonce = Nonce::from_slice(&nonce_bytes);
    let ct = cipher
        .encrypt(
            nonce,
            Payload {
                msg: payload,
                aad: header,
            },
        )
        .ok()?;
    let mut out = Vec::with_capacity(header.len() + ct.len() + 4);
    out.extend_from_slice(header);
    out.extend_from_slice(&ct);
    out.extend_from_slice(&counter.to_be_bytes());
    Some(out)
}

pub async fn run_ffmpeg_h264_sender(
    preview_jpg: &'static [u8],
    sock: Arc<UdpSocket>,
    secret_key: [u8; 32],
    video_ssrc: u32,
    dave: Arc<Mutex<Option<DaveSession>>>,
    stop: Arc<AtomicBool>,
    log: Arc<dyn Fn(String) + Send + Sync>,
) {
    if !crate::auto_install::ffmpeg_available() {
        log("ffmpeg not on PATH — streaming hover preview only (install ffmpeg for live video)".into());
        return;
    }

    let img_path = std::env::temp_dir().join("badgeforge_stream_src.jpg");
    if std::fs::write(&img_path, preview_jpg).is_err() {
        return;
    }

    let mut child = match Command::new("ffmpeg")
        .args([
            "-hide_banner",
            "-loglevel",
            "error",
            "-re",
            "-loop",
            "1",
            "-i",
        ])
        .arg(&img_path)
        .args([
            "-vf",
            "scale=320:180,format=yuv420p",
            "-r",
            "10",
            "-c:v",
            "libx264",
            "-profile:v",
            "baseline",
            "-level",
            "3.1",
            "-bf",
            "0",
            "-tune",
            "stillimage",
            "-preset",
            "ultrafast",
            "-g",
            "20",
            "-x264-params",
            "repeat-headers=1:keyint=20:min-keyint=20:scenecut=0",
            "-b:v",
            "150k",
            "-f",
            "h264",
            "pipe:1",
        ])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
    {
        Ok(c) => c,
        Err(e) => {
            log(format!("Failed to start ffmpeg video feed: {e}"));
            return;
        }
    };

    log("ffmpeg H.264 video feed started (320x180 @ 10fps)".into());
    let Some(mut stdout) = child.stdout.take() else {
        let _ = child.kill().await;
        return;
    };

    let Ok(cipher) = Aes256Gcm::new_from_slice(&secret_key) else {
        let _ = child.kill().await;
        return;
    };

    let mut buf = Vec::with_capacity(65536);
    let mut tmp = [0u8; 8192];
    let mut seq: u16 = 1;
    let mut ts: u32 = 9000;
    let mut counter: u32 = 1;
    let mut sent_first = false;
    let mut logged_enc_err = false;

    while !stop.load(Ordering::Relaxed) {
        let n = match stdout.read(&mut tmp).await {
            Ok(0) | Err(_) => break,
            Ok(n) => n,
        };
        buf.extend_from_slice(&tmp[..n]);

        // Process complete frames separated by Access Unit / IDR / non-IDR start codes
        while let Some(cut) = find_frame_boundary(&buf) {
            let frame: Vec<u8> = buf.drain(..cut).collect();
            let payload_frame = {
                let mut g = dave.lock().unwrap();
                if let Some(ds) = g.as_mut() {
                    if ds.is_ready() {
                        match ds.encrypt(MediaType::VIDEO, Codec::H264, &frame) {
                            Ok(enc) => enc.into_owned(),
                            Err(e) => {
                                if !logged_enc_err {
                                    logged_enc_err = true;
                                    log(format!("DAVE video encrypt error: {e:?}"));
                                }
                                continue;
                            }
                        }
                    } else {
                        frame
                    }
                } else {
                    frame
                }
            };

            for (hdr, rtp_pay) in h264_rtp_packetize(&payload_frame, video_ssrc, &mut seq, ts) {
                if let Some(pkt) = encrypt_rtpsize_aes256_gcm(&cipher, &hdr, &rtp_pay, counter) {
                    counter = counter.wrapping_add(1);
                    let _ = sock.send(&pkt).await;
                }
            }
            if !sent_first {
                sent_first = true;
                log(format!("Streaming live H.264 frames (ssrc={video_ssrc}, {} bytes)", payload_frame.len()));
            }
            ts = ts.wrapping_add(9000); // 90kHz / 10fps
        }
    }

    let _ = child.kill().await;
}

fn find_frame_boundary(buf: &[u8]) -> Option<usize> {
    // Look for a second SPS (type 7) or slice (type 1 / 5) start code after offset 4
    let mut seen_vcl = false;
    let mut i = 0;
    while i + 5 <= buf.len() {
        let sc_len = if buf[i..i + 4] == [0, 0, 0, 1] {
            4
        } else if buf[i..i + 3] == [0, 0, 1] {
            3
        } else {
            i += 1;
            continue;
        };
        let nal_type = buf[i + sc_len] & 0x1F;
        if seen_vcl && matches!(nal_type, 1 | 5 | 7 | 9) {
            return Some(i);
        }
        if matches!(nal_type, 1 | 5) {
            seen_vcl = true;
        }
        i += sc_len + 1;
    }
    None
}

