use std::cell::Cell;
use std::collections::{HashMap, VecDeque};
use std::f32::consts::TAU;
use std::path::PathBuf;
use std::rc::Rc;
use std::time::{Duration, Instant};

use gpui::{
    AnyElement, AnyView, App, Bounds, BoxShadow, ClickEvent, Context, Div, FocusHandle, FontWeight, Hsla, MouseButton,
    KeyDownEvent, MouseDownEvent, MouseMoveEvent, MouseUpEvent, ObjectFit, PathBuilder, PathPromptOptions, ScrollHandle, ScrollWheelEvent, UniformListScrollHandle,
    Corners, Pixels, Point, Render, SharedString, Stateful, TextRun, TransformationMatrix, Window, actions, canvas, div, fill, img, point, prelude::*,
    px, size, uniform_list,
};

use crate::audio::Audio;
use crate::library::{self, Album, Artist, Track, fmt_time};
use crate::dyncolor::{self, Scheme};
use crate::shapes::{Icon, cookie, icon, paint_arc, paint_circle, paint_cookie, paint_loader, paint_ring};
use crate::lyrics;
use crate::settings::Settings;
use crate::stream;
use crate::ytdlp;
use crate::theme::*;

actions!(m3music, [PlayPause, NextTrack, PrevTrack, OpenFolder]);

#[derive(Clone, Copy, PartialEq)]
enum View {
    Songs,
    Albums,
    Artists,
    Search,
    Settings,
}

const VIEWS: [(View, &str, Icon); 5] = [
    (View::Songs, "Songs", Icon::Note),
    (View::Albums, "Albums", Icon::Album),
    (View::Artists, "Artists", Icon::Person),
    (View::Search, "Search", Icon::Search),
    (View::Settings, "Settings", Icon::Settings),
];

/// Download state for a search result, keyed by video id.
#[derive(Clone)]
enum Dl {
    Downloading(f32),
    Processing,
    Done(PathBuf),
    Failed(SharedString),
}

// Lyric word/letter effect curves, keyed by 0..1 progress through the word
// (or letter). Lift is in ems. Tuned after Spicy Lyrics' spring renderer.
// Spicy's ratios (0.95 → 1.04 → 1, letters 0.95 → 1.175 → 1) divided by 0.95,
// so unsung text rests at the layout size and sung words stay ~5% bigger.
const WORD_SCALE: [(f32, f32); 3] = [(0.0, 1.0), (0.7, 1.095), (1.0, 1.053)];
const LETTER_SCALE: [(f32, f32); 3] = [(0.0, 1.0), (0.7, 1.237), (1.0, 1.0)];
// Lift rests at 0 so words that aren't being sung stay perfectly still.
const WORD_LIFT: [(f32, f32); 3] = [(0.0, 0.0), (0.9, -1.0 / 60.0), (1.0, 0.0)];
const LETTER_LIFT: [(f32, f32); 3] = [(0.0, 0.0), (0.9, -1.0 / 56.0), (1.0, 0.0)];
const GLOW: [(f32, f32); 4] = [(0.0, 0.0), (0.15, 1.0), (0.6, 1.0), (1.0, 0.0)];
/// Words held at least this long (s) animate letter by letter.
const LETTER_SPLIT: f32 = 1.0;
const LYRIC_PX: f32 = 30.0;

/// Scale, lift and glow springs for one lyric word or letter.
struct LyricFx {
    scale: Spr,
    lift: Spr,
    glow: Spr,
}

impl LyricFx {
    fn new(letter: bool, scale: f32, lift: f32, glow: f32) -> Self {
        Self {
            scale: Spr::new(scale, 0.88, if letter { 0.8 } else { 0.64 }),
            lift: Spr::new(lift, 1.45, if letter { 0.75 } else { 0.52 }),
            glow: Spr::new(glow, 1.18, 0.56),
        }
    }

    /// Set goals, step, and report whether still moving.
    fn drive(&mut self, (s, l, g): (f32, f32, f32), dt: f32, reduce: bool) -> bool {
        self.scale.g = s;
        self.lift.g = l;
        self.glow.g = g;
        if reduce {
            self.scale.snap();
            self.lift.snap();
        }
        self.scale.step(dt);
        self.lift.step(dt);
        self.glow.step(dt);
        !(self.scale.settled() && self.lift.settled() && self.glow.settled())
    }
}

fn span_frac(pos: f32, a: f32, b: f32) -> f32 {
    ((pos - a) / (b - a).max(0.05)).clamp(0.0, 1.0)
}

fn word_goals(p: f32) -> (f32, f32, f32) {
    (curve(&WORD_SCALE, p), curve(&WORD_LIFT, p), curve(&GLOW, p))
}

/// A letter follows its own timing; its glow runs from its start to the
/// word's end, so it fades slowly behind the singing.
fn letter_goals(w: &lyrics::Word, c: usize, pos: f32) -> (f32, f32, f32) {
    let (a, b) = w.char_span(c);
    let own = span_frac(pos, a, b);
    (curve(&LETTER_SCALE, own), curve(&LETTER_LIFT, own), curve(&GLOW, span_frac(pos, a, w.end)).min(1.0))
}

/// Spring-smoothed scrolling for a list. GPUI applies wheel input straight to
/// the scroll offset and then re-renders; each frame (before layout) we take
/// that jump as a new target, put the list back where it was shown, and glide.
struct SmoothScroll {
    handle: ScrollHandle,
    spring: Spring,
    /// Offset we last displayed.
    shown: f32,
}

impl SmoothScroll {
    fn new(handle: ScrollHandle) -> Self {
        Self { handle, spring: Spring::scroll(0.0), shown: 0.0 }
    }

    /// Jump to the top with no animation (e.g. a different page opened).
    fn reset(&mut self) {
        self.spring = Spring::scroll(0.0);
        self.shown = 0.0;
        self.handle.set_offset(point(px(0.), px(0.)));
    }

    /// Returns true while still gliding.
    fn step(&mut self, dt: f32, reduce: bool) -> bool {
        let off = self.handle.offset();
        let delta = f32::from(off.y) - self.shown;
        if delta.abs() > 0.01 {
            self.spring.target += delta;
        }
        let max = f32::from(self.handle.max_offset().height).max(0.0);
        self.spring.target = self.spring.target.clamp(-max, 0.0);
        if reduce || self.spring.settled() && delta.abs() <= 0.01 {
            self.spring.value = self.spring.target;
        }
        self.spring.step(dt);
        self.shown = self.spring.value.clamp(-max, 0.0);
        if (f32::from(off.y) - self.shown).abs() > 0.01 {
            self.handle.set_offset(point(off.x, px(self.shown)));
        }
        !self.spring.settled()
    }
}

// Index into `MusicApp::scrollers`.
// 0 is the songs list (its handle lives inside `songs_scroll`).
const SCROLL_ALBUMS: usize = 1;
const SCROLL_ARTISTS: usize = 2;
const SCROLL_RESULTS: usize = 3;
const SCROLL_DETAIL: usize = 4;
const SCROLL_SETTINGS: usize = 5;

/// Plain-text tooltip view.
struct Tip(SharedString);

impl Render for Tip {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
            .mt(px(8.))
            .px(px(10.))
            .py(px(6.))
            .rounded(px(6.))
            .bg(c(SURFACE_CONTAINER_HIGHEST))
            .text_color(c(ON_SURFACE))
            .text_size(px(13.))
            .shadow_md()
            .child(self.0.clone())
    }
}

fn tip(text: &'static str) -> impl Fn(&mut Window, &mut App) -> AnyView + 'static {
    move |_, cx| cx.new(|_| Tip(text.into())).into()
}

struct WebResult {
    hit: ytdlp::Hit,
    /// 16:9 thumbnail for the results list.
    thumb: Option<std::sync::Arc<gpui::Image>>,
    /// Center-cropped square version used as album art.
    square: Option<std::sync::Arc<gpui::Image>>,
}

#[derive(Clone, Copy, PartialEq)]
enum Repeat {
    Off,
    All,
    One,
}

/// Animated interaction state for one element, all 0..1 (spatial may overshoot).
#[derive(Clone, Copy, Default)]
struct Ix {
    /// hover, effects spring (for colors)
    h: f32,
    /// hover, spatial spring (for shapes)
    hs: f32,
    /// pressed, spatial spring
    p: f32,
}

pub struct MusicApp {
    focus: FocusHandle,
    tracks: Vec<Track>,
    albums: Vec<Album>,
    /// Album whose track list is open (Albums view).
    open_album: Option<usize>,
    /// Artist whose track list is open (Artists view).
    open_artist: Option<usize>,
    artists: Vec<Artist>,
    view: View,
    root: PathBuf,
    scanning: bool,

    audio: Option<Audio>,
    status: Option<SharedString>,
    queue: Vec<usize>,
    queue_pos: usize,
    current: Option<usize>,
    playing: bool,
    shuffle: bool,
    repeat: Repeat,
    volume: f32,
    /// Smooths wheel-driven volume changes.
    vol_anim: Spring,

    // Motion. Everything is stepped once per displayed frame in `advance`.
    clock: Instant,
    last_frame: Instant,
    was_animating: bool,
    spin: f32,
    morph: Spring,    // 0 = paused shape, 1 = playing shape
    wave_amp: Spring, // wavy progress amplitude
    levels: VecDeque<f32>, // recent loudness, newest last, sampled at LEVEL_HZ
    level_acc: f32,
    level_spring: Spring, // bouncy follower of the normalized level
    level_floor: f32,
    level_peak: f32,
    anims: HashMap<String, Spring>,

    // Dynamic color: `s` is the live (interpolated) scheme used for all rendering.
    s: Scheme,
    scheme_from: Scheme,
    scheme_to: Scheme,
    theme_t: Spring,
    current_seed: Option<(f32, f32)>,
    seed_cache: HashMap<u64, (f32, f32)>,
    /// Color wave expanding out of the artwork on theme change (0..1 progress).
    bloom: Option<f32>,
    bloom_color: Hsla,
    art_center: Rc<Cell<Point<Pixels>>>,

    seek_bounds: Rc<Cell<Bounds<Pixels>>>,
    vol_bounds: Rc<Cell<Bounds<Pixels>>>,
    seek_drag: Option<f32>,
    vol_drag: bool,
    rng: u64,

    // Search / yt-dlp
    search_focus: FocusHandle,
    query: String,
    searching: bool,
    search_gen: u64,
    results: Vec<WebResult>,
    downloads: HashMap<String, Dl>,
    web_error: Option<SharedString>,
    has_ytdlp: bool,

    settings: Settings,
    /// Local library tracks (excludes streams), sorted by title. Drives the Songs view.
    song_order: Vec<usize>,
    /// yt-dlp id -> index of its streaming track in `tracks`.
    stream_tracks: HashMap<String, usize>,
    /// Waiting on yt-dlp to resolve a stream URL.
    resolving: bool,
    play_gen: u64,
    resolved_cache: HashMap<String, (stream::Resolved, Instant)>,

    // Lyrics
    lyrics: HashMap<usize, LyricsState>,
    show_lyrics: bool,
    lyr_scroll: ScrollHandle,
    /// Animated scroll offset (y) that keeps the active line in view.
    lyr_follow: Spring,
    /// Spring effects for words/letters near the sung line, keyed by
    /// (line, word, letter); letter == usize::MAX is the word itself.
    lyr_fx: HashMap<(usize, usize, usize), LyricFx>,
    lyr_fx_track: Option<usize>,
    /// Smooth scrolling for each list view.
    songs_scroll: UniformListScrollHandle,
    scrollers: [SmoothScroll; 6],
    /// Which album/artist page the detail scroller belongs to.
    scroll_detail: Option<Detail>,
    /// OS media controls (MPRIS / Now Playing / SMTC), if available.
    media: Option<crate::media::Media>,
    /// Track index last published to the OS media controls.
    media_track: Option<usize>,
    /// Set when the user scrolls lyrics by hand; auto-follow pauses briefly.
    lyr_user_scroll: Option<Instant>,
    lyr_active: Option<usize>,
}

#[derive(Clone, Copy, PartialEq)]
enum Detail {
    Album(usize),
    Artist(usize),
}

enum LyricsState {
    Loading,
    Found(std::sync::Arc<lyrics::Lyrics>),
    Missing,
}

const LEVEL_HZ: f32 = 60.0;
const LEVEL_LEN: usize = 180;

impl MusicApp {
    pub fn new(root: PathBuf, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let focus = cx.focus_handle();
        focus.focus(window);

        let (audio, status) = match Audio::new() {
            Ok(a) => (Some(a), None),
            Err(e) => (None, Some(format!("Audio output unavailable: {e}").into())),
        };

        // Low-frequency poll for end-of-track only. Animation runs on display frames.
        cx.spawn(async move |this, cx| loop {
            cx.background_executor().timer(Duration::from_millis(100)).await;
            if this.update(cx, |this, cx| this.poll_playback(cx)).is_err() {
                break;
            }
        })
        .detach();

        let seed = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos() as u64)
            .unwrap_or(0x9E3779B97F4A7C15)
            | 1;

        let mut anims = HashMap::new();
        anims.insert("nav:Songs".to_string(), Spring::spatial(1.0));
        let songs_scroll = UniformListScrollHandle::new();

        let mut app = Self {
            focus,
            tracks: vec![],
            albums: vec![],
            open_album: None,
            open_artist: None,
            artists: vec![],
            view: View::Songs,
            root: root.clone(),
            scanning: false,
            audio,
            status,
            queue: vec![],
            queue_pos: 0,
            current: None,
            playing: false,
            shuffle: false,
            repeat: Repeat::Off,
            volume: 0.8,
            vol_anim: Spring::effects(0.8),
            clock: Instant::now(),
            last_frame: Instant::now(),
            was_animating: false,
            spin: 0.0,
            morph: Spring::spatial(0.0),
            wave_amp: Spring::effects(0.0),
            levels: VecDeque::new(),
            level_acc: 0.0,
            level_spring: Spring::bouncy(0.0),
            level_floor: 0.0,
            level_peak: 0.05,
            anims,
            s: Scheme::baseline(),
            scheme_from: Scheme::baseline(),
            scheme_to: Scheme::baseline(),
            theme_t: Spring::slow(1.0),
            current_seed: None,
            seed_cache: HashMap::new(),
            bloom: None,
            bloom_color: Scheme::baseline().primary,
            art_center: Rc::new(Cell::new(Point::default())),
            seek_bounds: Rc::new(Cell::new(Bounds::default())),
            vol_bounds: Rc::new(Cell::new(Bounds::default())),
            seek_drag: None,
            vol_drag: false,
            rng: seed,
            search_focus: cx.focus_handle(),
            query: String::new(),
            searching: false,
            search_gen: 0,
            results: vec![],
            downloads: HashMap::new(),
            web_error: None,
            has_ytdlp: ytdlp::tool("yt-dlp").is_some(),
            settings: Settings::load(),
            song_order: vec![],
            stream_tracks: HashMap::new(),
            resolving: false,
            play_gen: 0,
            resolved_cache: HashMap::new(),
            lyrics: HashMap::new(),
            show_lyrics: false,
            lyr_scroll: ScrollHandle::new(),
            lyr_follow: Spring::gentle(0.0),
            lyr_fx: HashMap::new(),
            lyr_fx_track: None,
            songs_scroll: songs_scroll.clone(),
            scrollers: [
                SmoothScroll::new(songs_scroll.0.borrow().base_handle.clone()),
                SmoothScroll::new(ScrollHandle::new()),
                SmoothScroll::new(ScrollHandle::new()),
                SmoothScroll::new(ScrollHandle::new()),
                SmoothScroll::new(ScrollHandle::new()),
                SmoothScroll::new(ScrollHandle::new()),
            ],
            scroll_detail: None,
            media: crate::media::Media::new(crate::media::hwnd(window)),
            media_track: None,
            lyr_user_scroll: None,
            lyr_active: None,
        };
        if let Some(a) = &app.audio {
            a.set_volume(app.volume);
        }
        app.start_scan(root, cx);
        app
    }

    // ----------------------------------------------------------------- motion

    fn anim(&self, key: &str) -> f32 {
        self.anims.get(key).map_or(0.0, |s| s.value)
    }

    fn drive(&mut self, key: String, target: f32, spatial: bool) {
        self.anims
            .entry(key)
            .or_insert_with(|| if spatial { Spring::spatial(0.0) } else { Spring::effects(0.0) })
            .target = target;
    }

    fn ix(&self, key: &str) -> Ix {
        Ix {
            h: self.anim(&format!("h:{key}")),
            hs: self.anim(&format!("hs:{key}")),
            p: self.anim(&format!("p:{key}")),
        }
    }

    /// Wire hover + press springs for `key` onto an element.
    fn interactive(&self, key: impl Into<String>, el: Stateful<Div>, cx: &mut Context<Self>) -> Stateful<Div> {
        let key: String = key.into();
        let (k1, k2, k3, k4) = (key.clone(), key.clone(), key.clone(), key);
        el.on_hover(cx.listener(move |this, hovered: &bool, _, cx| {
            let t = if *hovered { 1.0 } else { 0.0 };
            this.drive(format!("h:{k1}"), t, false);
            this.drive(format!("hs:{k1}"), t, true);
            if !*hovered {
                this.drive(format!("p:{k1}"), 0.0, true);
            }
            cx.notify();
        }))
        .on_mouse_down(
            MouseButton::Left,
            cx.listener(move |this, _: &MouseDownEvent, _, cx| {
                this.drive(format!("p:{k2}"), 1.0, true);
                cx.notify();
            }),
        )
        .on_mouse_up(
            MouseButton::Left,
            cx.listener(move |this, _: &MouseUpEvent, _, cx| {
                this.drive(format!("p:{k3}"), 0.0, true);
                cx.notify();
            }),
        )
        .on_mouse_up_out(
            MouseButton::Left,
            cx.listener(move |this, _: &MouseUpEvent, _, cx| {
                this.drive(format!("p:{k4}"), 0.0, true);
                cx.notify();
            }),
        )
    }

    /// Sample the audio level at a fixed rate into a short history the wave reads.
    fn step_levels(&mut self, dt: f32) {
        let raw = match (&self.audio, self.playing && self.settings.visualizer) {
            (Some(a), true) => a.level(),
            _ => 0.0,
        };
        self.level_acc += dt;
        while self.level_acc >= 1.0 / LEVEL_HZ {
            self.level_acc -= 1.0 / LEVEL_HZ;
            // Auto-gain: map loudness between its slow floor and decaying peak so
            // quiet and loud tracks swing the wave equally, then sharpen contrast.
            self.level_floor += (raw - self.level_floor) * 0.02;
            self.level_peak = (self.level_peak * 0.994).max(raw).max(0.05);
            let lo = self.level_floor * 0.8;
            let n = ((raw - lo) / (self.level_peak - lo).max(1e-3)).clamp(0.0, 1.0).powf(1.6);
            // Bouncy spring: kicks overshoot and ring back.
            self.level_spring.target = if raw > 0.0 { n } else { 0.0 };
            self.level_spring.step(1.0 / LEVEL_HZ);
            self.levels.push_back(self.level_spring.value.max(0.0));
            if self.levels.len() > LEVEL_LEN {
                self.levels.pop_front();
            }
        }
    }

    /// Step every spring by the real time since the last displayed frame and
    /// ask for another vsync-aligned frame while anything is still moving.
    fn advance(&mut self, window: &mut Window) {
        let now = Instant::now();
        // After an idle period, start from a single frame's worth of time instead of
        // the whole idle gap, so the first frame of a new animation doesn't jump.
        let dt = if self.was_animating {
            (now - self.last_frame).as_secs_f32().min(1.0 / 20.0)
        } else {
            1.0 / 120.0
        };
        self.last_frame = now;

        // State-driven targets.
        for (view, label, _) in VIEWS {
            self.drive(format!("nav:{label}"), (self.view == view && !self.show_lyrics) as u8 as f32, true);
        }
        self.drive("on:shuffle".into(), self.shuffle as u8 as f32, true);
        self.drive("on:lyrics".into(), self.show_lyrics as u8 as f32, true);
        self.drive("on:stream".into(), self.settings.stream as u8 as f32, true);
        self.drive("on:visualizer".into(), self.settings.visualizer as u8 as f32, true);
        self.drive("on:motion".into(), self.settings.reduce_motion as u8 as f32, true);
        self.drive("on:dyncolor".into(), self.settings.dynamic_color as u8 as f32, true);
        self.drive("on:search".into(), self.search_focus.is_focused(window) as u8 as f32, true);
        self.drive("on:repeat".into(), (self.repeat != Repeat::Off) as u8 as f32, true);

        let reduce = self.settings.reduce_motion;
        if reduce {
            self.morph.snap();
        }
        self.morph.step(dt);
        self.wave_amp.step(dt);
        self.theme_t.step(dt);
        self.s = self.scheme_from.lerp(&self.scheme_to, self.theme_t.value);
        let mut moving = !self.morph.settled() || !self.wave_amp.settled() || !self.theme_t.settled();
        if let Some(b) = self.bloom.as_mut() {
            *b += dt / 1.1;
            moving = true;
            if *b >= 1.0 {
                self.bloom = None;
            }
        }
        self.anims.retain(|key, s| {
            if reduce {
                s.snap();
            }
            s.step(dt);
            let still = !s.settled();
            moving |= still;
            // Drop finished hover/press springs that are back at rest.
            still || s.value != 0.0 || key.starts_with("nav:")
        });

        if !self.vol_anim.settled() {
            if reduce {
                self.vol_anim.snap();
            }
            self.vol_anim.step(dt);
            self.apply_volume(self.vol_anim.value);
            moving = true;
        }

        moving |= self.follow_lyrics(dt);

        // A different album/artist page starts at the top.
        let detail = self.detail();
        if detail != self.scroll_detail {
            self.scroll_detail = detail;
            self.scrollers[SCROLL_DETAIL].reset();
        }
        let reduce = self.settings.reduce_motion;
        for sc in &mut self.scrollers {
            moving |= sc.step(dt, reduce);
        }

        if self.playing {
            self.spin += dt * 0.35;
        }
        self.step_levels(dt);

        let downloading = self.downloads.values().any(|d| matches!(d, Dl::Downloading(_) | Dl::Processing));
        let continuous = self.playing
            || self.seek_drag.is_some()
            || self.searching
            || self.resolving
            || downloading
            || (self.tracks.is_empty() && self.scanning);
        self.was_animating = moving || continuous;
        if self.was_animating {
            window.request_animation_frame();
        }
    }

    // ---------------------------------------------------------------- library

    fn start_scan(&mut self, root: PathBuf, cx: &mut Context<Self>) {
        self.scanning = true;
        self.root = root.clone();
        let task = cx.background_executor().spawn(async move { library::scan(&root) });
        cx.spawn(async move |this, cx| {
            let tracks = task.await;
            this.update(cx, |this, cx| {
                if let Some(a) = this.audio.as_mut() {
                    a.stop();
                }
                this.tracks = tracks;
                this.stream_tracks.clear();
                this.lyrics.clear();
                this.rebuild_library();
                this.queue.clear();
                this.current = None;
                this.set_playing(false);
                this.scanning = false;
                cx.notify();
            })
            .ok();
        })
        .detach();
        cx.notify();
    }

    fn open_folder(&mut self, cx: &mut Context<Self>) {
        let rx = cx.prompt_for_paths(PathPromptOptions {
            files: false,
            directories: true,
            multiple: false,
            prompt: Some("Use as music library".into()),
        });
        cx.spawn(async move |this, cx| {
            if let Ok(Ok(Some(paths))) = rx.await {
                if let Some(p) = paths.into_iter().next() {
                    this.update(cx, |this, cx| {
                        this.settings.library = Some(p.clone());
                        this.settings.save();
                        this.start_scan(p, cx)
                    })
                    .ok();
                }
            }
        })
        .detach();
    }

    /// Recompute the Songs order and album/artist groupings after `tracks` changes.
    fn rebuild_library(&mut self) {
        let mut order: Vec<usize> = (0..self.tracks.len()).filter(|&i| self.tracks[i].stream.is_none()).collect();
        order.sort_by_cached_key(|&i| self.tracks[i].title.to_lowercase());
        self.song_order = order;
        let (albums, artists) = library::group(&self.tracks);
        self.albums = albums;
        self.open_album = None;
        self.open_artist = None;
        self.artists = artists;
    }

    fn save_settings(&mut self, cx: &mut Context<Self>) {
        self.settings.save();
        cx.notify();
    }

    // --------------------------------------------------------------- playback

    fn next_rand(&mut self) -> u64 {
        self.rng ^= self.rng << 13;
        self.rng ^= self.rng >> 7;
        self.rng ^= self.rng << 17;
        self.rng
    }

    fn shuffle_vec(&mut self, v: &mut [usize]) {
        for i in (1..v.len()).rev() {
            let j = (self.next_rand() % (i as u64 + 1)) as usize;
            v.swap(i, j);
        }
    }

    fn set_playing(&mut self, playing: bool) {
        self.playing = playing;
        self.morph.target = if playing { 1.0 } else { 0.0 };
        self.wave_amp.target = if playing { 1.0 } else { 0.0 };
    }

    /// Start playing `list`, beginning at `start` within it.
    fn play_list(&mut self, list: Vec<usize>, start: usize, cx: &mut Context<Self>) {
        let mut list = list;
        let mut start = start.min(list.len().saturating_sub(1));
        if self.shuffle && !list.is_empty() {
            let first = list.remove(start);
            self.shuffle_vec(&mut list);
            list.insert(0, first);
            start = 0;
        }
        self.queue = list;
        self.play_at(start, cx);
    }

    fn play_at(&mut self, pos: usize, cx: &mut Context<Self>) {
        let Some(&ix) = self.queue.get(pos) else { return };
        self.queue_pos = pos;
        self.current = Some(ix);
        self.play_gen += 1;
        self.resolving = false;

        if let Some(sref) = self.tracks[ix].stream.clone() {
            if let Some(a) = self.audio.as_mut() {
                a.stop();
            }
            self.status = None;
            self.set_playing(self.audio.is_some());
            self.start_stream(ix, sref, cx);
        } else {
            let path = self.tracks[ix].path.clone();
            match self.audio.as_mut() {
                Some(a) => match a.load(&path) {
                    Ok(()) => {
                        self.status = None;
                        self.set_playing(true);
                    }
                    Err(e) => {
                        self.status = Some(format!("Can't play {}: {e}", self.tracks[ix].title).into());
                        self.set_playing(false);
                    }
                },
                None => self.set_playing(false),
            }
        }
        self.prefetch(pos + 1, cx);
        self.retheme(ix, cx);
        self.fetch_lyrics(ix, cx);
        // Per-line highlight springs are keyed by line index; drop the old song's.
        self.anims.retain(|k, _| !k.starts_with("lyr:") && !k.starts_with("lyl-"));
        self.lyr_active = None;
        self.lyr_user_scroll = None;
        self.lyr_scroll.set_offset(point(px(0.), px(0.)));
        self.lyr_follow = Spring::gentle(0.0);
        cx.notify();
    }

    fn cached_stream(&self, id: &str) -> Option<stream::Resolved> {
        // googlevideo URLs expire after ~6h; refresh well before that.
        self.resolved_cache
            .get(id)
            .filter(|(_, at)| at.elapsed() < Duration::from_secs(3 * 3600))
            .map(|(r, _)| r.clone())
    }

    fn start_stream(&mut self, ix: usize, sref: library::StreamRef, cx: &mut Context<Self>) {
        let dur = Some(self.tracks[ix].duration).filter(|d| !d.is_zero());
        if let Some(r) = self.cached_stream(&sref.id) {
            if let Some(a) = self.audio.as_mut() {
                a.load_stream(r, dur);
            }
            return;
        }
        self.resolving = true;
        let generation = self.play_gen;
        let url = sref.page_url.clone();
        let task = cx.background_executor().spawn(async move { stream::resolve(&url) });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            this.update(cx, |this, cx| {
                if let Ok(r) = &result {
                    this.resolved_cache.insert(sref.id.clone(), (r.clone(), Instant::now()));
                }
                if this.play_gen != generation {
                    return; // user moved on
                }
                this.resolving = false;
                match result {
                    Ok(r) => {
                        if let Some(a) = this.audio.as_mut() {
                            a.load_stream(r, dur);
                            if !this.playing {
                                a.pause(); // paused while we were resolving
                            }
                        }
                    }
                    Err(e) => {
                        this.status = Some(format!("Can't stream: {e}").into());
                        this.set_playing(false);
                    }
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// Resolve the next queued stream in the background so it starts without a gap.
    fn prefetch(&mut self, pos: usize, cx: &mut Context<Self>) {
        let Some(&ix) = self.queue.get(pos) else { return };
        let Some(sref) = self.tracks[ix].stream.clone() else { return };
        if self.cached_stream(&sref.id).is_some() {
            return;
        }
        let task = cx.background_executor().spawn(async move { stream::resolve(&sref.page_url).map(|r| (sref.id, r)) });
        cx.spawn(async move |this, cx| {
            if let Ok((id, r)) = task.await {
                this.update(cx, |this, _| {
                    this.resolved_cache.insert(id, (r, Instant::now()));
                })
                .ok();
            }
        })
        .detach();
    }

    /// Re-color the UI from the track's artwork (decoded off the main thread).
    fn retheme(&mut self, ix: usize, cx: &mut Context<Self>) {
        if !self.settings.dynamic_color {
            self.apply_scheme(Scheme::baseline(), (f32::NAN, 0.0));
            return;
        }
        let track = &self.tracks[ix];
        let Some(cover) = track.cover.clone() else {
            let seed = dyncolor::seed_from_color(tile_colors(track.seed).0);
            self.apply_seed(seed);
            return;
        };
        let id = cover.id();
        if let Some(&seed) = self.seed_cache.get(&id) {
            self.apply_seed(seed);
            return;
        }
        let task = cx
            .background_executor()
            .spawn(async move { dyncolor::seed_from_image(cover.bytes()) });
        cx.spawn(async move |this, cx| {
            let seed = task.await;
            this.update(cx, |this, cx| {
                let seed = seed.unwrap_or_else(|| dyncolor::seed_from_color(tile_colors(this.tracks[ix].seed).0));
                this.seed_cache.insert(id, seed);
                if this.current == Some(ix) {
                    this.apply_seed(seed);
                    cx.notify();
                }
            })
            .ok();
        })
        .detach();
    }

    fn apply_seed(&mut self, seed: (f32, f32)) {
        self.apply_scheme(Scheme::from_seed(seed.0, seed.1), seed);
    }

    fn apply_scheme(&mut self, scheme: Scheme, seed: (f32, f32)) {
        // NaN marks the baseline scheme; compare bitwise so it matches itself.
        let same = self.current_seed.is_some_and(|c| c.0.to_bits() == seed.0.to_bits() && c.1.to_bits() == seed.1.to_bits());
        if same {
            return;
        }
        self.current_seed = Some(seed);
        self.scheme_from = self.s;
        self.scheme_to = scheme;
        self.theme_t = Spring::slow(0.0);
        self.theme_t.target = 1.0;
        self.bloom = Some(0.0);
        self.bloom_color = self.scheme_to.primary;
    }

    fn toggle_play(&mut self, cx: &mut Context<Self>) {
        if self.current.is_none() {
            if !self.song_order.is_empty() {
                self.play_list(self.song_order.clone(), 0, cx);
            }
            return;
        }
        if let Some(a) = &self.audio {
            if self.playing { a.pause() } else { a.play() }
        }
        self.set_playing(!self.playing);
        cx.notify();
    }

    fn next(&mut self, manual: bool, cx: &mut Context<Self>) {
        if self.queue.is_empty() {
            return;
        }
        if !manual && self.repeat == Repeat::One {
            self.play_at(self.queue_pos, cx);
        } else if self.queue_pos + 1 < self.queue.len() {
            self.play_at(self.queue_pos + 1, cx);
        } else if self.repeat == Repeat::All || manual {
            self.play_at(0, cx);
        } else {
            self.set_playing(false);
            cx.notify();
        }
    }

    fn prev(&mut self, cx: &mut Context<Self>) {
        let pos = self.audio.as_ref().map(|a| a.position()).unwrap_or_default();
        if pos > Duration::from_secs(3) || self.queue_pos == 0 {
            if let Some(a) = &self.audio {
                a.seek(Duration::ZERO);
            }
        } else {
            self.play_at(self.queue_pos - 1, cx);
        }
    }

    fn toggle_shuffle(&mut self, cx: &mut Context<Self>) {
        self.shuffle = !self.shuffle;
        if self.shuffle && self.queue.len() > 1 {
            let mut rest: Vec<usize> = self.queue.drain(self.queue_pos + 1..).collect();
            self.shuffle_vec(&mut rest);
            self.queue.extend(rest);
        }
        cx.notify();
    }

    fn cycle_repeat(&mut self, cx: &mut Context<Self>) {
        self.repeat = match self.repeat {
            Repeat::Off => Repeat::All,
            Repeat::All => Repeat::One,
            Repeat::One => Repeat::Off,
        };
        cx.notify();
    }

    /// Set volume immediately (click/drag); also stops any wheel glide.
    fn set_volume(&mut self, v: f32) {
        self.vol_anim.target = v.clamp(0.0, 1.0);
        self.vol_anim.snap();
        self.apply_volume(self.vol_anim.value);
    }

    fn apply_volume(&mut self, v: f32) {
        self.volume = v.clamp(0.0, 1.0);
        if let Some(a) = &self.audio {
            a.set_volume(self.volume);
        }
    }

    fn duration(&self) -> Duration {
        self.current.map(|i| self.tracks[i].duration).unwrap_or_default()
    }

    fn position(&self) -> Duration {
        if self.current.is_none() {
            return Duration::ZERO;
        }
        self.audio.as_ref().map(|a| a.position()).unwrap_or_default().min(self.duration())
    }

    fn poll_playback(&mut self, cx: &mut Context<Self>) {
        if self.playing && !self.resolving && self.audio.as_ref().is_some_and(|a| a.finished()) {
            self.next(false, cx);
        }
        self.sync_media(cx);
    }

    /// Handle OS media-key / now-playing requests, and keep the OS view of the
    /// current track and play state up to date.
    fn sync_media(&mut self, cx: &mut Context<Self>) {
        use crate::media::Cmd;
        let Some(cmds) = self.media.as_ref().map(|m| m.poll()) else { return };
        for cmd in cmds {
            match cmd {
                Cmd::Toggle => self.toggle_play(cx),
                Cmd::Play if !self.playing => self.toggle_play(cx),
                Cmd::Pause | Cmd::Stop if self.playing => self.toggle_play(cx),
                Cmd::Next => self.next(true, cx),
                Cmd::Prev => self.prev(cx),
                Cmd::SeekTo(p) => {
                    if let Some(a) = &self.audio {
                        a.seek(p.min(self.duration()));
                    }
                }
                Cmd::SeekBy(s) => {
                    let to = (self.position().as_secs_f32() + s).clamp(0.0, self.duration().as_secs_f32());
                    if let Some(a) = &self.audio {
                        a.seek(Duration::from_secs_f32(to));
                    }
                }
                Cmd::Volume(v) => self.set_volume(v),
                _ => {}
            }
            cx.notify();
        }

        let (playing, pos, vol) = (self.playing, self.position(), self.volume);
        let Some(m) = self.media.as_mut() else { return };
        if self.current != self.media_track {
            self.media_track = self.current;
            match self.current.and_then(|ix| self.tracks.get(ix)) {
                Some(t) => m.set_track(&t.title, &t.artist, &t.album, t.duration, t.cover.as_deref()),
                None => m.stop(),
            }
            m.set_volume(vol);
        }
        if self.current.is_some() {
            m.set_playback(playing, pos);
        }
    }

    fn seek_fraction(bounds: Bounds<Pixels>, x: Pixels) -> f32 {
        let w = f32::from(bounds.size.width).max(1.0);
        (f32::from(x - bounds.origin.x) / w).clamp(0.0, 1.0)
    }

    // ------------------------------------------------------------------ views

    fn nav_rail(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let s = self.s;
        let fab = self.ix("fab");
        let mut rail = div()
            .w(px(96.))
            .h_full()
            .flex_none()
            .flex()
            .flex_col()
            .items_center()
            .pt(px(56.))
            .gap(px(14.))
            .child(
                self.interactive(
                    "fab",
                    div()
                        .id("fab-open")
                        .size(px(56.))
                        .rounded(px(lerp(lerp(16.0, 28.0, fab.hs), 12.0, fab.p)))
                        .bg(state_layer(s.tertiary_container, s.on_tertiary_container, 0.08 * fab.h + 0.1 * fab.p))
                        .shadow_md()
                        .flex()
                        .items_center()
                        .justify_center()
                        .cursor_pointer()
                        .tooltip(tip("Open music folder"))
                        .on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.open_folder(cx))),
                    cx,
                )
                .child(icon(Icon::Folder, s.on_tertiary_container, 24.)),
            )
            .child(div().h(px(18.)));

        for (view, label, ic) in VIEWS {
            let key = format!("nav-{label}");
            let st = self.ix(&key);
            let sel = self.anim(&format!("nav:{label}"));
            let active = self.view == view && !self.show_lyrics;
            // Indicator grows out from the center (M3 nav rail) with a springy overshoot.
            let ind_w = (56.0 * sel).max(0.0);
            rail = rail.child(
                self.interactive(
                    key.clone(),
                    div()
                        .id(SharedString::from(key))
                        .flex()
                        .flex_col()
                        .items_center()
                        .gap(px(4.))
                        .cursor_pointer()
                        .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                            this.view = view;
                            this.show_lyrics = false;
                            this.close_detail();
                            if view == View::Search {
                                this.search_focus.focus(window);
                            } else {
                                this.focus.focus(window);
                            }
                            cx.notify();
                        })),
                    cx,
                )
                .child(
                    div()
                        .w(px(56.))
                        .h(px(32.))
                        .relative()
                        .child(
                            div()
                                .absolute()
                                .size_full()
                                .rounded_full()
                                .bg(s.on_surface.opacity(0.08 * st.h + 0.1 * st.p)),
                        )
                        .child(
                            div()
                                .absolute()
                                .top_0()
                                .left(px((56.0 - ind_w) / 2.0))
                                .w(px(ind_w))
                                .h(px(32.))
                                .rounded_full()
                                .bg(s.secondary_container),
                        )
                        .child(
                            div()
                                .absolute()
                                .size_full()
                                .flex()
                                .items_center()
                                .justify_center()
                                .child(icon(ic, mix(s.on_surface_variant, s.on_secondary_container, sel), lerp(22.0, 20.0, st.p))),
                        ),
                )
                .child(
                    div()
                        .text_size(px(12.))
                        .font_weight(if active { FontWeight::BOLD } else { FontWeight::MEDIUM })
                        .text_color(mix(s.on_surface_variant, s.on_surface, sel))
                        .child(label),
                ),
            );
        }
        rail
    }

    fn pill_button(
        &self,
        id: &'static str,
        label: &'static str,
        ic: Icon,
        bg: Hsla,
        fg: Hsla,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let st = self.ix(id);
        self.interactive(
            id,
            div()
                .id(id)
                .h(px(56.))
                // Pressed: corners tighten and the button widens slightly.
                .px(px(24.0 + 6.0 * st.p))
                .rounded(px(lerp(lerp(28.0, 18.0, st.hs), 12.0, st.p)))
                .bg(state_layer(bg, fg, 0.08 * st.h + 0.1 * st.p))
                .flex()
                .items_center()
                .gap(px(10.))
                .cursor_pointer(),
            cx,
        )
        .child(icon(ic, fg, 22.))
        .child(
            div()
                .text_size(px(16.))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(fg)
                .child(label),
        )
    }

    fn header(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let s = self.s;
        let (title, count) = if self.show_lyrics {
            ("Lyrics", String::new())
        } else {
            match self.view {
            View::Songs => ("Songs", format!("{} songs", self.song_order.len())),
            View::Settings => ("Settings", "Playback, streaming and appearance".to_string()),
            View::Albums => ("Albums", format!("{} albums", self.albums.len())),
            View::Artists => ("Artists", format!("{} artists", self.artists.len())),
            View::Search => ("Search", String::new()),
            }
        };
        let in_album = self.detail().is_some() && !self.show_lyrics;
        let sub = if in_album {
            String::new()
        } else if self.scanning && self.view != View::Search && !self.show_lyrics {
            format!("Scanning {}…", self.root.display())
        } else {
            count
        };

        div()
            .flex()
            .items_end()
            .justify_between()
            .pt(px(44.))
            .pb(px(20.))
            .px(px(8.))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(2.))
                    .child(
                        div()
                            .text_size(px(52.))
                            .line_height(px(60.))
                            .font_weight(FontWeight::EXTRA_BOLD)
                            .text_color(s.on_surface)
                            .child(title),
                    )
                    .when(!sub.is_empty(), |d| d.child(div().text_size(px(15.)).text_color(s.on_surface_variant).child(sub))),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .when(matches!(self.view, View::Search | View::Settings) || self.show_lyrics || in_album, |d| d.hidden())
                    .child(
                        self.pill_button(
                            "shuffle-all",
                            "Shuffle",
                            Icon::Shuffle,
                            s.secondary_container,
                            s.on_secondary_container,
                            cx,
                        )
                        .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                            if this.song_order.is_empty() {
                                return;
                            }
                            this.shuffle = true;
                            let n = this.song_order.len();
                            let start = (this.next_rand() % n as u64) as usize;
                            this.play_list(this.song_order.clone(), start, cx);
                        })),
                    )
                    .child(
                        self.pill_button("play-all", "Play", Icon::Play, s.primary, s.on_primary, cx)
                            .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                                if !this.song_order.is_empty() {
                                    this.play_list(this.song_order.clone(), 0, cx);
                                }
                            })),
                    ),
            )
    }

    /// Cover art, or a colored cookie shape. `hover` (0..1) morphs the shape.
    fn art_tile(
        cover: Option<&std::sync::Arc<gpui::Image>>,
        seed: u32,
        sz: f32,
        radius: f32,
        hover: f32,
    ) -> AnyElement {
        if let Some(cover) = cover {
            return img(cover.clone())
                .size(px(sz))
                .flex_none()
                .rounded(px(lerp(radius, sz / 2.0, hover * 0.6)))
                .object_fit(ObjectFit::Cover)
                .into_any_element();
        }
        let (bg, fg) = tile_colors(seed);
        let lobes = 4 + seed % 6;
        let base_rot = (seed % 90) as f32 / 30.0;
        div()
            .size(px(sz))
            .flex_none()
            .relative()
            .child(
                cookie(bg, lobes, lerp(0.12, 0.05, hover), base_rot + hover * 0.6)
                    .absolute()
                    .size_full(),
            )
            .child(
                div()
                    .absolute()
                    .size_full()
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(icon(Icon::Note, fg, sz * lerp(0.42, 0.48, hover))),
            )
            .into_any_element()
    }

    fn eq_bars(&self) -> impl IntoElement {
        let s = self.s;
        let t = self.clock.elapsed().as_secs_f32();
        let amp = self.wave_amp.value;
        div().flex().items_end().gap(px(2.)).h(px(16.)).children((0..3).map(move |i| {
            let f = i as f32;
            let h = 4.0 + amp * 12.0 * (0.5 + 0.5 * (t * (7.0 + f * 2.3) + f * 1.3).sin());
            div().w(px(3.)).h(px(h)).rounded(px(2.)).bg(s.primary)
        }))
    }

    fn songs_view(&self, cx: &mut Context<Self>) -> AnyElement {
        uniform_list(
            "songs",
            self.song_order.len(),
            cx.processor(|this, range: std::ops::Range<usize>, _window, cx| {
                let s = this.s;
                range
                    .map(|row| {
                        let ix = this.song_order[row];
                        let t = &this.tracks[ix];
                        let is_current = this.current == Some(ix);
                        let key = format!("row-{ix}");
                        let st = this.ix(&key);
                        let base = if is_current { s.secondary_container } else { s.on_surface.opacity(0.0) };
                        let bg = if is_current {
                            state_layer(base, s.on_secondary_container, 0.08 * st.h + 0.1 * st.p)
                        } else {
                            s.on_surface.opacity(0.08 * st.h + 0.1 * st.p)
                        };
                        this.interactive(
                            key,
                            div()
                                .id(ix)
                                .w_full()
                                .h(px(76.))
                                .px(px(12.))
                                .flex()
                                .items_center()
                                .gap(px(16.))
                                .rounded(px(if is_current { 28. } else { lerp(16.0, 24.0, st.hs) }))
                                .bg(bg)
                                .cursor_pointer()
                                .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                                    this.play_list(this.song_order.clone(), row, cx);
                                })),
                            cx,
                        )
                        .child(Self::art_tile(t.cover.as_ref(), t.seed, 52., 14., st.hs))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .flex()
                                .flex_col()
                                .gap(px(2.))
                                .child(
                                    div()
                                        .truncate()
                                        .text_size(px(16.))
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .text_color(if is_current { s.primary } else { s.on_surface })
                                        .child(t.title.clone()),
                                )
                                .child(
                                    div()
                                        .truncate()
                                        .text_size(px(14.))
                                        .text_color(s.on_surface_variant)
                                        .child(format!("{} · {}", t.artist, t.album)),
                                ),
                        )
                        .when(is_current, |d| d.child(this.eq_bars()))
                        .child(
                            div()
                                .w(px(52.))
                                .text_size(px(14.))
                                .text_color(s.on_surface_variant)
                                .flex()
                                .justify_end()
                                .child(fmt_time(t.duration)),
                        )
                    })
                    .collect::<Vec<_>>()
            }),
        )
        .flex_1()
        .track_scroll(self.songs_scroll.clone())
        .into_any_element()
    }

    fn albums_view(&self, cx: &mut Context<Self>) -> AnyElement {
        let s = self.s;
        let mut grid = div().flex().flex_wrap().gap(px(20.)).pb(px(24.));
        for (i, a) in self.albums.iter().enumerate() {
            let key = format!("album-{i}");
            let st = self.ix(&key);
            let playing_here = self.current.is_some_and(|c| a.tracks.contains(&c));
            let bg = if playing_here {
                state_layer(s.secondary_container, s.on_secondary_container, 0.08 * st.h + 0.1 * st.p)
            } else {
                s.on_surface.opacity(0.08 * st.h + 0.1 * st.p)
            };
            grid = grid.child(
                self.interactive(
                    key,
                    div()
                        .id(("album", i))
                        .w(px(180.))
                        .flex()
                        .flex_col()
                        .gap(px(10.))
                        .p(px(8.))
                        .rounded(px(28.))
                        .bg(bg)
                        .cursor_pointer()
                        .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                            this.open_album = Some(i);
                            cx.notify();
                        })),
                    cx,
                )
                .child(
                    // Press squishes the artwork slightly.
                    div()
                        .size(px(164.))
                        .flex()
                        .items_center()
                        .justify_center()
                        .child(Self::art_tile(a.cover.as_ref(), a.seed, 164.0 - 10.0 * st.p, 24., st.hs)),
                )
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .px(px(4.))
                        .child(div().truncate().text_size(px(15.)).font_weight(FontWeight::SEMIBOLD).child(a.name.clone()))
                        .child(
                            div()
                                .truncate()
                                .text_size(px(13.))
                                .text_color(s.on_surface_variant)
                                .child(a.artist.clone()),
                        ),
                ),
            );
        }
        div()
            .id("albums")
            .flex_1()
            .overflow_y_scroll()
            .track_scroll(&self.scrollers[SCROLL_ALBUMS].handle)
            .child(grid)
            .into_any_element()
    }

    /// The open album/artist page, if any (and valid for the current view).
    fn detail(&self) -> Option<Detail> {
        match self.view {
            View::Albums => self.open_album.filter(|&i| i < self.albums.len()).map(Detail::Album),
            View::Artists => self.open_artist.filter(|&i| i < self.artists.len()).map(Detail::Artist),
            _ => None,
        }
    }

    fn close_detail(&mut self) {
        self.open_album = None;
        self.open_artist = None;
    }

    fn detail_tracks(&self, d: Detail) -> Vec<usize> {
        match d {
            Detail::Album(i) => self.albums[i].tracks.clone(),
            Detail::Artist(i) => self.artists[i].tracks.clone(),
        }
    }

    fn detail_page(&self, d: Detail, cx: &mut Context<Self>) -> AnyElement {
        let s = self.s;
        let tracks = self.detail_tracks(d);
        let total: Duration = tracks.iter().map(|&ix| self.tracks[ix].duration).sum();
        let n = tracks.len();
        let secs = total.as_secs();
        let length = if secs < 60 { format!("{secs} sec") } else { format!("{} min", (secs + 30) / 60) };
        let counts = format!("{} {} · {}", n, if n == 1 { "song" } else { "songs" }, length);
        let (art, name, meta, back_label, is_artist) = match d {
            Detail::Album(i) => {
                let a = &self.albums[i];
                (
                    Self::art_tile(a.cover.as_ref(), a.seed, 200., 32., 0.0),
                    a.name.clone(),
                    format!("{} · {}", a.artist, counts),
                    "Albums",
                    false,
                )
            }
            Detail::Artist(i) => {
                let a = &self.artists[i];
                let (bg, fg) = tile_colors(a.seed);
                let initial: String = a.name.chars().next().unwrap_or('?').to_uppercase().collect();
                (
                    div()
                        .size(px(200.))
                        .flex_none()
                        .rounded(px(100.))
                        .bg(bg)
                        .flex()
                        .items_center()
                        .justify_center()
                        .text_size(px(84.))
                        .font_weight(FontWeight::BOLD)
                        .text_color(fg)
                        .child(initial)
                        .into_any_element(),
                    a.name.clone(),
                    counts,
                    "Artists",
                    true,
                )
            }
        };

        let hero = div()
            .flex()
            .items_end()
            .gap(px(28.))
            .pb(px(24.))
            .child(art)
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .gap(px(6.))
                    .child(
                        div()
                            .text_size(px(34.))
                            .line_height(px(40.))
                            .font_weight(FontWeight::EXTRA_BOLD)
                            .child(name),
                    )
                    .child(div().text_size(px(15.)).text_color(s.on_surface_variant).child(meta))
                    .child(
                        div()
                            .flex()
                            .gap(px(8.))
                            .pt(px(14.))
                            .child(
                                self.pill_button("album-play", "Play", Icon::Play, s.primary, s.on_primary, cx)
                                    .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                                        let list = this.detail_tracks(d);
                                        this.play_list(list, 0, cx);
                                    })),
                            )
                            .child(
                                self.pill_button(
                                    "album-shuffle",
                                    "Shuffle",
                                    Icon::Shuffle,
                                    s.secondary_container,
                                    s.on_secondary_container,
                                    cx,
                                )
                                .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                                    let list = this.detail_tracks(d);
                                    if list.is_empty() {
                                        return;
                                    }
                                    this.shuffle = true;
                                    let start = (this.next_rand() % list.len() as u64) as usize;
                                    this.play_list(list, start, cx);
                                })),
                            ),
                    ),
            );

        let mut rows = div().flex().flex_col().gap(px(2.));
        for (pos, &ix) in tracks.iter().enumerate() {
            let t = &self.tracks[ix];
            let is_current = self.current == Some(ix);
            let key = format!("arow-{ix}");
            let st = self.ix(&key);
            let bg = if is_current {
                state_layer(s.secondary_container, s.on_secondary_container, 0.08 * st.h + 0.1 * st.p)
            } else {
                s.on_surface.opacity(0.08 * st.h + 0.1 * st.p)
            };
            rows = rows.child(
                self.interactive(
                    key,
                    div()
                        .id(("arow", ix))
                        .w_full()
                        .h(px(60.))
                        .px(px(16.))
                        .flex()
                        .items_center()
                        .gap(px(16.))
                        .rounded(px(if is_current { 24. } else { lerp(14.0, 22.0, st.hs) }))
                        .bg(bg)
                        .cursor_pointer()
                        .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                            let list = this.detail_tracks(d);
                            this.play_list(list, pos, cx);
                        })),
                    cx,
                )
                .child(
                    div()
                        .w(px(28.))
                        .flex()
                        .justify_center()
                        .text_size(px(15.))
                        .text_color(s.on_surface_variant)
                        .child(if is_current {
                            self.eq_bars().into_any_element()
                        } else {
                            format!("{}", if t.track_no > 0 { t.track_no as usize } else { pos + 1 }).into_any_element()
                        }),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .flex()
                        .flex_col()
                        .child(
                            div()
                                .truncate()
                                .text_size(px(16.))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(if is_current { s.primary } else { s.on_surface })
                                .child(t.title.clone()),
                        )
                        .when(is_artist, |d| {
                            d.child(div().truncate().text_size(px(13.)).text_color(s.on_surface_variant).child(t.album.clone()))
                        }),
                )
                .child(
                    div().text_size(px(14.)).text_color(s.on_surface_variant).child(fmt_time(t.duration)),
                ),
            );
        }

        div()
            .id("album-detail")
            .flex_1()
            .overflow_y_scroll()
            .track_scroll(&self.scrollers[SCROLL_DETAIL].handle)
            .child(
                div().pb(px(20.)).flex().child(
                    self.pill_button("album-back", back_label, Icon::Back, s.secondary_container, s.on_secondary_container, cx)
                        .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                            this.close_detail();
                            cx.notify();
                        })),
                ),
            )
            .child(hero)
            .child(rows)
            .child(div().h(px(24.)))
            .into_any_element()
    }

    fn artists_view(&self, cx: &mut Context<Self>) -> AnyElement {
        let s = self.s;
        let mut list = div().flex().flex_col().gap(px(4.));
        for (i, a) in self.artists.iter().enumerate() {
            let key = format!("artist-{i}");
            let st = self.ix(&key);
            let (bg, fg) = tile_colors(a.seed);
            let initial: String = a.name.chars().next().unwrap_or('?').to_uppercase().collect();
            list = list.child(
                self.interactive(
                    key,
                    div()
                        .id(("artist", i))
                        .h(px(80.))
                        .px(px(12.))
                        .flex()
                        .items_center()
                        .gap(px(16.))
                        .rounded(px(lerp(20.0, 28.0, st.hs)))
                        .bg(s.on_surface.opacity(0.08 * st.h + 0.1 * st.p))
                        .cursor_pointer()
                        .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                            this.open_artist = Some(i);
                            cx.notify();
                        })),
                    cx,
                )
                .child(
                    // Avatar morphs circle -> rounded square on hover.
                    div()
                        .size(px(56.))
                        .flex_none()
                        .rounded(px(lerp(28.0, 16.0, st.hs)))
                        .bg(bg)
                        .flex()
                        .items_center()
                        .justify_center()
                        .text_size(px(22.))
                        .font_weight(FontWeight::BOLD)
                        .text_color(fg)
                        .child(initial),
                )
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .child(div().text_size(px(17.)).font_weight(FontWeight::SEMIBOLD).child(a.name.clone()))
                        .child(
                            div()
                                .text_size(px(14.))
                                .text_color(s.on_surface_variant)
                                .child(format!("{} songs", a.tracks.len())),
                        ),
                ),
            );
        }
        div()
            .id("artists")
            .flex_1()
            .overflow_y_scroll()
            .track_scroll(&self.scrollers[SCROLL_ARTISTS].handle)
            .child(list)
            .into_any_element()
    }

    fn empty_state(&self, cx: &mut Context<Self>) -> AnyElement {
        let s = self.s;
        let spin = self.clock.elapsed().as_secs_f32() * 0.2;
        div()
            .flex_1()
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .gap(px(20.))
            .child(
                div()
                    .size(px(160.))
                    .relative()
                    .child(cookie(s.primary_container, 9, 0.1, spin).absolute().size_full())
                    .child(
                        div()
                            .absolute()
                            .size_full()
                            .flex()
                            .items_center()
                            .justify_center()
                            .child(icon(Icon::Note, s.on_primary_container, 64.)),
                    ),
            )
            .child(
                div()
                    .text_size(px(28.))
                    .font_weight(FontWeight::BOLD)
                    .child(if self.scanning { "Looking for music…" } else { "No music found" }),
            )
            .child(
                div()
                    .text_size(px(15.))
                    .text_color(s.on_surface_variant)
                    .child(format!("Library folder: {}", self.root.display())),
            )
            .when(!self.scanning, |d| {
                d.child(
                    self.pill_button("choose-folder", "Choose folder", Icon::Folder, s.primary, s.on_primary, cx)
                        .on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.open_folder(cx))),
                )
            })
            .into_any_element()
    }

    fn wavy_progress(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let s = self.s;
        let dur = self.duration().as_secs_f32();
        let frac = self
            .seek_drag
            .unwrap_or(if dur > 0.0 { self.position().as_secs_f32() / dur } else { 0.0 });
        let amp = self.wave_amp.value;
        let viz = self.settings.visualizer;
        let levels: Vec<f32> = self.levels.iter().copied().collect();
        let phase = self.clock.elapsed().as_secs_f32() * TAU * 0.9;
        let st = self.ix("seek");
        let handle_h = lerp(24.0, 32.0, st.hs);
        let handle_w = lerp(4.0, 2.0, st.p);
        let store = self.seek_bounds.clone();

        self.interactive(
            "seek",
            div()
                .id("seek")
                .h(px(36.))
                .w_full()
                .cursor_pointer()
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|this, e: &MouseDownEvent, _, cx| {
                        if this.current.is_some() {
                            this.seek_drag = Some(Self::seek_fraction(this.seek_bounds.get(), e.position.x));
                            cx.notify();
                        }
                    }),
                )
                .on_mouse_move(cx.listener(|this, e: &MouseMoveEvent, _, cx| {
                    if this.seek_drag.is_some() && e.pressed_button == Some(MouseButton::Left) {
                        this.seek_drag = Some(Self::seek_fraction(this.seek_bounds.get(), e.position.x));
                        cx.notify();
                    }
                }))
                .on_mouse_up(MouseButton::Left, cx.listener(|this, _: &MouseUpEvent, _, cx| this.commit_seek(cx)))
                .on_mouse_up_out(MouseButton::Left, cx.listener(|this, _: &MouseUpEvent, _, cx| this.commit_seek(cx))),
            cx,
        )
        .child(
            canvas(
                move |b, _, _| store.set(b),
                move |b, _, window, _| {
                    let left = f32::from(b.origin.x);
                    let w = f32::from(b.size.width);
                    let mid = f32::from(b.center().y);
                    let x_end = left + w * frac;
                    let gap = 6.0;

                    // Active: animated sine wave (M3 Expressive wavy indicator).
                    let wave_end = x_end - handle_w / 2.0; // flush against the handle
                    if wave_end > left + 2.0 {
                        // Loudness history scrolls left from the playhead: new sound appears
                        // at the head of the wave and drifts back along it.
                        let amp_at = |x: f32| -> f32 {
                            if !viz {
                                return amp * 3.5;
                            }
                            let age = (wave_end - x).max(0.0) / 220.0 * LEVEL_HZ;
                            let i = age as usize;
                            let f = age - i as f32;
                            let at = |k: usize| levels.len().checked_sub(1 + k).map_or(0.0, |j| levels[j]);
                            let env = at(i) * (1.0 - f) + at(i + 1) * f;
                            amp * (1.5 + 13.0 * env)
                        };
                        let y_at = |x: f32| mid + amp_at(x) * ((x - left) / 40.0 * TAU - phase).sin();
                        let mut pb = PathBuilder::stroke(px(4.));
                        let mut x = left + 2.0;
                        pb.move_to(point(px(x), px(y_at(x))));
                        while x < wave_end {
                            x = (x + 2.0).min(wave_end);
                            pb.line_to(point(px(x), px(y_at(x))));
                        }
                        if let Ok(path) = pb.build() {
                            window.paint_path(path, s.primary);
                        }
                        paint_circle(window, point(px(left + 2.0), px(y_at(left + 2.0))), 2.0, s.primary);
                    }
                    // Inactive track.
                    let start = x_end + gap;
                    let right = left + w;
                    if right - start > 4.0 {
                        window.paint_quad(
                            fill(
                                Bounds { origin: point(px(start), px(mid - 2.0)), size: size(px(right - start), px(4.)) },
                                s.secondary_container,
                            )
                            .corner_radii(px(2.)),
                        );
                        paint_circle(window, point(px(right - 2.0), px(mid)), 2.0, s.primary);
                    }
                    // Handle: grows on hover, thins while pressed.
                    window.paint_quad(
                        fill(
                            Bounds {
                                origin: point(px(x_end - handle_w / 2.0), px(mid - handle_h / 2.0)),
                                size: size(px(handle_w), px(handle_h)),
                            },
                            s.primary,
                        )
                        .corner_radii(px(handle_w / 2.0)),
                    );
                },
            )
            .size_full(),
        )
    }

    fn commit_seek(&mut self, cx: &mut Context<Self>) {
        if let Some(f) = self.seek_drag.take() {
            if let Some(a) = &self.audio {
                a.seek(self.duration().mul_f32(f));
            }
            cx.notify();
        }
    }

    fn volume_slider(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let s = self.s;
        let v = self.volume;
        let st = self.ix("vol");
        let handle_h = lerp(36.0, 40.0, st.hs);
        let handle_w = lerp(4.0, 2.0, st.p);
        let track_h = lerp(16.0, 18.0, st.hs);
        let store = self.vol_bounds.clone();
        self.interactive(
            "vol",
            div()
                .id("volume")
                .flex_1()
                .h(px(40.))
                .cursor_pointer()
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|this, e: &MouseDownEvent, _, cx| {
                        this.vol_drag = true;
                        this.set_volume(Self::seek_fraction(this.vol_bounds.get(), e.position.x));
                        cx.notify();
                    }),
                )
                .on_mouse_move(cx.listener(|this, e: &MouseMoveEvent, _, cx| {
                    if this.vol_drag && e.pressed_button == Some(MouseButton::Left) {
                        this.set_volume(Self::seek_fraction(this.vol_bounds.get(), e.position.x));
                        cx.notify();
                    }
                }))
                .on_mouse_up(MouseButton::Left, cx.listener(|this, _: &MouseUpEvent, _, _| this.vol_drag = false))
                .on_mouse_up_out(MouseButton::Left, cx.listener(|this, _: &MouseUpEvent, _, _| this.vol_drag = false))
                // Wheel/trackpad: up or right = louder; eased via `vol_anim`.
                .on_scroll_wheel(cx.listener(|this, e: &ScrollWheelEvent, _, cx| {
                    let d = e.delta.pixel_delta(px(20.));
                    let amt = f32::from(d.y) + f32::from(d.x);
                    if amt != 0.0 {
                        // ~2% per wheel notch, glided by a spring.
                        this.vol_anim.target = (this.vol_anim.target + amt * 0.001).clamp(0.0, 1.0);
                        cx.stop_propagation();
                        cx.notify();
                    }
                })),
            cx,
        )
        .child(
            canvas(
                move |b, _, _| store.set(b),
                move |b, _, window, _| {
                    // M3 Expressive slider: thick track, gaps, and a tall bar handle.
                    let left = f32::from(b.origin.x);
                    let w = f32::from(b.size.width);
                    let mid = f32::from(b.center().y);
                    let hx = left + w * v;
                    let gap = 4.0 + handle_w / 2.0;
                    if hx - gap > left {
                        window.paint_quad(
                            fill(
                                Bounds {
                                    origin: point(px(left), px(mid - track_h / 2.)),
                                    size: size(px(hx - gap - left), px(track_h)),
                                },
                                s.primary,
                            )
                            .corner_radii(px(track_h / 2.0)),
                        );
                    }
                    if left + w > hx + gap {
                        window.paint_quad(
                            fill(
                                Bounds {
                                    origin: point(px(hx + gap), px(mid - track_h / 2.)),
                                    size: size(px(left + w - hx - gap), px(track_h)),
                                },
                                s.secondary_container,
                            )
                            .corner_radii(px(track_h / 2.0)),
                        );
                    }
                    window.paint_quad(
                        fill(
                            Bounds {
                                origin: point(px(hx - handle_w / 2.0), px(mid - handle_h / 2.0)),
                                size: size(px(handle_w), px(handle_h)),
                            },
                            s.primary,
                        )
                        .corner_radii(px(handle_w / 2.0)),
                    );
                },
            )
            .size_full(),
        )
    }

    fn now_playing(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let s = self.s;
        let track = self.current.map(|i| &self.tracks[i]);
        let m = self.morph.value;
        let art = 264.0;

        // Artwork: rotating scalloped "cookie" behind a cover that morphs shape on play/pause.
        let cookie_color = if track.is_some() { s.primary_container } else { s.surface_container_highest };
        let spin = self.spin;
        let has_cover = track.is_some_and(|t| t.cover.is_some());

        // Glow: a soft colored halo hugging the artwork's shape, plus a wide ambient
        // haze. It "breathes" gently while music plays.
        const BOX: f32 = 312.0;
        let (glow_size, glow_radius) = if has_cover {
            let sz = art * lerp(0.82, 1.0, m);
            (sz, lerp(art / 2.0, 40.0, m))
        } else {
            let sz = BOX * lerp(0.86, 1.0, m) * 0.9;
            (sz, sz / 2.0)
        };
        let breathe = (0.5 + 0.5 * (self.clock.elapsed().as_secs_f32() * 1.8).sin()) * self.wave_amp.value;
        let presence = if track.is_some() { 1.0 } else { 0.0 };
        let glow = div()
            .absolute()
            .top(px((BOX - glow_size) / 2.0))
            .left(px((BOX - glow_size) / 2.0))
            .size(px(glow_size))
            .rounded(px(glow_radius))
            .bg(s.primary_container)
            .shadow(vec![
                BoxShadow {
                    color: s.primary_container.opacity(0.55 * presence),
                    offset: point(px(0.), px(0.)),
                    blur_radius: px(110.),
                    spread_radius: px(12.),
                },
                BoxShadow {
                    color: s.primary.opacity((0.32 + 0.18 * breathe) * presence),
                    offset: point(px(0.), px(0.)),
                    blur_radius: px(34.0 + 14.0 * breathe),
                    spread_radius: px(2.0 + 4.0 * breathe),
                },
            ]);

        let art_center = self.art_center.clone();
        let artwork = div()
            .size(px(BOX))
            .flex_none()
            .relative()
            .flex()
            .items_center()
            .justify_center()
            .child(glow)
            .child(
                canvas(move |b, _, _| art_center.set(b.center()), move |b, _, window, _| {
                    let r = f32::from(b.size.width) / 2.0;
                    paint_cookie(window, b.center(), r * lerp(0.86, 1.0, m), 12, 0.07, spin, cookie_color);
                })
                .absolute()
                .size_full(),
            )
            .child(match track.and_then(|t| t.cover.clone()) {
                Some(cover) => div()
                    .size(px(art * lerp(0.82, 1.0, m)))
                    .overflow_hidden()
                    .child(
                        img(cover)
                            .size_full()
                            .rounded(px(lerp(art / 2.0, 40.0, m)))
                            .object_fit(ObjectFit::Cover),
                    )
                    .into_any_element(),
                None => icon(
                    Icon::Note,
                    if track.is_some() { s.on_primary_container } else { s.on_surface_variant },
                    lerp(96.0, 110.0, m),
                )
                .into_any_element(),
            })
            // Buffering: M3 Expressive loading indicator over the artwork.
            .when(
                track.is_some() && (self.resolving || self.audio.as_ref().is_some_and(|a| a.buffering())),
                |d| {
                    let t = self.clock.elapsed().as_secs_f32();
                    d.child(
                        div()
                            .absolute()
                            .size_full()
                            .flex()
                            .items_center()
                            .justify_center()
                            .child(
                                div()
                                    .size(px(96.))
                                    .rounded_full()
                                    .bg(s.surface_container.opacity(0.88))
                                    .shadow_md()
                                    .child(
                                        canvas(|_, _, _| (), move |b, _, window, _| {
                                            paint_loader(window, b.center(), 26.0, t, s.primary)
                                        })
                                        .size_full(),
                                    ),
                            ),
                    )
                },
            );

        let (title, artist) = match track {
            Some(t) if t.stream.is_some() => (t.title.clone(), SharedString::from(format!("{} · Streaming", t.artist))),
            Some(t) => (t.title.clone(), SharedString::from(format!("{} — {}", t.artist, t.album))),
            None => ("Nothing playing".into(), "Pick a song to start".into()),
        };

        // Expressive button group: the pressed button widens and its neighbours give
        // way; the play button widens and squares off while playing.
        let (sp, sn, sx) = (self.ix("prev"), self.ix("next"), self.ix("play"));
        let side = |id: &'static str, ic: Icon, st: Ix, other: f32, cx: &mut Context<Self>| {
            self.interactive(
                id,
                div()
                    .id(id)
                    .w(px(lerp(72.0, 60.0, m) + 16.0 * st.p - 8.0 * other))
                    .h(px(80.))
                    .rounded(px(lerp(lerp(24.0, 40.0, st.hs), 14.0, st.p)))
                    .bg(state_layer(s.secondary_container, s.on_secondary_container, 0.08 * st.h + 0.1 * st.p))
                    .flex()
                    .items_center()
                    .justify_center()
                    .cursor_pointer(),
                cx,
            )
            .tooltip(tip(if id == "prev" { "Previous (←)" } else { "Next (→)" }))
            .child(icon(ic, s.on_secondary_container, 28.))
        };
        let play_w = lerp(80.0, 128.0, m) + 16.0 * sx.p - 8.0 * (sp.p + sn.p);
        let play_r = lerp(lerp(40.0, 22.0, m), 14.0, sx.p);
        let controls = div()
            .flex()
            .items_center()
            .justify_center()
            .gap(px(8.))
            .child(
                side("prev", Icon::Prev, sp, sx.p + sn.p, cx)
                    .on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.prev(cx))),
            )
            .child(
                self.interactive(
                    "play",
                    div()
                        .id("play")
                        .w(px(play_w))
                        .h(px(80.))
                        .rounded(px(play_r))
                        .bg(state_layer(s.primary, s.on_primary, 0.08 * sx.h + 0.1 * sx.p))
                        .shadow_md()
                        .flex()
                        .items_center()
                        .justify_center()
                        .cursor_pointer()
                        .tooltip(tip(if self.playing { "Pause (Space)" } else { "Play (Space)" }))
                        .on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.toggle_play(cx))),
                    cx,
                )
                .child(icon(if self.playing { Icon::Pause } else { Icon::Play }, s.on_primary, 36.)),
            )
            .child(
                side("next", Icon::Next, sn, sx.p + sp.p, cx)
                    .on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.next(true, cx))),
            );

        let toggle = |id: &'static str, ic: Icon, cx: &mut Context<Self>| {
            let st = self.ix(id);
            let on = self.anim(&format!("on:{id}"));
            let base = mix(s.surface_container, s.tertiary_container, on);
            let fg = mix(s.on_surface_variant, s.on_tertiary_container, on);
            self.interactive(
                id,
                div()
                    .id(id)
                    .size(px(48.))
                    .flex_none()
                    .rounded(px(lerp(lerp(24.0, 14.0, on), 10.0, st.p)))
                    .bg(state_layer(base, fg, 0.08 * st.h + 0.1 * st.p))
                    .flex()
                    .items_center()
                    .justify_center()
                    .cursor_pointer(),
                cx,
            )
            .tooltip(tip(match id {
                "shuffle" => if self.shuffle { "Shuffle: on" } else { "Shuffle: off" },
                "repeat" => match self.repeat {
                    Repeat::Off => "Repeat: off",
                    Repeat::One => "Repeat: one",
                    _ => "Repeat: all",
                },
                _ => if self.show_lyrics { "Hide lyrics (L)" } else { "Show lyrics (L)" },
            }))
            .child(icon(
                if id == "repeat" && self.repeat == Repeat::One { Icon::RepeatOne } else { ic },
                fg,
                22.,
            ))
        };

        div()
            .w(px(392.))
            .flex_none()
            .m(px(16.))
            .mt(px(40.))
            .rounded(px(36.))
            .bg(s.surface_container)
            .p(px(24.))
            .flex()
            .flex_col()
            .items_center()
            .gap(px(14.))
            .child(artwork)
            .child(
                div()
                    .w_full()
                    .flex()
                    .flex_col()
                    .items_center()
                    .gap(px(4.))
                    .child(
                        div()
                            .max_w_full()
                            .truncate()
                            .text_size(px(26.))
                            .font_weight(FontWeight::EXTRA_BOLD)
                            .child(title),
                    )
                    .child(
                        div()
                            .max_w_full()
                            .truncate()
                            .text_size(px(15.))
                            .text_color(s.on_surface_variant)
                            .child(artist),
                    ),
            )
            .child(
                div()
                    .w_full()
                    .flex()
                    .flex_col()
                    .child(self.wavy_progress(cx))
                    .child(
                        div()
                            .flex()
                            .justify_between()
                            .text_size(px(13.))
                            .text_color(s.on_surface_variant)
                            .child(fmt_time(match self.seek_drag {
                                Some(f) => self.duration().mul_f32(f),
                                None => self.position(),
                            }))
                            .child(fmt_time(self.duration())),
                    ),
            )
            .child(controls)
            .child(
                div()
                    .w_full()
                    .flex()
                    .items_center()
                    .gap(px(10.))
                    .child(
                        toggle("shuffle", Icon::Shuffle, cx)
                            .on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.toggle_shuffle(cx))),
                    )
                    .child(icon(Icon::Volume, s.on_surface_variant, 20.))
                    .child(self.volume_slider(cx))
                    .child(
                        toggle("repeat", Icon::Repeat, cx)
                            .on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.cycle_repeat(cx))),
                    )
                    .child(
                        toggle("lyrics", Icon::Lyrics, cx)
                            .on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.toggle_lyrics(cx))),
                    ),
            )
            .when_some(self.status.clone(), |d, msg| {
                d.child(div().text_size(px(14.)).text_color(s.tertiary).child(msg))
            })
    }
}

impl Render for MusicApp {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.advance(window);
        let s = self.s;

        let content = if self.show_lyrics {
            self.lyrics_view(cx)
        } else if self.view == View::Search {
            self.search_view(window, cx)
        } else if self.view == View::Settings {
            self.settings_view(cx)
        } else if self.song_order.is_empty() {
            self.empty_state(cx)
        } else {
            match self.view {
                View::Search | View::Settings => unreachable!(),
                View::Songs => self.songs_view(cx),
                View::Albums | View::Artists if self.detail().is_some() => {
                    let d = self.detail().unwrap();
                    self.detail_page(d, cx)
                }
                View::Albums => self.albums_view(cx),
                View::Artists => self.artists_view(cx),
            }
        };

        div()
            .track_focus(&self.focus)
            .key_context("MusicApp")
            .on_action(cx.listener(|this, _: &PlayPause, _, cx| this.toggle_play(cx)))
            .on_action(cx.listener(|this, _: &NextTrack, _, cx| this.next(true, cx)))
            .on_action(cx.listener(|this, _: &PrevTrack, _, cx| this.prev(cx)))
            .on_action(cx.listener(|this, _: &OpenFolder, _, cx| this.open_folder(cx)))
            // Playback keys (handled here rather than as bindings so typing in the
            // search field doesn't trigger them).
            .on_key_down(cx.listener(|this, e: &KeyDownEvent, window, cx| {
                if this.search_focus.is_focused(window) {
                    return;
                }
                let m = &e.keystroke.modifiers;
                if m.platform || m.control || m.alt {
                    return;
                }
                match e.keystroke.key.as_str() {
                    "space" => this.toggle_play(cx),
                    "right" => this.next(true, cx),
                    "left" => this.prev(cx),
                    "l" => this.toggle_lyrics(cx),
                    "escape" if this.detail().is_some() => {
                        this.close_detail();
                        cx.notify();
                    }
                    "/" => {
                        this.view = View::Search;
                        this.search_focus.focus(window);
                        cx.notify();
                    }
                    _ => return,
                }
                cx.stop_propagation();
            }))
            // Clicking anywhere outside the search field takes focus back.
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _: &MouseDownEvent, window, cx| {
                    if this.search_focus.is_focused(window) {
                        this.focus.focus(window);
                        cx.notify();
                    }
                }),
            )
            .size_full()
            .relative()
            .flex()
            .bg(s.surface)
            .text_color(s.on_surface)
            .font_family(".SystemUIFont")
            .child(self.nav_rail(cx))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .h_full()
                    .flex()
                    .flex_col()
                    .px(px(16.))
                    .child(self.header(cx))
                    .child(div().h(px(1.)).mx(px(8.)).mb(px(8.)).bg(s.outline_variant))
                    .child(content),
            )
            .child(self.now_playing(cx))
            // Theme-change bloom: the new color washes outward from the artwork.
            .when_some(self.bloom, |d, b| {
                let center = self.art_center.get();
                let color = self.bloom_color;
                d.child(
                    canvas(|_, _, _| (), move |bounds, _, window, _| {
                        let e = 1.0 - (1.0 - b).powi(3); // ease-out
                        let reach = f32::from(bounds.size.width).hypot(f32::from(bounds.size.height));
                        let r = lerp(140.0, reach, e);
                        let fade = (1.0 - b).powf(1.5);
                        paint_circle(window, center, r, color.opacity(0.10 * fade));
                        paint_ring(window, center, r, lerp(70.0, 24.0, e), color.opacity(0.22 * fade));
                    })
                    .absolute()
                    .top_0()
                    .left_0()
                    .size_full(),
                )
            })
    }
}

// ---------------------------------------------------------------- search / yt-dlp

impl MusicApp {
    fn search_key(&mut self, e: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let ks = &e.keystroke;
        let cmd = if cfg!(target_os = "macos") { ks.modifiers.platform } else { ks.modifiers.control };
        if cmd {
            match ks.key.as_str() {
                "v" => {
                    if let Some(t) = cx.read_from_clipboard().and_then(|c| c.text()) {
                        self.query.push_str(t.trim());
                    }
                }
                "backspace" => self.query.clear(),
                _ => return, // let cmd-q / cmd-o etc. through
            }
        } else {
            match ks.key.as_str() {
                "backspace" => {
                    if ks.modifiers.alt {
                        let trimmed = self.query.trim_end().len();
                        let cut = self.query[..trimmed].rfind(' ').map_or(0, |i| i + 1);
                        self.query.truncate(cut);
                    } else {
                        self.query.pop();
                    }
                }
                "enter" => self.run_search(cx),
                "escape" => {
                    if self.query.is_empty() {
                        self.focus.focus(window);
                    } else {
                        self.query.clear();
                    }
                }
                "tab" | "left" | "right" | "up" | "down" => {}
                _ => {
                    if let Some(ch) = &ks.key_char {
                        if !ks.modifiers.control {
                            self.query.push_str(ch);
                        }
                    }
                }
            }
        }
        cx.stop_propagation();
        cx.notify();
    }

    fn run_search(&mut self, cx: &mut Context<Self>) {
        let q = self.query.trim().to_string();
        if q.is_empty() || !self.has_ytdlp {
            return;
        }
        self.searching = true;
        self.web_error = None;
        self.search_gen += 1;
        let generation = self.search_gen;
        let task = cx.background_executor().spawn(async move { ytdlp::search(&q) });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            this.update(cx, |this, cx| {
                if this.search_gen != generation {
                    return; // a newer search superseded this one
                }
                this.searching = false;
                match result {
                    Ok(hits) => {
                        if hits.is_empty() {
                            this.web_error = Some("No results".into());
                        }
                        this.results = hits.into_iter().map(|hit| WebResult { hit, thumb: None, square: None }).collect();
                        this.fetch_thumbs(generation, cx);
                    }
                    Err(e) => {
                        this.results.clear();
                        this.web_error = Some(e.to_string().into());
                    }
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
        cx.notify();
    }

    fn fetch_thumbs(&mut self, generation: u64, cx: &mut Context<Self>) {
        for (i, r) in self.results.iter().enumerate() {
            let Some(url) = r.hit.thumb_url.clone() else { continue };
            let task = cx.background_executor().spawn(async move {
                let bytes = ytdlp::fetch_bytes(&url)?;
                let fmt = library::sniff_format(&bytes)?;
                let square = library::square_cover(&bytes);
                Some((std::sync::Arc::new(gpui::Image::from_bytes(fmt, bytes)), square))
            });
            cx.spawn(async move |this, cx| {
                if let Some((img, square)) = task.await {
                    this.update(cx, |this, cx| {
                        if this.search_gen == generation {
                            if let Some(r) = this.results.get_mut(i) {
                                if let Some(&tix) = this.stream_tracks.get(&r.hit.id) {
                                    if this.tracks[tix].cover.is_none() {
                                        this.tracks[tix].cover = square.clone();
                                    }
                                }
                                r.thumb = Some(img);
                                r.square = square;
                                cx.notify();
                            }
                        }
                    })
                    .ok();
                }
            })
            .detach();
        }
    }

    /// Row click: download if new, play if already downloaded.
    fn activate_result(&mut self, i: usize, cx: &mut Context<Self>) {
        if i >= self.results.len() {
            return;
        }
        if self.settings.stream {
            self.stream_results(i, cx);
            return;
        }
        match self.downloads.get(&self.results[i].hit.id).cloned() {
            Some(Dl::Done(path)) => {
                if let Some(ix) = self.track_by_path(&path) {
                    if self.current == Some(ix) {
                        self.toggle_play(cx);
                    } else {
                        let pos = self.song_order.iter().position(|&x| x == ix).unwrap_or(0);
                        self.play_list(self.song_order.clone(), pos, cx);
                    }
                }
            }
            Some(Dl::Downloading(_) | Dl::Processing) => {}
            None | Some(Dl::Failed(_)) => self.start_download(i, cx),
        }
    }

    fn track_by_path(&self, path: &std::path::Path) -> Option<usize> {
        self.tracks.iter().position(|t| t.stream.is_none() && t.path == path)
    }

    /// The track to play for result `j`: the downloaded copy if there is one,
    /// otherwise a (session-only) streaming track.
    fn track_for_result(&mut self, j: usize) -> usize {
        let (id, url, title, channel, duration, thumb) = {
            let r = &self.results[j];
            (r.hit.id.clone(), r.hit.url.clone(), r.hit.title.clone(), r.hit.channel.clone(), r.hit.duration, r.square.clone())
        };
        if let Some(Dl::Done(path)) = self.downloads.get(&id).cloned() {
            if let Some(ix) = self.track_by_path(&path) {
                return ix;
            }
        }
        if let Some(&ix) = self.stream_tracks.get(&id) {
            if self.tracks[ix].cover.is_none() {
                self.tracks[ix].cover = thumb;
            }
            return ix;
        }
        self.tracks.push(Track {
            path: PathBuf::new(),
            title: title.into(),
            artist: if channel.is_empty() { "YouTube".into() } else { channel.into() },
            album: "Streaming".into(),
            track_no: 0,
            duration: Duration::from_secs_f32(duration.unwrap_or(0.0).max(0.0)),
            cover: thumb,
            seed: library::hash(&id),
            stream: Some(library::StreamRef { page_url: url, id: id.clone() }),
        });
        let ix = self.tracks.len() - 1;
        self.stream_tracks.insert(id, ix);
        ix
    }

    /// Stream result `i`, queueing the rest of the results after it.
    fn stream_results(&mut self, i: usize, cx: &mut Context<Self>) {
        let list: Vec<usize> = (0..self.results.len()).map(|j| self.track_for_result(j)).collect();
        if self.current == Some(list[i]) {
            self.toggle_play(cx);
            return;
        }
        self.play_list(list, i, cx);
    }

    fn result_track(&self, i: usize) -> Option<usize> {
        let id = &self.results.get(i)?.hit.id;
        if let Some(Dl::Done(p)) = self.downloads.get(id) {
            if let Some(ix) = self.track_by_path(p) {
                return Some(ix);
            }
        }
        self.stream_tracks.get(id).copied()
    }

    fn start_download(&mut self, i: usize, cx: &mut Context<Self>) {
        let hit = self.results[i].hit.clone();
        let thumb = self.results[i].square.clone();
        self.downloads.insert(hit.id.clone(), Dl::Downloading(0.0));

        let (tx, mut rx) = futures::channel::mpsc::unbounded();
        let out_dir = self.root.join("yt-dlp");
        let url = hit.url.clone();
        // yt-dlp runs for a while; keep it off the shared executor threads.
        std::thread::spawn(move || ytdlp::download(&url, &out_dir, tx));

        let id = hit.id;
        cx.spawn(async move |this, cx| {
            use futures::StreamExt as _;
            while let Some(ev) = rx.next().await {
                let alive = this.update(cx, |this, cx| {
                    let state = match ev {
                        ytdlp::Event::Progress(p) => {
                            if matches!(this.downloads.get(&id), Some(Dl::Processing)) {
                                return;
                            }
                            Dl::Downloading(p)
                        }
                        ytdlp::Event::Processing => Dl::Processing,
                        ytdlp::Event::Done(path) => match library::read_one(&path) {
                            Some(mut t) => {
                                if t.cover.is_none() {
                                    t.cover = thumb.clone();
                                }
                                this.tracks.push(t);
                                this.rebuild_library();
                                Dl::Done(path)
                            }
                            None => Dl::Failed("Downloaded, but couldn't read the file".into()),
                        },
                        ytdlp::Event::Failed(e) => Dl::Failed(e.into()),
                    };
                    this.downloads.insert(id.clone(), state);
                    cx.notify();
                });
                if alive.is_err() {
                    break;
                }
            }
        })
        .detach();
        cx.notify();
    }

    fn search_bar(&self, focused: bool, cx: &mut Context<Self>) -> impl IntoElement {
        let s = self.s;
        let on = self.anim("on:search");
        let st = self.ix("searchbar");
        let t = self.clock.elapsed().as_secs_f32();

        // Show the tail of long input (e.g. URLs) so the caret stays visible.
        let shown: String = {
            let n = self.query.chars().count();
            if n > 64 { format!("…{}", self.query.chars().skip(n - 64).collect::<String>()) } else { self.query.clone() }
        };
        let placeholder = self.query.is_empty();

        let mut bar = div()
            .id("searchbar")
            .track_focus(&self.search_focus)
            .key_context("SearchField")
            .on_key_down(cx.listener(Self::search_key))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _: &MouseDownEvent, window, cx| {
                    this.search_focus.focus(window);
                    cx.stop_propagation();
                    cx.notify();
                }),
            )
            .h(px(64.))
            .w_full()
            .px(px(20.))
            .flex()
            .items_center()
            .gap(px(14.))
            // M3 Expressive: the bar squares off a little and gains an outline when focused.
            .rounded(px(lerp(32.0, 22.0, on)))
            .bg(state_layer(s.surface_container_highest, s.on_surface, 0.08 * st.h))
            .border(px(2.))
            .border_color(s.primary.opacity(on.clamp(0.0, 1.0)))
            .cursor_text()
            .child(icon(Icon::Search, mix(s.on_surface_variant, s.primary, on), 24.))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .items_center()
                    .overflow_hidden()
                    .whitespace_nowrap()
                    .text_size(px(17.))
                    .text_color(if placeholder { s.on_surface_variant } else { s.on_surface })
                    .when(!placeholder, |d| d.child(shown))
                    .when(focused, |d| {
                        d.child(div().w(px(2.)).h(px(24.)).ml(px(1.)).rounded(px(1.)).bg(s.primary))
                    })
                    .when(placeholder, |d| d.child("Search YouTube or paste a link…")),
            );

        bar = if self.searching {
            bar.child(
                canvas(|_, _, _| (), move |b, _, window, _| paint_loader(window, b.center(), 16.0, t, s.primary))
                    .size(px(36.))
                    .flex_none(),
            )
        } else {
            bar.child(
                self.pill_button("search-go", "Search", Icon::Search, s.primary, s.on_primary, cx)
                    .h(px(44.))
                    .on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.run_search(cx))),
            )
        };
        self.interactive("searchbar", bar, cx)
    }

    /// Trailing controls for a result row.
    /// Download mode: one button (download / progress / play).
    /// Stream mode: a separate download button plus a play/pause button.
    fn result_action(&self, i: usize, id: &str, t: f32, cx: &mut Context<Self>) -> AnyElement {
        let s = self.s;
        let state = self.downloads.get(id).cloned();
        let is_current = self.result_track(i).is_some_and(|ix| self.current == Some(ix));
        let circle = |bg: Hsla| div().size(px(48.)).flex_none().rounded_full().bg(bg).flex().items_center().justify_center();

        let ring = |state: &Dl| {
            let (start, sweep) = match state {
                Dl::Downloading(p) => (-TAU / 4.0, TAU * p.max(0.02)),
                _ => (t * TAU * 1.2, 1.8),
            };
            let pct = match state {
                Dl::Downloading(p) => format!("{}", (p * 100.0).round() as u32),
                _ => String::new(),
            };
            div()
                .size(px(48.))
                .flex_none()
                .relative()
                .flex()
                .items_center()
                .justify_center()
                .child(
                    canvas(|_, _, _| (), move |b, _, window, _| {
                        paint_ring(window, b.center(), 21.0, 4.0, s.secondary_container);
                        paint_arc(window, b.center(), 21.0, 4.0, start, sweep, s.primary);
                    })
                    .absolute()
                    .size_full(),
                )
                .child(div().text_size(px(12.)).font_weight(FontWeight::BOLD).text_color(s.primary).child(pct))
                .into_any_element()
        };
        let play_button = |current: bool| {
            let playing = current && self.playing;
            div()
                .size(px(48.))
                .flex_none()
                .rounded(px(if current { 16. } else { 24. }))
                .bg(if current { s.primary } else { s.secondary_container })
                .flex()
                .items_center()
                .justify_center()
                .child(icon(
                    if playing { Icon::Pause } else { Icon::Play },
                    if current { s.on_primary } else { s.on_secondary_container },
                    22.,
                ))
                .into_any_element()
        };

        if !self.settings.stream {
            return match &state {
                None => circle(s.secondary_container).child(icon(Icon::Download, s.on_secondary_container, 22.)).into_any_element(),
                Some(Dl::Failed(_)) => circle(s.tertiary_container).child(icon(Icon::Download, s.on_tertiary_container, 22.)).into_any_element(),
                Some(Dl::Done(_)) => play_button(true).into_any_element(),
                Some(st) => ring(st),
            };
        }

        // Stream mode.
        let dl: AnyElement = match &state {
            Some(Dl::Done(_)) => div()
                .size(px(40.))
                .flex_none()
                .flex()
                .items_center()
                .justify_center()
                .child(icon(Icon::Check, s.primary, 22.))
                .into_any_element(),
            Some(Dl::Downloading(_) | Dl::Processing) => ring(state.as_ref().unwrap()),
            _ => {
                let st = self.ix(&format!("dl-{i}"));
                let failed = matches!(state, Some(Dl::Failed(_)));
                self.interactive(
                    format!("dl-{i}"),
                    div()
                        .id(("dl", i))
                        .size(px(40.))
                        .flex_none()
                        .rounded(px(lerp(20.0, 12.0, st.hs)))
                        .bg(if failed { s.tertiary_container } else { s.on_surface.opacity(0.08 * st.h + 0.1 * st.p) })
                        .flex()
                        .items_center()
                        .justify_center()
                        .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                            cx.stop_propagation();
                            this.start_download(i, cx);
                        })),
                    cx,
                )
                .child(icon(Icon::Download, if failed { s.on_tertiary_container } else { s.on_surface_variant }, 20.))
                .into_any_element()
            }
        };
        div().flex().items_center().gap(px(8.)).child(dl).child(play_button(is_current)).into_any_element()
    }

    fn search_view(&self, window: &Window, cx: &mut Context<Self>) -> AnyElement {
        let s = self.s;
        let focused = self.search_focus.is_focused(window);
        let t = self.clock.elapsed().as_secs_f32();

        let body: AnyElement = if !self.has_ytdlp {
            self.search_message("yt-dlp isn't installed", "Install it with `brew install yt-dlp`, then restart.", false)
        } else if self.results.is_empty() && self.searching {
            div()
                .flex_1()
                .flex()
                .items_center()
                .justify_center()
                .child(
                    canvas(|_, _, _| (), move |b, _, window, _| paint_loader(window, b.center(), 44.0, t, s.primary))
                        .size(px(120.)),
                )
                .into_any_element()
        } else if self.results.is_empty() {
            match &self.web_error {
                Some(e) => self.search_message("Nothing came back", e, true),
                None => self.search_message("Find something to play", "", false),
            }
        } else {
            let mut list = div().flex().flex_col().gap(px(4.)).pb(px(24.));
            for (i, r) in self.results.iter().enumerate() {
                let key = format!("res-{i}");
                let st = self.ix(&key);
                let state = self.downloads.get(&r.hit.id).cloned();
                let mut meta = r.hit.channel.clone();
                if let Some(d) = r.hit.duration {
                    if !meta.is_empty() {
                        meta.push_str(" · ");
                    }
                    meta.push_str(&fmt_time(Duration::from_secs_f32(d)));
                }
                let (meta, meta_color) = match &state {
                    Some(Dl::Failed(e)) => (format!("Failed: {e}"), s.tertiary),
                    Some(Dl::Processing) => ("Converting & tagging…".to_string(), s.primary),
                    Some(Dl::Done(_)) => (format!("{meta} · In your library"), s.on_surface_variant),
                    _ => (meta, s.on_surface_variant),
                };
                let thumb: AnyElement = match &r.thumb {
                    Some(img_src) => img(img_src.clone())
                        .w(px(128.))
                        .h(px(72.))
                        .flex_none()
                        .rounded(px(lerp(14.0, 24.0, st.hs)))
                        .object_fit(ObjectFit::Cover)
                        .into_any_element(),
                    None => div()
                        .w(px(128.))
                        .h(px(72.))
                        .flex_none()
                        .rounded(px(14.))
                        .bg(s.surface_container_highest)
                        .into_any_element(),
                };
                list = list.child(
                    self.interactive(
                        key,
                        div()
                            .id(("res", i))
                            .w_full()
                            .h(px(92.))
                            .px(px(12.))
                            .flex()
                            .items_center()
                            .gap(px(16.))
                            .rounded(px(lerp(18.0, 26.0, st.hs)))
                            .bg(s.on_surface.opacity(0.08 * st.h + 0.1 * st.p))
                            .cursor_pointer()
                            .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| this.activate_result(i, cx))),
                        cx,
                    )
                    .child(thumb)
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .gap(px(4.))
                            .child(
                                div()
                                    .truncate()
                                    .text_size(px(16.))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .child(r.hit.title.clone()),
                            )
                            .child(div().truncate().text_size(px(14.)).text_color(meta_color).child(meta)),
                    )
                    .child(self.result_action(i, &r.hit.id, t, cx)),
                );
            }
            div()
                .id("results")
                .flex_1()
                .overflow_y_scroll()
                .track_scroll(&self.scrollers[SCROLL_RESULTS].handle)
                .child(list)
                .into_any_element()
        };

        div()
            .flex_1()
            .min_h_0()
            .flex()
            .flex_col()
            .gap(px(16.))
            .child(div().px(px(8.)).child(self.search_bar(focused, cx)))
            .when(self.has_ytdlp, |d| d.child(self.stream_chip_row(cx)))
            .child(body)
            .into_any_element()
    }

    fn search_message(&self, title: &str, body: &str, error: bool) -> AnyElement {
        let s = self.s;
        let spin = self.spin * 0.5;
        div()
            .flex_1()
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .gap(px(14.))
            .child(
                div()
                    .size(px(120.))
                    .relative()
                    .child(
                        cookie(if error { s.tertiary_container } else { s.primary_container }, 7, 0.11, spin)
                            .absolute()
                            .size_full(),
                    )
                    .child(
                        div().absolute().size_full().flex().items_center().justify_center().child(icon(
                            Icon::Search,
                            if error { s.on_tertiary_container } else { s.on_primary_container },
                            48.,
                        )),
                    ),
            )
            .child(div().text_size(px(24.)).font_weight(FontWeight::BOLD).child(title.to_string()))
            .when(!body.is_empty(), |d| {
                d.child(
                    div()
                        .max_w(px(460.))
                        .text_center()
                        .text_size(px(15.))
                        .text_color(s.on_surface_variant)
                        .child(body.to_string()),
                )
            })
            .into_any_element()
    }
}

// ------------------------------------------------------------------- settings

impl MusicApp {
    fn toggle_stream_setting(&mut self, cx: &mut Context<Self>) {
        self.settings.stream = !self.settings.stream;
        self.save_settings(cx);
    }

    fn toggle_visualizer(&mut self, cx: &mut Context<Self>) {
        self.settings.visualizer = !self.settings.visualizer;
        self.save_settings(cx);
    }

    fn toggle_reduce_motion(&mut self, cx: &mut Context<Self>) {
        self.settings.reduce_motion = !self.settings.reduce_motion;
        self.save_settings(cx);
    }

    fn toggle_dynamic_color(&mut self, cx: &mut Context<Self>) {
        self.settings.dynamic_color = !self.settings.dynamic_color;
        match self.current {
            Some(ix) => self.retheme(ix, cx),
            None => self.apply_scheme(Scheme::baseline(), (f32::NAN, 0.0)),
        }
        self.save_settings(cx);
    }

    /// M3 Expressive switch. `on` and `pressed` are spring values.
    fn switch(&self, on: f32, hover: f32, pressed: f32) -> impl IntoElement {
        let s = self.s;
        let (w, h) = (52.0, 32.0);
        // Handle grows when on and grows further while pressed.
        let size = lerp(lerp(16.0, 24.0, on), 28.0, pressed);
        let cx_on = lerp(16.0, w - 16.0, on);
        let track = mix(s.surface_container_highest, s.primary, on);
        let handle = mix(s.on_surface_variant, s.on_primary, on);
        div()
            .w(px(w))
            .h(px(h))
            .flex_none()
            .relative()
            .rounded_full()
            .bg(track)
            .border(px(2.))
            .border_color(mix(s.on_surface_variant, s.primary, on))
            .child(
                // Hover halo around the handle.
                div()
                    .absolute()
                    .left(px(cx_on - 20.0 - 2.0))
                    .top(px(h / 2.0 - 20.0 - 2.0))
                    .size(px(40.))
                    .rounded_full()
                    .bg(s.on_surface.opacity(0.08 * hover)),
            )
            .child(
                div()
                    .absolute()
                    .left(px(cx_on - size / 2.0 - 2.0))
                    .top(px(h / 2.0 - size / 2.0 - 2.0))
                    .size(px(size))
                    .rounded_full()
                    .bg(handle)
                    .flex()
                    .items_center()
                    .justify_center()
                    .when(on > 0.5, |d| d.child(icon(Icon::Check, s.primary.opacity((on - 0.5) * 2.0), 16.))),
            )
    }

    fn settings_item(
        &self,
        key: &'static str,
        title: &'static str,
        body: SharedString,
        trailing: AnyElement,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let s = self.s;
        let st = self.ix(key);
        self.interactive(
            key,
            div()
                .id(key)
                .w_full()
                .min_h(px(76.))
                .px(px(20.))
                .py(px(14.))
                .flex()
                .items_center()
                .gap(px(20.))
                .rounded(px(lerp(8.0, 20.0, st.hs)))
                .bg(s.on_surface.opacity(0.08 * st.h + 0.1 * st.p))
                .cursor_pointer(),
            cx,
        )
        .child(
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .flex_col()
                .gap(px(3.))
                .child(div().text_size(px(17.)).font_weight(FontWeight::SEMIBOLD).child(title))
                .child(div().text_size(px(14.)).text_color(s.on_surface_variant).child(body)),
        )
        .child(trailing)
    }

    fn settings_section(&self, title: &'static str, items: Vec<AnyElement>) -> impl IntoElement {
        let s = self.s;
        div()
            .flex()
            .flex_col()
            .gap(px(8.))
            .child(
                div()
                    .px(px(20.))
                    .text_size(px(13.))
                    .font_weight(FontWeight::BOLD)
                    .text_color(s.primary)
                    .child(title.to_uppercase()),
            )
            .child(
                div()
                    .rounded(px(28.))
                    .bg(s.surface_container)
                    .p(px(6.))
                    .flex()
                    .flex_col()
                    .gap(px(2.))
                    .children(items),
            )
    }

    fn settings_view(&self, cx: &mut Context<Self>) -> AnyElement {
        let stream = self.ix("set-stream");
        let color = self.ix("set-color");
        let viz = self.ix("set-viz");
        let motion = self.ix("set-motion");
        let tool_line = |name: &str| match ytdlp::tool(name) {
            Some(p) => format!("Found at {}", p.display()),
            None => format!("Not found — install with `brew install {name}`"),
        };

        let playback = vec![
            self.settings_item(
                "set-stream",
                "Stream search results",
                if self.settings.stream {
                    "On: results play instantly via yt-dlp + ffmpeg. Use the download button to keep a copy.".into()
                } else {
                    "Off: clicking a result downloads it to your library first, then you can play it.".into()
                },
                self.switch(self.anim("on:stream"), stream.h, stream.p).into_any_element(),
                cx,
            )
            .on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.toggle_stream_setting(cx)))
            .into_any_element(),
        ];
        let appearance = vec![
            self.settings_item(
                "set-viz",
                "Music visualizer",
                "Make the wave on the progress bar react to the music.".into(),
                self.switch(self.anim("on:visualizer"), viz.h, viz.p).into_any_element(),
                cx,
            )
            .on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.toggle_visualizer(cx)))
            .into_any_element(),
            self.settings_item(
                "set-motion",
                "Reduce motion",
                "Skip bouncy shape morphs and animated scrolling.".into(),
                self.switch(self.anim("on:motion"), motion.h, motion.p).into_any_element(),
                cx,
            )
            .on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.toggle_reduce_motion(cx)))
            .into_any_element(),
            self.settings_item(
                "set-color",
                "Dynamic color",
                "Tint the whole app with colors from the playing track's artwork.".into(),
                self.switch(self.anim("on:dyncolor"), color.h, color.p).into_any_element(),
                cx,
            )
            .on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.toggle_dynamic_color(cx)))
            .into_any_element(),
        ];
        let s = self.s;
        let library = vec![
            self.settings_item(
                "set-lib",
                "Music folder",
                self.root.display().to_string().into(),
                div()
                    .h(px(40.))
                    .px(px(18.))
                    .rounded_full()
                    .bg(s.secondary_container)
                    .flex()
                    .items_center()
                    .text_size(px(14.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(s.on_secondary_container)
                    .child("Change…")
                    .into_any_element(),
                cx,
            )
            .on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.open_folder(cx)))
            .into_any_element(),
            self.settings_item("set-ytdlp", "yt-dlp", tool_line("yt-dlp").into(), div().into_any_element(), cx)
                .into_any_element(),
            self.settings_item("set-ffmpeg", "ffmpeg", tool_line("ffmpeg").into(), div().into_any_element(), cx)
                .into_any_element(),
        ];

        div()
            .id("settings")
            .flex_1()
            .overflow_y_scroll()
            .track_scroll(&self.scrollers[SCROLL_SETTINGS].handle)
            .child(
                div()
                    .max_w(px(760.))
                    .flex()
                    .flex_col()
                    .gap(px(24.))
                    .pb(px(24.))
                    .child(self.settings_section("Playback", playback))
                    .child(self.settings_section("Appearance", appearance))
                    .child(self.settings_section("Library & tools", library)),
            )
            .into_any_element()
    }

    /// Quick "Stream" filter chip under the search bar.
    fn stream_chip_row(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let s = self.s;
        let on = self.anim("on:stream");
        let st = self.ix("chip-stream");
        let check = (on.clamp(0.0, 1.0) * 18.0).max(0.0);
        div()
            .px(px(8.))
            .flex()
            .items_center()
            .gap(px(12.))
            .child(
                self.interactive(
                    "chip-stream",
                    div()
                        .id("chip-stream")
                        .h(px(36.))
                        .pl(px(lerp(16.0, 10.0, on)))
                        .pr(px(16.))
                        .rounded(px(lerp(10.0, 18.0, st.hs)))
                        .border(px(1.))
                        .border_color(mix(s.outline_variant, s.secondary_container, on))
                        .bg(state_layer(mix(s.surface, s.secondary_container, on), s.on_surface, 0.08 * st.h + 0.1 * st.p))
                        .flex()
                        .items_center()
                        .gap(px(6.))
                        .cursor_pointer()
                        .on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.toggle_stream_setting(cx))),
                    cx,
                )
                .when(check > 0.5, |d| d.child(icon(Icon::Check, s.on_secondary_container, check)))
                .child(
                    div()
                        .text_size(px(14.))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(mix(s.on_surface_variant, s.on_secondary_container, on))
                        .child("Stream"),
                ),
            )
    }
}

// --------------------------------------------------------------------- lyrics

impl MusicApp {
    fn toggle_lyrics(&mut self, cx: &mut Context<Self>) {
        self.show_lyrics = !self.show_lyrics;
        if self.show_lyrics {
            // Snap the follow spring to wherever the list is now.
            self.lyr_follow = Spring::gentle(f32::from(self.lyr_scroll.offset().y));
            self.lyr_user_scroll = None;
        }
        cx.notify();
    }

    fn fetch_lyrics(&mut self, ix: usize, cx: &mut Context<Self>) {
        if self.lyrics.contains_key(&ix) {
            return;
        }
        let t = &self.tracks[ix];
        let q = lyrics::Query {
            path: t.stream.is_none().then(|| t.path.clone()),
            title: t.title.to_string(),
            artist: t.artist.to_string(),
            album: t.album.to_string(),
            duration: t.duration.as_secs_f32(),
            is_stream: t.stream.is_some(),
        };
        self.lyrics.insert(ix, LyricsState::Loading);
        let task = cx.background_executor().spawn(async move { lyrics::find(&q) });
        cx.spawn(async move |this, cx| {
            let found = task.await;
            this.update(cx, |this, cx| {
                this.lyrics.insert(
                    ix,
                    match found {
                        Some(l) => LyricsState::Found(std::sync::Arc::new(l)),
                        None => LyricsState::Missing,
                    },
                );
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn current_lyrics(&self) -> Option<&LyricsState> {
        self.current.and_then(|ix| self.lyrics.get(&ix))
    }

    /// Highlight the sung line and glide the list so it stays in view.
    /// Returns true while still moving.
    fn follow_lyrics(&mut self, dt: f32) -> bool {
        let Some(LyricsState::Found(l)) = self.current_lyrics() else { return false };
        let l = l.clone();
        // Lead slightly so the highlight lands as the line starts.
        let active = l.active_line(self.position().as_secs_f32() + 0.25);
        if active != self.lyr_active {
            if let Some(old) = self.lyr_active {
                self.drive(format!("lyr:{old}"), 0.0, false);
            }
            if let Some(new) = active {
                self.drive(format!("lyr:{new}"), 1.0, false);
            }
            self.lyr_active = active;
        }
        if !self.show_lyrics {
            return false;
        }
        let fx_moving = match &*l {
            lyrics::Lyrics::Synced(lines) => self.step_lyric_fx(lines, active, dt),
            _ => false,
        };
        if let Some(t) = self.lyr_user_scroll {
            if t.elapsed() < Duration::from_millis(3500) {
                return false;
            }
            // Resume following from wherever the user left it.
            self.lyr_user_scroll = None;
            self.lyr_follow = Spring::gentle(f32::from(self.lyr_scroll.offset().y));
        }
        // Child 0 is the top spacer, so line i is child i + 1.
        let Some(item) = self.lyr_scroll.bounds_for_item(active.map_or(0, |a| a + 1)) else { return false };
        let view = self.lyr_scroll.bounds();
        // Child bounds are layout positions without the scroll offset applied.
        let rel_top = f32::from(item.top() - view.top());
        let target = -(rel_top + f32::from(item.size.height) / 2.0 - f32::from(view.size.height) * 0.4);
        let max = f32::from(self.lyr_scroll.max_offset().height);
        self.lyr_follow.target = target.clamp(-max, 0.0);
        if self.settings.reduce_motion {
            self.lyr_follow.snap();
        }
        self.lyr_follow.step(dt);
        self.lyr_scroll.set_offset(point(px(0.), px(self.lyr_follow.value)));
        !self.lyr_follow.settled() || fx_moving
    }

    /// Drive the word/letter springs for the lines around the sung one.
    fn step_lyric_fx(&mut self, lines: &[lyrics::Line], active: Option<usize>, dt: f32) -> bool {
        if self.lyr_fx_track != self.current {
            self.lyr_fx.clear();
            self.lyr_fx_track = self.current;
        }
        let Some(act) = active else {
            self.lyr_fx.clear();
            return false;
        };
        let pos = self.position().as_secs_f32() + 0.1;
        let reduce = self.settings.reduce_motion;
        let mut moving = false;
        let lo = act.saturating_sub(1);
        let hi = (act + 1).min(lines.len().saturating_sub(1));
        self.lyr_fx.retain(|k, _| (lo..=hi).contains(&k.0));
        for (i, line) in lines.iter().enumerate().take(hi + 1).skip(lo) {
            for (j, w) in line.words.iter().enumerate() {
                let goals = word_goals(w.progress(pos));
                let fx = self.lyr_fx.entry((i, j, usize::MAX)).or_insert_with(|| LyricFx::new(false, goals.0, goals.1, 0.0));
                moving |= fx.drive(goals, dt, reduce);
                if w.end - w.start >= LETTER_SPLIT {
                    for c in 0..w.text.chars().count() {
                        let goals = letter_goals(w, c, pos);
                        let fx = self.lyr_fx.entry((i, j, c)).or_insert_with(|| LyricFx::new(true, goals.0, goals.1, 0.0));
                        moving |= fx.drive(goals, dt, reduce);
                    }
                }
            }
        }
        moving
    }

    fn lyrics_view(&self, cx: &mut Context<Self>) -> AnyElement {
        let s = self.s;
        let t = self.clock.elapsed().as_secs_f32();
        match self.current_lyrics() {
            None if self.current.is_none() => self.center_message(Icon::Lyrics, "Nothing playing"),
            None | Some(LyricsState::Loading) => div()
                .flex_1()
                .flex()
                .items_center()
                .justify_center()
                .child(
                    canvas(|_, _, _| (), move |b, _, window, _| paint_loader(window, b.center(), 40.0, t, s.primary))
                        .size(px(110.)),
                )
                .into_any_element(),
            Some(LyricsState::Missing) => self.center_message(Icon::Lyrics, "No lyrics found"),
            Some(LyricsState::Found(l)) => match &**l {
                lyrics::Lyrics::Synced(lines) => {
                    let active = self.lyr_active;
                    let mut list = div()
                        .id("lyrics")
                        .flex_1()
                        .min_h_0()
                        .overflow_y_scroll()
                        .track_scroll(&self.lyr_scroll)
                        .on_scroll_wheel(cx.listener(|this, _: &ScrollWheelEvent, _, _| {
                            this.lyr_user_scroll = Some(Instant::now());
                        }))
                        .child(div().h(px(120.)));
                    // Slight lead so words light as they're heard, not after.
                    let pos = self.position().as_secs_f32() + 0.1;
                    let lift = if self.settings.reduce_motion { 0.0 } else { 4.0 };
                    let sung = s.on_surface;
                    let unsung = s.on_surface.opacity(0.32);
                    for (i, line) in lines.iter().enumerate() {
                        let a = self.anim(&format!("lyr:{i}"));
                        // Lines fade with distance from the sung line (stand-in for blur).
                        let dist = active.map_or(i + 1, |x| i.abs_diff(x)).max(1);
                        let far = match dist { 1 => 0.45, 2 => 0.32, 3 => 0.22, _ => 0.14 };
                        let key = format!("lyl-{i}");
                        let st = self.ix(&key);
                        let time = line.time;
                        let mut row = div()
                            .id(("lyl", i))
                            .w_full()
                            .px(px(12.))
                            .rounded(px(lerp(16.0, 24.0, st.hs)))
                            .bg(s.on_surface.opacity(0.06 * st.h + 0.08 * st.p))
                            .text_size(px(30.))
                            .line_height(px(40.))
                            .font_weight(FontWeight::EXTRA_BOLD)
                            .cursor_pointer()
                            .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                                if let Some(a) = &this.audio {
                                    a.seek(Duration::from_secs_f32(time));
                                }
                                this.lyr_user_scroll = None;
                                cx.notify();
                            }));
                        if line.is_interlude() {
                            // Instrumental break: three dots fill in turn and breathe; collapses when inactive.
                            let p = ((pos - line.time) / (line.end - line.time).max(0.1)).clamp(0.0, 1.0);
                            let breathe = if lift > 0.0 { 1.0 + 0.12 * (t * 3.0).sin() } else { 1.0 };
                            row = row.h(px(56.0 * a)).py(px(8.0 * a)).flex().items_center().gap(px(10.)).children((0..3).map(|k| {
                                let f = (p * 3.0 - k as f32).clamp(0.0, 1.0);
                                let d = 14.0 * a * breathe;
                                div().size(px(d)).rounded_full().bg(mix(unsung, sung, f).opacity(a))
                            }));
                        } else if a > 0.01 {
                            // Sung line, Spicy-style: each word (and, for held words, each
                            // letter) has scale/lift/glow springs chasing curves keyed to how
                            // far through it the singer is; characters fill as syllables sweep.
                            let line_unsung = mix(s.on_surface.opacity(far), unsung, a);
                            let glow_c = s.on_surface;
                            // Lift is exaggerated vs. Spicy's ems so it reads at this size.
                            let gain = if lift > 0.0 { LYRIC_PX * 4.0 } else { 0.0 };
                            row = row.py(px(10.)).flex().flex_wrap().items_center().children(line.words.iter().enumerate().map(|(j, w)| {
                                let p = w.progress(pos);
                                let rest = word_goals(p);
                                let (ws, wl, wg) = self
                                    .lyr_fx
                                    .get(&(i, j, usize::MAX))
                                    .map_or((rest.0, rest.1, 0.0), |f| (f.scale.p, f.lift.p, f.glow.p));
                                let split = w.end - w.start >= LETTER_SPLIT;
                                // Effects fade with the line so it settles smoothly when it ends.
                                let ws = 1.0 + (ws - 1.0) * a;
                                let wl = wl * gain;
                                let wg = (wg * a).clamp(0.0, 1.0);
                                // Per character: fill colour and (held words) letter springs.
                                let chars: Vec<(Hsla, f32, f32, f32)> = (0..w.text.chars().count())
                                    .map(|c| {
                                        let color = mix(line_unsung, sung, w.char_fill(pos, c) * a);
                                        if !split {
                                            return (color, 1.0, 0.0, wg);
                                        }
                                        let r = letter_goals(w, c, pos);
                                        let (ls, ll, lg) = self
                                            .lyr_fx
                                            .get(&(i, j, c))
                                            .map_or((r.0, r.1, 0.0), |f| (f.scale.p, f.lift.p, f.glow.p));
                                        (color, 1.0 + (ls - 1.0) * a, ll * gain, (lg * a).clamp(0.0, 1.0))
                                    })
                                    .collect();
                                let next_join = line.words.get(j + 1).is_some_and(|n| n.join);
                                let text = SharedString::from(w.text.clone());
                                let glyphs = text.clone();
                                let word = div()
                                    .relative()
                                    .mr(px(if next_join { 0. } else { 10. }))
                                    .rounded_full()
                                    .text_size(px(LYRIC_PX))
                                    .line_height(px(40.))
                                    .whitespace_nowrap();
                                // Whole-word bloom: a real (Gaussian) blur, pill-shaped behind the word.
                                let word = if !split && wg > 0.01 {
                                    word.shadow(vec![BoxShadow {
                                        color: glow_c.opacity(0.16 * wg),
                                        offset: point(px(0.), px(wl)),
                                        blur_radius: px(16. + 6. * wg),
                                        spread_radius: px(-9.),
                                    }])
                                } else {
                                    word
                                };
                                // The invisible text holds the layout; the canvas repaints the
                                // word glyph by glyph through GPU transforms (patched gpui):
                                // the whole word zooms about its centre, and held words' letters
                                // swell about their own centres, pushing apart by real advances.
                                word.child(div().text_color(gpui::transparent_black()).child(text)).child(
                                    canvas(
                                        |_, _, _| (),
                                        move |b, _, window, _| {
                                            let font = window.text_style().font();
                                            let run = TextRun {
                                                len: glyphs.len(),
                                                font,
                                                color: sung,
                                                background_color: None,
                                                underline: None,
                                                strikethrough: None,
                                            };
                                            let line = window.text_system().shape_line(glyphs.clone(), px(LYRIC_PX), &[run], None);
                                            let sf = window.scale_factor();
                                            let baseline = b.origin.y + (px(40.) - line.ascent - line.descent) / 2. + line.ascent;
                                            // (font, glyph, x, char index, emoji) in visual order.
                                            let mut gl: Vec<_> = line
                                                .runs
                                                .iter()
                                                .flat_map(|r| r.glyphs.iter().map(move |g| (r.font_id, g)))
                                                .map(|(f, g)| {
                                                    let c = glyphs[..g.index.min(glyphs.len())].chars().count();
                                                    (f, g.id, f32::from(g.position.x), c, g.is_emoji)
                                                })
                                                .collect();
                                            gl.sort_by(|a, b| a.2.total_cmp(&b.2));
                                            let width = f32::from(line.width);
                                            let adv: Vec<f32> =
                                                (0..gl.len()).map(|k| gl.get(k + 1).map_or(width, |n| n.2) - gl[k].2).collect();
                                            let grow: Vec<f32> =
                                                gl.iter().zip(&adv).map(|(g, a)| a * (chars.get(g.3).map_or(1.0, |c| c.1) - 1.0)).collect();
                                            let total: f32 = grow.iter().sum();
                                            let dev = |p: Point<Pixels>| p.scale(sf);
                                            let wc = b.center();
                                            let word_m = TransformationMatrix::unit()
                                                .translate(dev(point(wc.x, wc.y + px(wl))))
                                                .scale(size(ws, ws))
                                                .translate(dev(point(-wc.x, -wc.y)));
                                            let mut before = 0.0;
                                            for (k, &(font_id, id, x, c, emoji)) in gl.iter().enumerate() {
                                                let origin = point(b.origin.x + px(x), baseline);
                                                if emoji {
                                                    let _ = window.paint_emoji(origin, font_id, id, px(LYRIC_PX));
                                                    continue;
                                                }
                                                let (color, ls, ll, g) = chars.get(c).copied().unwrap_or((sung, 1.0, 0.0, 0.0));
                                                let shift = before + grow[k] / 2.0 - total / 2.0;
                                                before += grow[k];
                                                let gc = point(b.origin.x + px(x + adv[k] / 2.0), wc.y);
                                                let m = word_m.compose(
                                                    TransformationMatrix::unit()
                                                        .translate(dev(point(gc.x + px(shift), gc.y + px(ll))))
                                                        .scale(size(ls, ls))
                                                        .translate(dev(point(-gc.x, -gc.y))),
                                                );
                                                if split && g > 0.01 {
                                                    // Per-letter bloom (Gaussian) at the letter's transformed centre.
                                                    let dc = m.apply(point(px(f32::from(gc.x) * sf), px(f32::from(gc.y) * sf)));
                                                    let c2 = point(px(f32::from(dc.x) / sf), px(f32::from(dc.y) / sf));
                                                    let (gw, gh) = (adv[k] * ls * ws * 0.7, LYRIC_PX * ls * ws * 0.6);
                                                    window.paint_shadows(
                                                        Bounds::new(point(c2.x - px(gw / 2.), c2.y - px(gh / 2.)), size(px(gw), px(gh))),
                                                        Corners::all(px(gh / 2.)),
                                                        &[BoxShadow {
                                                            color: glow_c.opacity(0.32 * g),
                                                            offset: point(px(0.), px(0.)),
                                                            blur_radius: px(8. + 10. * g),
                                                            spread_radius: px(0.),
                                                        }],
                                                    );
                                                }
                                                window.with_glyph_transform(m, |window| {
                                                    if g > 0.02 {
                                                        // Tight halo: copies within ~1px read as bloom, not clones.
                                                        for n in 0..8 {
                                                            let ang = n as f32 * TAU / 8.0;
                                                            let o = point(px(1.1 * ang.cos()), px(1.1 * ang.sin()));
                                                            let _ = window.paint_glyph(origin + o, font_id, id, px(LYRIC_PX), glow_c.opacity(0.07 * g));
                                                        }
                                                    }
                                                    let _ = window.paint_glyph(origin, font_id, id, px(LYRIC_PX), color);
                                                });
                                            }
                                        },
                                    )
                                    .absolute()
                                    .top_0()
                                    .left_0()
                                    .size_full(),
                                )
                            }));
                        } else {
                            row = row
                                .py(px(10.))
                                .text_size(px(LYRIC_PX))
                                .text_color(s.on_surface.opacity(far))
                                .child(line.text.clone());
                        }
                        list = list.child(self.interactive(key, row, cx));
                    }
                    list.child(div().h(px(360.))).into_any_element()
                }
                lyrics::Lyrics::Plain(lines) => div()
                    .id("lyrics-plain")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .px(px(12.))
                    .pb(px(40.))
                    .flex()
                    .flex_col()
                    .children(lines.iter().map(|l| {
                        div()
                            .min_h(px(16.))
                            .text_size(px(22.))
                            .line_height(px(34.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(s.on_surface)
                            .child(l.clone())
                    }))
                    .into_any_element(),
            },
        }
    }

    fn center_message(&self, ic: Icon, title: &str) -> AnyElement {
        let s = self.s;
        div()
            .flex_1()
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .gap(px(16.))
            .child(
                div()
                    .size(px(120.))
                    .relative()
                    .child(cookie(s.primary_container, 7, 0.11, self.spin * 0.5).absolute().size_full())
                    .child(
                        div()
                            .absolute()
                            .size_full()
                            .flex()
                            .items_center()
                            .justify_center()
                            .child(icon(ic, s.on_primary_container, 48.)),
                    ),
            )
            .child(div().text_size(px(24.)).font_weight(FontWeight::BOLD).child(title.to_string()))
            .into_any_element()
    }
}
