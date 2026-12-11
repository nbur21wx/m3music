//! System media controls: MPRIS on Linux (KDE/GNOME "now playing"), the
//! macOS Now Playing center, and Windows SMTC, all through `souvlaki`.
use std::ffi::c_void;
use std::path::PathBuf;
use std::sync::mpsc::{Receiver, channel};
use std::time::{Duration, Instant};

use gpui::Image;
use souvlaki::{
    MediaControlEvent, MediaControls, MediaMetadata, MediaPlayback, MediaPosition, PlatformConfig,
    SeekDirection,
};

/// What the OS asked us to do.
pub enum Cmd {
    Play,
    Pause,
    Toggle,
    Next,
    Prev,
    Stop,
    SeekTo(Duration),
    /// Relative seek in seconds (negative = back).
    SeekBy(f32),
    Volume(f32),
}

pub struct Media {
    controls: MediaControls,
    rx: Receiver<Cmd>,
    /// Last playback state sent: (playing, position, when).
    sent: Option<(bool, Duration, Instant)>,
}

impl Media {
    /// `hwnd` is required on Windows and ignored elsewhere.
    pub fn new(hwnd: Option<*mut c_void>) -> Option<Self> {
        let config = PlatformConfig { display_name: "M3 Music", dbus_name: "m3music", hwnd };
        let mut controls = MediaControls::new(config).ok()?;
        let (tx, rx) = channel();
        controls
            .attach(move |e| {
                let cmd = match e {
                    MediaControlEvent::Play => Cmd::Play,
                    MediaControlEvent::Pause => Cmd::Pause,
                    MediaControlEvent::Toggle => Cmd::Toggle,
                    MediaControlEvent::Next => Cmd::Next,
                    MediaControlEvent::Previous => Cmd::Prev,
                    MediaControlEvent::Stop => Cmd::Stop,
                    MediaControlEvent::Seek(d) => Cmd::SeekBy(signed(d, 10.0)),
                    MediaControlEvent::SeekBy(d, by) => Cmd::SeekBy(signed(d, by.as_secs_f32())),
                    MediaControlEvent::SetPosition(MediaPosition(p)) => Cmd::SeekTo(p),
                    MediaControlEvent::SetVolume(v) => Cmd::Volume(v as f32),
                    _ => return,
                };
                let _ = tx.send(cmd);
            })
            .ok()?;
        Some(Self { controls, rx, sent: None })
    }

    /// Commands received since the last call.
    pub fn poll(&self) -> Vec<Cmd> {
        self.rx.try_iter().collect()
    }

    pub fn set_track(&mut self, title: &str, artist: &str, album: &str, duration: Duration, cover: Option<&Image>) {
        let cover_url = cover.and_then(cover_file).map(|p| format!("file://{}", p.display()));
        let _ = self.controls.set_metadata(MediaMetadata {
            title: Some(title),
            artist: Some(artist),
            album: Some(album),
            cover_url: cover_url.as_deref(),
            duration: (!duration.is_zero()).then_some(duration),
        });
        self.sent = None; // force a fresh position after a track change
    }

    /// Publish play state. Only sends when it changed or the position jumped
    /// (a seek), since the OS extrapolates the position while playing.
    pub fn set_playback(&mut self, playing: bool, pos: Duration) {
        if let Some((was, at, when)) = self.sent {
            let expected = if was { at + when.elapsed() } else { at };
            let drift = (pos.as_secs_f32() - expected.as_secs_f32()).abs();
            if was == playing && drift < 1.0 {
                return;
            }
        }
        let progress = Some(MediaPosition(pos));
        let state = if playing { MediaPlayback::Playing { progress } } else { MediaPlayback::Paused { progress } };
        let _ = self.controls.set_playback(state);
        self.sent = Some((playing, pos, Instant::now()));
    }

    pub fn stop(&mut self) {
        let _ = self.controls.set_playback(MediaPlayback::Stopped);
        self.sent = None;
    }

    /// Report the app volume (MPRIS only; other platforms have no such field).
    #[allow(unused_variables)]
    pub fn set_volume(&mut self, v: f32) {
        #[cfg(target_os = "linux")]
        let _ = self.controls.set_volume(v as f64);
    }
}

fn signed(d: SeekDirection, secs: f32) -> f32 {
    match d {
        SeekDirection::Forward => secs,
        SeekDirection::Backward => -secs,
    }
}

/// Write cover art to the cache so the OS can load it by file URL.
fn cover_file(img: &Image) -> Option<PathBuf> {
    let dir = dirs::cache_dir()?.join("m3music").join("covers");
    std::fs::create_dir_all(&dir).ok()?;
    let hash = img.bytes.iter().fold(0xcbf29ce484222325u64, |h, b| (h ^ *b as u64).wrapping_mul(0x100000001b3));
    let ext = format!("{:?}", img.format).to_lowercase();
    let path = dir.join(format!("{hash:016x}.{ext}"));
    if !path.exists() {
        std::fs::write(&path, &img.bytes).ok()?;
    }
    Some(path)
}

/// The native window handle souvlaki needs on Windows.
#[cfg(target_os = "windows")]
pub fn hwnd(window: &gpui::Window) -> Option<*mut c_void> {
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};
    match window.window_handle().ok()?.as_raw() {
        RawWindowHandle::Win32(h) => Some(h.hwnd.get() as *mut c_void),
        _ => None,
    }
}

#[cfg(not(target_os = "windows"))]
pub fn hwnd(_: &gpui::Window) -> Option<*mut c_void> {
    None
}
