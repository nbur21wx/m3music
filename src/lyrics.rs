//! Lyrics lookup: embedded tags → sidecar .lrc/.txt → disk cache → LRCLIB (lrclib.net).
//! Synced (LRC) lyrics are preferred; plain text is used when that's all there is.
use std::path::{Path, PathBuf};
use std::process::Command;

use lofty::file::TaggedFileExt;
use lofty::tag::ItemKey;

#[derive(Clone)]
pub struct Line {
    pub time: f32,
    /// When the line stops being sung (next line's start, or an estimate).
    pub end: f32,
    pub text: String,
    /// Word timings: exact from enhanced LRC (`<mm:ss.xx>`), else estimated.
    pub words: Vec<Word>,
}

#[derive(Clone)]
pub struct Word {
    pub start: f32,
    pub end: f32,
    pub text: String,
    /// Syllable timings (start, end, char count) when the source has them.
    /// Empty means the whole word is one syllable.
    pub syls: Vec<(f32, f32, usize)>,
    /// Attached to the previous word with no space (CJK text, split per
    /// character/syllable so each one zooms on its own like Spicy).
    pub join: bool,
}

/// Chinese/Japanese characters (and full-width forms): written without spaces.
/// Hangul is left out: Korean separates words with spaces.
pub fn is_cjk(ch: char) -> bool {
    matches!(ch as u32, 0x2E80..=0x9FFF | 0xF900..=0xFAFF | 0xFF00..=0xFFEF)
}

/// Split a space-free token: each CJK char alone, other runs kept together.
fn split_cjk(tok: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    let mut prev_cjk = true;
    for ch in tok.chars() {
        let cjk = is_cjk(ch);
        match out.last_mut() {
            Some(s) if !cjk && !prev_cjk => s.push(ch),
            _ => out.push(ch.to_string()),
        }
        prev_cjk = cjk;
    }
    out
}

fn frac(pos: f32, a: f32, b: f32) -> f32 {
    ((pos - a) / (b - a).max(0.05)).clamp(0.0, 1.0)
}

impl Word {
    fn new(start: f32, text: String) -> Self {
        Self { start, end: f32::NAN, text, syls: Vec::new(), join: false }
    }

    /// 0..1 how much of this word has been sung at `pos`.
    pub fn progress(&self, pos: f32) -> f32 {
        frac(pos, self.start, self.end)
    }

    /// (start, end) of character `c`: its syllable's time split evenly by letter.
    pub fn char_span(&self, c: usize) -> (f32, f32) {
        let one = [(self.start, self.end, self.text.chars().count())];
        let syls = if self.syls.is_empty() { &one[..] } else { &self.syls[..] };
        let mut first = 0;
        for &(a, b, n) in syls {
            if c < first + n {
                let k = (b - a) / n.max(1) as f32;
                let i = (c - first) as f32;
                return (a + k * i, a + k * (i + 1.0));
            }
            first += n;
        }
        (self.end, self.end)
    }

    /// 0..1 fill of character `c` at `pos`: a soft 2-char edge sweeping
    /// through each syllable in its own time.
    pub fn char_fill(&self, pos: f32, c: usize) -> f32 {
        let one = [(self.start, self.end, self.text.chars().count())];
        let syls = if self.syls.is_empty() { &one[..] } else { &self.syls[..] };
        let mut first = 0;
        for &(a, b, n) in syls {
            if c < first + n {
                let p = frac(pos, a, b);
                return ((p * (n as f32 + 1.0) - (c - first) as f32) / 2.0).clamp(0.0, 1.0);
            }
            first += n;
        }
        self.progress(pos)
    }
}

impl Line {
    /// True for empty lines, which mark instrumental breaks.
    pub fn is_interlude(&self) -> bool {
        self.words.is_empty()
    }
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
            let (text, tagged) = parse_words(rest);
            for t in stamps {
                lines.push(Line { time: t, end: t, text: text.clone(), words: tagged.clone() });
            }
        }
    }

    if !lines.is_empty() {
        // LRC offset: positive means lyrics appear sooner.
        for l in &mut lines {
            l.time = (l.time - offset).max(0.0);
            for w in &mut l.words {
                w.start = (w.start - offset).max(0.0);
            }
        }
        lines.sort_by(|a, b| a.time.total_cmp(&b.time));
        time_words(&mut lines);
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

/// Split a line's text into words, reading enhanced-LRC `<mm:ss.xx>` word stamps.
/// Returns the plain text and words; words without a stamp get `start = NaN`.
fn parse_words(s: &str) -> (String, Vec<Word>) {
    let mut words = Vec::new();
    let mut plain = String::new();
    let mut stamp = f32::NAN;
    let mut rest = s;
    loop {
        let (chunk, next) = match rest.find('<') {
            Some(i) => (&rest[..i], Some(&rest[i + 1..])),
            None => (rest, None),
        };
        let mut first = true;
        for tok in chunk.split_whitespace() {
            for (n, piece) in split_cjk(tok).into_iter().enumerate() {
                let mut w = Word::new(if first { stamp } else { f32::NAN }, piece);
                w.join = n > 0;
                words.push(w);
                first = false;
            }
        }
        plain.push_str(chunk);
        let Some(next) = next else { break };
        let Some(end) = next.find('>') else {
            plain.push('<');
            rest = next;
            continue;
        };
        stamp = parse_stamp(&next[..end]).unwrap_or(f32::NAN);
        rest = &next[end + 1..];
    }
    (plain.split_whitespace().collect::<Vec<_>>().join(" "), words)
}

/// Fill in line end times and any missing word timings. Unstamped words share
/// the gap they sit in, weighted by length, so the highlight sweeps naturally.
fn time_words(lines: &mut [Line]) {
    let starts: Vec<f32> = lines.iter().map(|l| l.time).collect();
    for (i, l) in lines.iter_mut().enumerate() {
        let next = starts.get(i + 1).copied().unwrap_or(l.time + 8.0);
        let chars: usize = l.words.iter().map(|w| w.text.chars().count() + 1).sum();
        // Lines are usually sung across most of the gap to the next one; a short
        // estimate made the sweep race ahead then stall (looked like ease-out).
        // Only cap when the gap is long enough to hold an instrumental break.
        let gap = next - l.time;
        let max_sung = chars as f32 * 0.3 + 1.5;
        let explicit = l.end > l.time; // source gave an end time
        if !explicit {
            l.end = l.time + (gap * 0.92).min(max_sung).max(0.2);
        }
        if l.words.is_empty() {
            if !explicit {
                l.end = next;
            }
            continue;
        }
        if l.words[0].start.is_nan() {
            l.words[0].start = l.time;
        }
        let n = l.words.len();
        let mut j = 0;
        while j < n {
            // Next stamped word after j (or the line end) bounds this run.
            let k = (j + 1..n).find(|&k| !l.words[k].start.is_nan()).unwrap_or(n);
            let a = l.words[j].start;
            let b = if k < n { l.words[k].start } else { l.end.max(a + 0.2) };
            let w: Vec<f32> = l.words[j..k].iter().map(|w| w.text.chars().count() as f32 + 1.0).collect();
            let total: f32 = w.iter().sum();
            let mut t = a;
            for (m, wt) in w.iter().enumerate() {
                let d = (b - a) * wt / total;
                l.words[j + m].start = t;
                l.words[j + m].end = t + d;
                t += d;
            }
            j = k;
        }
        l.end = l.end.max(l.words[n - 1].end);
    }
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
    let dir = cache_dir();
    let cached = |ext: &str| dir.as_ref().and_then(|d| std::fs::read_to_string(d.join(format!("{key}.{ext}"))).ok());

    // 1) LyricsPlus: word/syllable-timed. Cached as raw JSON; a `.nolp` marker
    //    remembers misses so we don't re-ask on every play.
    if let Some(l) = cached("json").and_then(|t| serde_json::from_str(&t).ok()).and_then(|v| from_lyricsplus(&v)) {
        return Some(l);
    }
    if cached("nolp").is_none() {
        let got = lyricsplus(q);
        if let Some(dir) = &dir {
            let _ = std::fs::create_dir_all(dir);
            match &got {
                Some(v) => drop(std::fs::write(dir.join(format!("{key}.json")), v.to_string())),
                None => drop(std::fs::write(dir.join(format!("{key}.nolp")), "")),
            }
        }
        if let Some(l) = got.as_ref().and_then(from_lyricsplus) {
            return Some(l);
        }
    }

    // 2) LRCLIB: line-timed.
    if let Some(l) = cached("lrc").and_then(|t| parse(&t)) {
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

/// LyricsPlus (unofficial aggregator of Apple Music / Musixmatch / Spotify
/// word-synced lyrics; the source behind YouLy+ and am-lyrics).
fn lyricsplus(q: &Query) -> Option<serde_json::Value> {
    const HOSTS: [&str; 2] = ["https://lyricsplus.binimum.org", "https://lyricsplus.prjktla.workers.dev"];
    let (artist, title) = guess(q);
    if title.is_empty() || artist.is_empty() || artist == "Unknown artist" {
        return None;
    }
    let mut params = format!("title={}&artist={}", enc(&title), enc(&artist));
    if !q.album.is_empty() && q.album != "Unknown album" && !q.is_stream {
        params.push_str(&format!("&album={}", enc(&q.album)));
    }
    if q.duration > 0.0 {
        params.push_str(&format!("&duration={}", q.duration.round() as i64));
    }
    HOSTS.iter().find_map(|h| {
        get_json(&format!("{h}/v2/lyrics/get?{params}"))
            .filter(|v| v.get("lyrics").and_then(|l| l.as_array()).is_some_and(|l| !l.is_empty()))
    })
}

/// LyricsPlus times: integers are ms, fractions are seconds. Returns seconds.
fn lp_secs(v: Option<&serde_json::Value>) -> Option<f32> {
    let v = v?;
    if let Some(i) = v.as_i64() {
        return Some(i as f32 / 1000.0);
    }
    v.as_f64().map(|f| f as f32)
}

/// Convert a LyricsPlus response into synced lines, grouping syllables into
/// words (a word ends where a syllable's text ends in whitespace).
pub fn from_lyricsplus(v: &serde_json::Value) -> Option<Lyrics> {
    let line_only = v.get("type").and_then(|t| t.as_str()).is_some_and(|t| t.eq_ignore_ascii_case("line"));
    let mut lines = Vec::new();
    for e in v.get("lyrics")?.as_array()? {
        let Some(time) = lp_secs(e.get("time")) else { continue };
        let dur = lp_secs(e.get("duration")).unwrap_or(0.0);
        let end = lp_secs(e.get("endTime")).filter(|&x| x > time).unwrap_or(time + dur);
        let text = e.get("text").and_then(|x| x.as_str()).unwrap_or("").trim().to_string();
        let syls = if line_only { None } else { e.get("syllabus").or_else(|| e.get("words")).and_then(|s| s.as_array()) };
        let mut words: Vec<Word> = Vec::new();
        let mut open = false; // last word still accepting syllables
        for s in syls.into_iter().flatten() {
            if s.get("isBackground").and_then(|b| b.as_bool()).unwrap_or(false) {
                continue; // background vocals aren't part of `text`
            }
            let raw = s.get("text").and_then(|x| x.as_str()).unwrap_or("");
            let (Some(a), d) = (lp_secs(s.get("time")), lp_secs(s.get("duration")).unwrap_or(0.0)) else { continue };
            let piece = raw.trim();
            if piece.is_empty() {
                open = false;
                continue;
            }
            let b = if d > 0.0 { a + d } else { end.max(a + 0.2) };
            let n = piece.chars().count();
            let glued = open && !raw.starts_with(char::is_whitespace);
            // CJK syllables stay separate words (joined without a space), so a
            // space-free phrase doesn't become one giant word.
            let cjk = piece.chars().any(is_cjk) || words.last().is_some_and(|w| w.text.chars().any(is_cjk));
            match words.last_mut() {
                Some(w) if glued && !cjk => {
                    w.text.push_str(piece);
                    w.end = b;
                    w.syls.push((a, b, n));
                }
                _ => words.push(Word { start: a, end: b, text: piece.to_string(), syls: vec![(a, b, n)], join: glued }),
            }
            open = !raw.ends_with(char::is_whitespace);
        }
        if words.is_empty() {
            // Line-synced entry: words get estimated by time_words.
            words = text
                .split_whitespace()
                .flat_map(|tok| {
                    split_cjk(tok).into_iter().enumerate().map(|(n, piece)| {
                        let mut w = Word::new(f32::NAN, piece);
                        w.join = n > 0;
                        w
                    })
                })
                .collect();
        }
        if words.is_empty() {
            continue;
        }
        let text = if text.is_empty() { words.iter().map(|w| w.text.as_str()).collect::<Vec<_>>().join(" ") } else { text };
        lines.push(Line { time, end: if end > time { end } else { time }, text, words });
    }
    if lines.is_empty() {
        return None;
    }
    lines.sort_by(|a, b| a.time.total_cmp(&b.time));
    time_words(&mut lines);
    // Long gaps (and a long intro) become instrumental-break lines with dots.
    let mut out = Vec::with_capacity(lines.len() + 8);
    let mut prev_end = 0.0f32;
    for l in lines {
        if l.time - prev_end > 4.0 {
            let start = if out.is_empty() { prev_end.max(0.5) } else { prev_end + 0.3 };
            out.push(Line { time: start, end: l.time, text: String::new(), words: Vec::new() });
        }
        prev_end = prev_end.max(l.end);
        out.push(l);
    }
    Some(Lyrics::Synced(out))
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
    fn enhanced_lrc_word_stamps() {
        let Some(Lyrics::Synced(lines)) = parse("[00:01.00]<00:01.00>Hi <00:02.00>there\n[00:05.00]next") else { panic!() };
        let l = &lines[0];
        assert_eq!(l.text, "Hi there");
        assert_eq!((l.words[0].start, l.words[0].end), (1.0, 2.0));
        assert_eq!(l.words[1].start, 2.0);
        assert!(l.words[1].progress(99.0) == 1.0 && l.words[1].progress(1.5) == 0.0);
    }

    #[test]
    fn estimates_words_without_stamps() {
        let Some(Lyrics::Synced(lines)) = parse("[00:00.00]aa bb\n[00:10.00]\n[00:20.00]c") else { panic!() };
        let w = &lines[0].words;
        assert!(w[0].start == 0.0 && (w[0].end - w[1].start).abs() < 1e-6 && w[1].end < 10.0);
        assert!(lines[1].is_interlude() && lines[1].end == 20.0);
    }

    #[test]
    fn lyricsplus_groups_syllables_into_words() {
        let v: serde_json::Value = serde_json::from_str(r#"{"type":"Word","lyrics":[
            {"time":10000,"duration":2000,"text":"Hello there","syllabus":[
                {"time":10000,"duration":300,"text":"Hel"},{"time":10300,"duration":300,"text":"lo "},
                {"time":10600,"duration":900,"text":"there"},{"time":10700,"duration":200,"text":"(oh)","isBackground":true}]},
            {"time":20000,"duration":1000,"text":"Bye","syllabus":[{"time":20000,"duration":1000,"text":"Bye"}]}]}"#).unwrap();
        let Some(Lyrics::Synced(lines)) = from_lyricsplus(&v) else { panic!() };
        // intro gap (0 -> 10s) and mid gap (12 -> 20s) become interludes
        assert!(lines[0].is_interlude() && lines[2].is_interlude());
        let w = &lines[1].words;
        assert_eq!(w.iter().map(|w| w.text.as_str()).collect::<Vec<_>>(), ["Hello", "there"]);
        assert_eq!((w[0].start, w[0].end, w[0].syls.len()), (10.0, 10.6, 2));
        assert_eq!(lines[1].end, 12.0);
        // "Hel" full, "lo" not started at 10.29s
        assert_eq!(w[0].char_fill(10.29, 0), 1.0);
        assert_eq!(w[0].char_fill(10.29, 3), 0.0);
    }

    #[test]
    fn cjk_splits_per_character() {
        let Some(Lyrics::Synced(lines)) = parse("[00:00.00]正しさとは abc\n[00:05.00]x") else { panic!() };
        let w: Vec<(&str, bool)> = lines[0].words.iter().map(|w| (w.text.as_str(), w.join)).collect();
        assert_eq!(w, [("正", false), ("し", true), ("さ", true), ("と", true), ("は", true), ("abc", false)]);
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
