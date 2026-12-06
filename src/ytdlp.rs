//! yt-dlp integration: search/resolve links, download audio as tagged MP3s with
//! square cover art (ffmpeg does the conversion/embedding).
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use anyhow::{Context as _, Result, anyhow};
use futures::channel::mpsc::UnboundedSender;

#[derive(Clone)]
pub struct Hit {
    pub id: String,
    pub title: String,
    pub channel: String,
    pub duration: Option<f32>,
    pub url: String,
    pub thumb_url: Option<String>,
}

pub enum Event {
    Progress(f32),
    Processing,
    Done(PathBuf),
    Failed(String),
}

/// Find a CLI tool. GUI apps launched from Finder don't inherit the shell PATH,
/// so check the usual Homebrew/pip locations too.
pub fn tool(name: &str) -> Option<PathBuf> {
    let mut dirs: Vec<PathBuf> = vec!["/opt/homebrew/bin".into(), "/usr/local/bin".into()];
    if let Some(home) = dirs::home_dir() {
        dirs.push(home.join(".local/bin"));
    }
    if let Some(path) = std::env::var_os("PATH") {
        dirs.extend(std::env::split_paths(&path));
    }
    dirs.into_iter().map(|d| d.join(name)).find(|p| p.is_file())
}

pub fn looks_like_url(q: &str) -> bool {
    q.starts_with("http://") || q.starts_with("https://") || q.starts_with("www.") || q.contains("youtu.be/")
}

/// Search YouTube, or resolve a pasted link (video or playlist) into entries.
pub fn search(query: &str) -> Result<Vec<Hit>> {
    let yt = tool("yt-dlp").ok_or_else(|| anyhow!("yt-dlp not found"))?;
    let target = if looks_like_url(query) { query.to_string() } else { format!("ytsearch12:{query}") };
    let out = Command::new(yt)
        .args(["--flat-playlist", "-j", "--no-warnings", "--playlist-end", "50", &target])
        .stdin(Stdio::null())
        .output()
        .context("running yt-dlp")?;

    let hits: Vec<Hit> = String::from_utf8_lossy(&out.stdout)
        .lines()
        .filter_map(|l| serde_json::from_str::<serde_json::Value>(l).ok())
        .filter_map(|v| parse_hit(&v))
        .collect();

    if hits.is_empty() && !out.status.success() {
        let err = String::from_utf8_lossy(&out.stderr);
        let line = err.lines().rev().find(|l| l.contains("ERROR")).unwrap_or("yt-dlp failed");
        return Err(anyhow!(line.trim_start_matches("ERROR: ").to_string()));
    }
    Ok(hits)
}

fn parse_hit(v: &serde_json::Value) -> Option<Hit> {
    let s = |k: &str| v.get(k).and_then(|x| x.as_str()).map(str::to_string);
    let id = s("id")?;
    let is_youtube = s("ie_key").is_some_and(|k| k == "Youtube") || s("extractor_key").is_some_and(|k| k == "Youtube");
    let url = s("webpage_url").or_else(|| s("url")).or_else(|| is_youtube.then(|| format!("https://www.youtube.com/watch?v={id}")))?;
    let thumb_url = if is_youtube {
        Some(format!("https://i.ytimg.com/vi/{id}/mqdefault.jpg"))
    } else {
        v.get("thumbnails")
            .and_then(|t| t.as_array())
            .and_then(|a| a.last())
            .and_then(|t| t.get("url"))
            .and_then(|u| u.as_str())
            .map(str::to_string)
            .or_else(|| s("thumbnail"))
    };
    Some(Hit {
        title: s("title").unwrap_or_else(|| id.clone()),
        channel: s("channel").or_else(|| s("uploader")).unwrap_or_default(),
        duration: v.get("duration").and_then(|d| d.as_f64()).map(|d| d as f32),
        id,
        url,
        thumb_url,
    })
}

/// Fetch a thumbnail (small; uses the system curl).
pub fn fetch_bytes(url: &str) -> Option<Vec<u8>> {
    let out = Command::new("curl").args(["-sfL", "--max-time", "15", url]).output().ok()?;
    (out.status.success() && !out.stdout.is_empty()).then_some(out.stdout)
}

/// Blocking: download `url` as MP3 into `out_dir`, reporting progress on `tx`.
pub fn download(url: &str, out_dir: &Path, tx: UnboundedSender<Event>) {
    let send = |e| {
        let _ = tx.unbounded_send(e);
    };
    let Some(yt) = tool("yt-dlp") else {
        return send(Event::Failed("yt-dlp not found".into()));
    };
    if let Err(e) = std::fs::create_dir_all(out_dir) {
        return send(Event::Failed(format!("Can't create {}: {e}", out_dir.display())));
    }

    let mut cmd = Command::new(yt);
    if let Some(ff) = tool("ffmpeg") {
        cmd.arg("--ffmpeg-location").arg(ff);
    }
    cmd.args([
        "--no-playlist",
        "-f", "bestaudio/best",
        "-x", "--audio-format", "mp3", "--audio-quality", "2",
        "--embed-metadata",
        // No album on YouTube: group downloads by channel instead of "Unknown album".
        "--parse-metadata", "%(album,channel,uploader|YouTube)s:%(meta_album)s",
        "--embed-thumbnail", "--convert-thumbnails", "jpg",
        // Crop the 16:9 thumbnail to a centered square for album art.
        "--ppa", "ThumbnailsConvertor+FFmpeg_o:-c:v mjpeg -vf crop=ih:ih",
        "-o", "%(title)s [%(id)s].%(ext)s",
        "--no-simulate", "--progress", "--newline",
        "--progress-template",
        "download:@@P %(progress.downloaded_bytes)s %(progress.total_bytes,progress.total_bytes_estimate)s",
        "--print", "after_move:@@F %(filepath)s",
        "--no-warnings",
    ])
    .arg(url)
    .current_dir(out_dir)
    .stdin(Stdio::null())
    .stdout(Stdio::piped())
    .stderr(Stdio::piped());

    let mut child = match cmd.spawn() {
        Ok(c) => c,
        Err(e) => return send(Event::Failed(format!("Can't run yt-dlp: {e}"))),
    };
    let stderr = child.stderr.take().unwrap();
    let err_thread = std::thread::spawn(move || {
        BufReader::new(stderr).lines().map_while(Result::ok).filter(|l| l.contains("ERROR")).last()
    });

    let mut file = None;
    let mut done_download = false;
    for line in BufReader::new(child.stdout.take().unwrap()).lines().map_while(Result::ok) {
        if let Some(rest) = line.strip_prefix("@@P ") {
            let mut it = rest.split_whitespace().map(|x| x.parse::<f64>().ok());
            if let (Some(Some(got)), Some(Some(total))) = (it.next(), it.next()) {
                if total > 0.0 {
                    let p = (got / total) as f32;
                    send(Event::Progress(p.min(1.0)));
                    if p >= 1.0 && !done_download {
                        done_download = true;
                        send(Event::Processing);
                    }
                }
            }
        } else if let Some(path) = line.strip_prefix("@@F ") {
            file = Some(PathBuf::from(path.trim()));
        }
    }

    let status = child.wait();
    let err = err_thread.join().ok().flatten();
    match (status, file) {
        (Ok(s), Some(f)) if s.success() && f.exists() => send(Event::Done(f)),
        _ => send(Event::Failed(
            err.map(|e| e.trim_start_matches("ERROR: ").to_string()).unwrap_or_else(|| "Download failed".into()),
        )),
    }
}
