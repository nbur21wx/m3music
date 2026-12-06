//! Scans a folder for audio files and reads tags + embedded cover art.
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use gpui::{Image, ImageFormat, SharedString};
use lofty::file::{AudioFile, TaggedFileExt};
use lofty::tag::Accessor;

const AUDIO_EXTS: &[&str] = &["mp3", "flac", "wav", "ogg", "m4a", "aac", "mp4"];

#[derive(Clone)]
pub struct Track {
    pub path: PathBuf,
    pub title: SharedString,
    pub artist: SharedString,
    pub album: SharedString,
    pub track_no: u32,
    pub duration: Duration,
    pub cover: Option<Arc<Image>>,
    pub seed: u32,
    /// Set for tracks played from the network (not part of the local library).
    pub stream: Option<StreamRef>,
}

#[derive(Clone)]
pub struct StreamRef {
    pub page_url: String,
    pub id: String,
}

pub struct Album {
    pub name: SharedString,
    pub artist: SharedString,
    pub tracks: Vec<usize>,
    pub cover: Option<Arc<Image>>,
    pub seed: u32,
}

pub struct Artist {
    pub name: SharedString,
    pub tracks: Vec<usize>,
    pub seed: u32,
}

pub fn hash(s: &str) -> u32 {
    s.bytes().fold(2166136261u32, |h, b| (h ^ b as u32).wrapping_mul(16777619))
}

pub fn sniff_format(bytes: &[u8]) -> Option<ImageFormat> {
    match bytes {
        [0x89, b'P', b'N', b'G', ..] => Some(ImageFormat::Png),
        [0xFF, 0xD8, ..] => Some(ImageFormat::Jpeg),
        [b'G', b'I', b'F', ..] => Some(ImageFormat::Gif),
        [b'B', b'M', ..] => Some(ImageFormat::Bmp),
        [b'R', b'I', b'F', b'F', _, _, _, _, b'W', b'E', b'B', b'P', ..] => Some(ImageFormat::Webp),
        _ => None,
    }
}

/// Read one audio file's tags. `covers` dedupes identical artwork across tracks.
fn read_track(path: &Path, covers: &mut HashMap<u64, Arc<Image>>) -> Track {
    let stem = path.file_stem().and_then(|s| s.to_str()).unwrap_or("Unknown").to_string();
    let (mut title, mut artist, mut album, mut track_no, mut duration) =
        (stem, "Unknown artist".to_string(), "Unknown album".to_string(), 0, Duration::ZERO);
    let mut cover = None;

    if let Ok(file) = lofty::read_from_path(path) {
        duration = file.properties().duration();
        if let Some(tag) = file.primary_tag().or_else(|| file.first_tag()) {
            if let Some(t) = tag.title() { title = t.to_string(); }
            if let Some(a) = tag.artist() { artist = a.to_string(); }
            if let Some(a) = tag.album() { album = a.to_string(); }
            track_no = tag.track().unwrap_or(0);
            if let Some(pic) = tag.pictures().first() {
                let bytes = pic.data();
                if let Some(fmt) = sniff_format(bytes) {
                    let key = hash_bytes(bytes);
                    cover = Some(
                        covers
                            .entry(key)
                            .or_insert_with(|| Arc::new(Image::from_bytes(fmt, bytes.to_vec())))
                            .clone(),
                    );
                }
            }
        }
    }

    Track {
        path: path.to_path_buf(),
        seed: hash(&album),
        title: title.into(),
        artist: artist.into(),
        album: album.into(),
        track_no,
        duration,
        cover,
        stream: None,
    }
}

fn hash_bytes(b: &[u8]) -> u64 {
    b.iter().fold(0xcbf29ce484222325u64, |h, &x| (h ^ x as u64).wrapping_mul(0x100000001b3))
}

fn is_audio(path: &Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| AUDIO_EXTS.contains(&e.to_ascii_lowercase().as_str()))
}

/// Read a single file (e.g. a fresh download).
pub fn read_one(path: &Path) -> Option<Track> {
    is_audio(path).then(|| read_track(path, &mut HashMap::new()))
}

pub fn scan(root: &Path) -> Vec<Track> {
    let mut covers = HashMap::new();
    let mut tracks: Vec<Track> = walkdir::WalkDir::new(root)
        .follow_links(true)
        .into_iter()
        .flatten()
        .filter(|e| e.file_type().is_file() && is_audio(e.path()))
        .map(|e| read_track(e.path(), &mut covers))
        .collect();

    // Tracks without their own art borrow their album's.
    let mut album_art: HashMap<String, Arc<Image>> = HashMap::new();
    for t in &tracks {
        if let Some(c) = &t.cover {
            album_art.entry(format!("{}\u{0}{}", t.artist, t.album)).or_insert_with(|| c.clone());
        }
    }
    for t in &mut tracks {
        if t.cover.is_none() {
            t.cover = album_art.get(&format!("{}\u{0}{}", t.artist, t.album)).cloned();
        }
    }
    tracks.sort_by(|a, b| a.title.to_lowercase().cmp(&b.title.to_lowercase()));
    tracks
}

pub fn group(tracks: &[Track]) -> (Vec<Album>, Vec<Artist>) {
    let mut albums: Vec<Album> = Vec::new();
    let mut album_ix: HashMap<(SharedString, SharedString), usize> = HashMap::new();
    let mut artists: Vec<Artist> = Vec::new();
    let mut artist_ix: HashMap<SharedString, usize> = HashMap::new();

    for (i, t) in tracks.iter().enumerate().filter(|(_, t)| t.stream.is_none()) {
        let k = (t.artist.clone(), t.album.clone());
        let ai = *album_ix.entry(k).or_insert_with(|| {
            albums.push(Album {
                name: t.album.clone(),
                artist: t.artist.clone(),
                tracks: vec![],
                cover: t.cover.clone(),
                seed: t.seed,
            });
            albums.len() - 1
        });
        albums[ai].tracks.push(i);

        let ri = *artist_ix.entry(t.artist.clone()).or_insert_with(|| {
            artists.push(Artist { name: t.artist.clone(), tracks: vec![], seed: hash(&t.artist) });
            artists.len() - 1
        });
        artists[ri].tracks.push(i);
    }

    for a in &mut albums {
        a.tracks.sort_by_key(|&i| (tracks[i].track_no, tracks[i].title.to_lowercase()));
    }
    albums.sort_by(|a, b| a.name.to_lowercase().cmp(&b.name.to_lowercase()));
    artists.sort_by(|a, b| a.name.to_lowercase().cmp(&b.name.to_lowercase()));
    (albums, artists)
}

/// Center-crop encoded image bytes to a square JPEG (for 16:9 video thumbnails used as album art).
pub fn square_cover(bytes: &[u8]) -> Option<Arc<Image>> {
    let img = image::load_from_memory(bytes).ok()?;
    let side = img.width().min(img.height());
    let sq = img.crop_imm((img.width() - side) / 2, (img.height() - side) / 2, side, side).to_rgb8();
    let mut out = std::io::Cursor::new(Vec::new());
    sq.write_to(&mut out, image::ImageFormat::Jpeg).ok()?;
    Some(Arc::new(Image::from_bytes(ImageFormat::Jpeg, out.into_inner())))
}

pub fn fmt_time(d: Duration) -> String {
    let s = d.as_secs();
    if s >= 3600 {
        format!("{}:{:02}:{:02}", s / 3600, s / 60 % 60, s % 60)
    } else {
        format!("{}:{:02}", s / 60, s % 60)
    }
}
