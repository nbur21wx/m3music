//! Streaming playback: yt-dlp resolves a page URL to a direct media URL, and
//! ffmpeg decodes it to raw PCM which feeds a rodio `Source`. Seeking restarts
//! ffmpeg at the new offset (an HTTP range request), so it's near-instant.
use std::io::Read;
use std::process::{Child, Command, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{Receiver, SyncSender, TryRecvError, sync_channel};
use std::time::Duration;

use anyhow::{Context as _, Result, anyhow};
use rodio::source::SeekError;

use crate::ytdlp::tool;

const RATE: u32 = 48_000;
const CHANNELS: u16 = 2;
/// Samples per chunk sent from the decoder thread (~43ms of stereo audio).
const CHUNK: usize = 4096;
/// Chunks buffered ahead (~2s).
const AHEAD: usize = 48;

#[derive(Clone)]
pub struct Resolved {
    pub url: String,
    pub user_agent: Option<String>,
}

/// Ask yt-dlp for the best audio-only stream URL of a page.
pub fn resolve(page_url: &str) -> Result<Resolved> {
    let yt = tool("yt-dlp").ok_or_else(|| anyhow!("yt-dlp not found"))?;
    let out = Command::new(yt)
        .args(["-f", "bestaudio/best", "--no-playlist", "--no-warnings", "-j", page_url])
        .stdin(Stdio::null())
        .output()
        .context("running yt-dlp")?;
    let v: serde_json::Value = serde_json::from_slice(&out.stdout).map_err(|_| {
        let err = String::from_utf8_lossy(&out.stderr);
        anyhow!(err.lines().rev().find(|l| l.contains("ERROR")).unwrap_or("Couldn't resolve stream").to_string())
    })?;
    let url = v.get("url").and_then(|u| u.as_str()).ok_or_else(|| anyhow!("No stream URL"))?;
    // Only the User-Agent matters; passing every header yt-dlp lists makes
    // googlevideo reject the request.
    let user_agent = v
        .get("http_headers")
        .and_then(|h| h.get("User-Agent"))
        .and_then(|u| u.as_str())
        .map(str::to_string);
    Ok(Resolved { url: url.to_string(), user_agent })
}

/// Shared between the audio thread and the UI.
#[derive(Default)]
pub struct StreamStats {
    /// Silent samples emitted while waiting on the network since the last (re)start;
    /// subtracted from the player position so the clock doesn't run ahead.
    pub underrun_samples: AtomicU64,
    pub starved: AtomicBool,
}

pub struct StreamSource {
    resolved: Resolved,
    rx: Receiver<Vec<f32>>,
    buf: Vec<f32>,
    pos: usize,
    total: Option<Duration>,
    stats: Arc<StreamStats>,
}

impl StreamSource {
    pub fn new(resolved: Resolved, total: Option<Duration>) -> (Self, Arc<StreamStats>) {
        let stats = Arc::new(StreamStats::default());
        stats.starved.store(true, Ordering::Relaxed);
        let rx = start_decoder(resolved.clone(), Duration::ZERO);
        (Self { resolved, rx, buf: Vec::new(), pos: 0, total, stats: stats.clone() }, stats)
    }
}

/// Spawn ffmpeg on a helper thread (never on the audio thread) and pump its PCM
/// into a bounded channel. Dropping the receiver stops the pipeline.
fn start_decoder(r: Resolved, start: Duration) -> Receiver<Vec<f32>> {
    let (tx, rx) = sync_channel::<Vec<f32>>(AHEAD);
    std::thread::spawn(move || {
        let Some(ffmpeg) = tool("ffmpeg") else { return };
        let mut cmd = Command::new(ffmpeg);
        cmd.args(["-nostdin", "-v", "error"]);
        if let Some(ua) = &r.user_agent {
            cmd.args(["-user_agent", ua]);
        }
        cmd.args(["-reconnect", "1", "-reconnect_streamed", "1", "-reconnect_delay_max", "4"]);
        if start > Duration::ZERO {
            cmd.args(["-ss", &format!("{:.3}", start.as_secs_f64())]);
        }
        cmd.args(["-i", &r.url, "-vn", "-f", "f32le", "-ac", "2", "-ar", "48000", "pipe:1"])
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null());
        let Ok(child) = cmd.spawn() else { return };
        pump(child, tx);
    });
    rx
}

fn pump(mut child: Child, tx: SyncSender<Vec<f32>>) {
    let mut stdout = child.stdout.take().unwrap();
    let mut bytes = vec![0u8; CHUNK * 4];
    let mut filled = 0;
    loop {
        match stdout.read(&mut bytes[filled..]) {
            Ok(0) | Err(_) => break,
            Ok(n) => filled += n,
        }
        if filled == bytes.len() {
            let samples = bytes.chunks_exact(4).map(|b| f32::from_le_bytes([b[0], b[1], b[2], b[3]])).collect();
            filled = 0;
            if tx.send(samples).is_err() {
                break; // receiver dropped: seek or track change
            }
        }
    }
    // Flush the tail.
    let tail: Vec<f32> = bytes[..filled - filled % 4]
        .chunks_exact(4)
        .map(|b| f32::from_le_bytes([b[0], b[1], b[2], b[3]]))
        .collect();
    if !tail.is_empty() {
        let _ = tx.send(tail);
    }
    let _ = child.kill();
    let _ = child.wait();
}

impl Iterator for StreamSource {
    type Item = rodio::Sample;

    fn next(&mut self) -> Option<Self::Item> {
        loop {
            if self.pos < self.buf.len() {
                let s = self.buf[self.pos];
                self.pos += 1;
                return Some(s as rodio::Sample);
            }
            match self.rx.try_recv() {
                Ok(chunk) => {
                    self.buf = chunk;
                    self.pos = 0;
                    self.stats.starved.store(false, Ordering::Relaxed);
                }
                // Network hasn't caught up: play silence rather than block the audio thread.
                Err(TryRecvError::Empty) => {
                    self.stats.starved.store(true, Ordering::Relaxed);
                    self.stats.underrun_samples.fetch_add(1, Ordering::Relaxed);
                    return Some(0.0);
                }
                Err(TryRecvError::Disconnected) => return None,
            }
        }
    }
}

impl rodio::Source for StreamSource {
    fn current_span_len(&self) -> Option<usize> {
        None
    }

    fn channels(&self) -> rodio::ChannelCount {
        rodio::ChannelCount::new(CHANNELS).unwrap()
    }

    fn sample_rate(&self) -> rodio::SampleRate {
        rodio::SampleRate::new(RATE).unwrap()
    }

    fn total_duration(&self) -> Option<Duration> {
        self.total
    }

    fn try_seek(&mut self, pos: Duration) -> Result<(), SeekError> {
        // Replacing the receiver drops the old one, which stops the old ffmpeg.
        self.rx = start_decoder(self.resolved.clone(), pos);
        self.buf.clear();
        self.pos = 0;
        self.stats.underrun_samples.store(0, Ordering::Relaxed);
        self.stats.starved.store(true, Ordering::Relaxed);
        Ok(())
    }
}

pub fn underrun(stats: &StreamStats) -> Duration {
    let samples = stats.underrun_samples.load(Ordering::Relaxed);
    Duration::from_secs_f64(samples as f64 / (RATE as f64 * CHANNELS as f64))
}
