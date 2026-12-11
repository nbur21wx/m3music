//! Persistent user settings (~/Library/Application Support/m3music/settings.json).
use std::path::PathBuf;

use serde_json::json;

#[derive(Clone)]
pub struct Settings {
    /// Play yt-dlp search results by streaming instead of downloading.
    pub stream: bool,
    /// Re-color the UI from the playing track's artwork.
    pub dynamic_color: bool,
    /// Make the progress wave react to the music.
    pub visualizer: bool,
    /// Skip spring animations (shape morphs, bounces, scrolling).
    pub reduce_motion: bool,
    /// Last chosen library folder.
    pub library: Option<PathBuf>,
}

impl Default for Settings {
    fn default() -> Self {
        Self { stream: true, dynamic_color: true, visualizer: true, reduce_motion: false, library: None }
    }
}

fn path() -> Option<PathBuf> {
    dirs::config_dir().map(|d| d.join("m3music").join("settings.json"))
}

impl Settings {
    pub fn load() -> Self {
        let mut s = Self::default();
        let Some(v) = path()
            .and_then(|p| std::fs::read(p).ok())
            .and_then(|b| serde_json::from_slice::<serde_json::Value>(&b).ok())
        else {
            return s;
        };
        if let Some(b) = v.get("stream").and_then(|x| x.as_bool()) {
            s.stream = b;
        }
        if let Some(b) = v.get("dynamic_color").and_then(|x| x.as_bool()) {
            s.dynamic_color = b;
        }
        if let Some(b) = v.get("visualizer").and_then(|x| x.as_bool()) {
            s.visualizer = b;
        }
        if let Some(b) = v.get("reduce_motion").and_then(|x| x.as_bool()) {
            s.reduce_motion = b;
        }
        s.library = v.get("library").and_then(|x| x.as_str()).map(PathBuf::from).filter(|p| p.is_dir());
        s
    }

    pub fn save(&self) {
        let Some(p) = path() else { return };
        let v = json!({
            "stream": self.stream,
            "dynamic_color": self.dynamic_color,
            "visualizer": self.visualizer,
            "reduce_motion": self.reduce_motion,
            "library": self.library.as_ref().map(|p| p.display().to_string()),
        });
        if let Some(dir) = p.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        let _ = std::fs::write(p, serde_json::to_vec_pretty(&v).unwrap_or_default());
    }
}
