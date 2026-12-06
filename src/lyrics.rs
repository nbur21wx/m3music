//! Lyrics lookup: embedded tags → sidecar .lrc/.txt → disk cache → LRCLIB (lrclib.net).
//! Synced (LRC) lyrics are preferred; plain text is used when that's all there is.
use std::path::{Path, PathBuf};
use std::process::Command;

use lofty::file::TaggedFileExt;
use lofty::tag::ItemKey;

#[derive(Clone)]
pub struct Line {
    pub time: f32,
    pub text: String,
}

#[derive(Clone)]
pub enum Lyrics {
    Synced(Vec<Line>),
    Plain(Vec<String>),
}

impl Lyrics {
    /// Index of the line being sung at `pos` seconds (synced only).
    pub fn active_line(&self, pos: f32) -> Option<usize> {
        match self {
            Lyrics::Synced(lines) => lines.iter().rposition(|l| l.time <= pos),
            Lyrics::Plain(_) => None,
        }
    }
}

pub struct Query {
    pub path: Option<PathBuf>,
    pub title: String,
    pub artist: String,
    pub album: String,
    pub duration: f32,
    pub is_stream: bool,
}

// ------------------------------------------------------------------ parsing

/// Parse LRC (`[mm:ss.xx] text`, multiple stamps per line, `[offset:±ms]`).
/// Falls back to plain lines when there are no timestamps.
pub fn parse(text: &str) -> Option<Lyrics> {
    let mut lines = Vec::new();
    let mut offset = 0.0f32;
    let mut plain = Vec::new();

    for raw in text.lines() {
        let mut rest = raw.trim();
        let mut stamps = Vec::new();
        while let Some(inner) = rest.strip_prefix('[') {
            let Some(end) = inner.find(']') else { break };
            let tag = &inner[..end];
            if let Some(t) = parse_stamp(tag) {
                stamps.push(t);
            } else if let Some(o) = tag.strip_prefix("offset:") {
                offset = o.trim().parse::<f32>().unwrap_or(0.0) / 1000.0;
            }
            rest = inner[end + 1..].trim();
        }
        if stamps.is_empty() {
            if !raw.trim().starts_with('[') {
                plain.push(raw.trim().to_string());
            }
        } else {
            for t in stamps {
                lines.push(Line { time: t, text: rest.to_string() });
            }
        }
    }

    if !lines.is_empty() {
        // LRC offset: positive means lyrics appear sooner.
        for l in &mut lines {
            l.time = (l.time - offset).max(0.0);
        }
        lines.sort_by(|a, b| a.time.total_cmp(&b.time));
        return Some(Lyrics::Synced(lines));
    }
    // Trim leading/trailing blank lines.
    while plain.first().is_some_and(|l| l.is_empty()) {
        plain.remove(0);
    }
    while plain.last().is_some_and(|l| l.is_empty()) {
        plain.pop();
    }
    (!plain.is_empty()).then_some(Lyrics::Plain(plain))
}

fn parse_stamp(tag: &str) -> Option<f32> {
    let (m, s) = tag.split_once(':')?;
    let m: f32 = m.trim().parse().ok()?;
    let s: f32 = s.trim().replace(':', ".").parse().ok()?;
    Some(m * 60.0 + s)
}

// ------------------------------------------------------------------ lookup

/// Blocking: find lyrics for a track, or None.
pub fn find(q: &Query) -> Option<Lyrics> {
    if let Some(path) = &q.path {
        if let Some(l) = embedded(path).or_else(|| sidecar(path)) {
            return Some(l);
        }
    }
    let key = cache_key(q);
    if let Some(l) = cache_dir()
        .and_then(|d| std::fs::read_to_string(d.join(format!("{key}.lrc"))).ok())
        .and_then(|t| parse(&t))
    {
        return Some(l);
    }
    let text = lrclib(q)?;
    if let Some(dir) = cache_dir() {
        let _ = std::fs::create_dir_all(&dir);
        let _ = std::fs::write(dir.join(format!("{key}.lrc")), &text);
    }
    parse(&text)
}

fn embedded(path: &Path) -> Option<Lyrics> {
    let file = lofty::read_from_path(path).ok()?;
    file.tags().iter().find_map(|tag| {
        tag.get_string(ItemKey::Lyrics)
            .or_else(|| tag.get_string(ItemKey::UnsyncLyrics))
            .and_then(parse)
    })
}

fn sidecar(path: &Path) -> Option<Lyrics> {
    ["lrc", "txt"]
        .iter()
        .find_map(|ext| std::fs::read_to_string(path.with_extension(ext)).ok())
        .and_then(|t| parse(&t))
}

fn cache_dir() -> Option<PathBuf> {
    dirs::cache_dir().map(|d| d.join("m3music").join("lyrics"))
}

fn cache_key(q: &Query) -> String {
    let s = format!("{}\u{0}{}\u{0}{}", q.artist.to_lowercase(), q.title.to_lowercase(), q.duration.round());
    format!("{:016x}", s.bytes().fold(0xcbf29ce484222325u64, |h, b| (h ^ b as u64).wrapping_mul(0x100000001b3)))
}

/// Strip video-title noise: "(Official Video)", "[Lyrics]", "ft. X", "Artist - Topic"...
fn clean(s: &str) -> String {
    let mut out = String::new();
    let mut depth = 0;
    for ch in s.chars() {
        match ch {
            '(' | '[' | '【' => depth += 1,
            ')' | ']' | '】' => depth = (depth - 1).max(0),
            _ if depth == 0 => out.push(ch),
            _ => {}
        }
    }
    let lower = out.to_lowercase();
    let cut = [" ft.", " feat.", " ft ", " featuring ", " | ", " official", " lyrics", " (", " - topic"]
        .iter()
        .filter_map(|p| lower.find(p))
        .min()
        .unwrap_or(out.len());
    out[..cut].trim().trim_end_matches("VEVO").trim_matches(|c: char| c == '-' || c == '"' || c.is_whitespace()).to_string()
}

/// (artist, title) best guess, splitting "Artist - Title" video names.
fn guess(q: &Query) -> (String, String) {
    if q.is_stream {
        if let Some((a, t)) = q.title.split_once(" - ").or_else(|| q.title.split_once(" – ")) {
            return (clean(a), clean(t));
        }
        return (clean(&q.artist), clean(&q.title));
    }
    (q.artist.clone(), q.title.clone())
}

fn enc(s: &str) -> String {
    s.bytes()
        .map(|b| match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => (b as char).to_string(),
            _ => format!("%{b:02X}"),
        })
        .collect()
}

fn get_json(url: &str) -> Option<serde_json::Value> {
    let out = Command::new("curl")
        .args(["-sf", "--max-time", "12", "-A", "m3music/0.1 (desktop music player)", url])
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    serde_json::from_slice(&out.stdout).ok()
}

fn pick_text(v: &serde_json::Value) -> Option<String> {
    let s = |k: &str| v.get(k).and_then(|x| x.as_str()).filter(|x| !x.trim().is_empty()).map(str::to_string);
    s("syncedLyrics").or_else(|| s("plainLyrics"))
}

fn lrclib(q: &Query) -> Option<String> {
    const API: &str = "https://lrclib.net/api";
    let (artist, title) = guess(q);
    if title.is_empty() {
        return None;
    }
    let known_artist = !artist.is_empty() && artist != "Unknown artist";

    // 1) Exact signature match (needs artist + duration).
    if known_artist && q.duration > 0.0 {
        let mut url = format!(
            "{API}/get?artist_name={}&track_name={}&duration={}",
            enc(&artist),
            enc(&title),
            q.duration.round() as i64
        );
        if !q.album.is_empty() && q.album != "Unknown album" && !q.is_stream {
            url.push_str(&format!("&album_name={}", enc(&q.album)));
        }
        if let Some(text) = get_json(&url).as_ref().and_then(pick_text) {
            return Some(text);
        }
    }

    // 2) Fuzzy search, scored by duration closeness and synced availability.
    let query = if known_artist { format!("{artist} {title}") } else { title.clone() };
    let results = get_json(&format!("{API}/search?q={}", enc(&query)))?;
    let title_l = title.to_lowercase();
    results
        .as_array()?
        .iter()
        .filter_map(|r| {
            let text = pick_text(r)?;
            let name = r.get("trackName").and_then(|x| x.as_str()).unwrap_or("").to_lowercase();
            let dur = r.get("duration").and_then(|x| x.as_f64()).unwrap_or(0.0) as f32;
            let mut score = 0.0;
            if q.duration > 0.0 && dur > 0.0 {
                let diff = (dur - q.duration).abs();
                if diff > 8.0 {
                    return None; // probably a different recording
                }
                score += 10.0 - diff;
            }
            if name.contains(&title_l) || title_l.contains(&name) {
                score += 5.0;
            }
            if r.get("syncedLyrics").and_then(|x| x.as_str()).is_some_and(|x| !x.is_empty()) {
                score += 3.0;
            }
            Some((score, text))
        })
        .max_by(|a, b| a.0.total_cmp(&b.0))
        .map(|(_, t)| t)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_lrc_with_multiple_stamps_and_offset() {
        let l = parse("[ar:Someone]\n[offset:500]\n[00:01.00][00:10.50]Hello\n[00:05.25] World\n").unwrap();
        let Lyrics::Synced(lines) = l else { panic!("expected synced") };
        let got: Vec<(f32, &str)> = lines.iter().map(|l| (l.time, l.text.as_str())).collect();
        assert_eq!(got, vec![(0.5, "Hello"), (4.75, "World"), (10.0, "Hello")]);
    }

    #[test]
    fn plain_text_when_no_stamps() {
        let Some(Lyrics::Plain(lines)) = parse("\nLine one\n\nLine two\n") else { panic!() };
        assert_eq!(lines, vec!["Line one", "", "Line two"]);
    }

    #[test]
    fn active_line_tracks_position() {
        let l = parse("[00:01.00]a\n[00:03.00]b\n[00:05.00]c").unwrap();
        assert_eq!(l.active_line(0.5), None);
        assert_eq!(l.active_line(3.2), Some(1));
        assert_eq!(l.active_line(99.0), Some(2));
    }

    #[test]
    fn cleans_video_titles() {
        let q = Query {
            path: None,
            title: "Rick Astley - Never Gonna Give You Up (Official Music Video)".into(),
            artist: "Rick Astley".into(),
            album: String::new(),
            duration: 213.0,
            is_stream: true,
        };
        assert_eq!(guess(&q), ("Rick Astley".to_string(), "Never Gonna Give You Up".to_string()));
        assert_eq!(clean("Daft Punk - Topic"), "Daft Punk");
        assert_eq!(clean("Song ft. Guest [Lyrics]"), "Song");
    }
}
