//! Thin wrapper over rodio playback for local files and network streams.
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::Duration;

use anyhow::Result;
use rodio::{DeviceSinkBuilder, MixerDeviceSink, Player, Source};

use crate::stream::{self, Resolved, StreamSource, StreamStats};

/// Passes samples through unchanged while publishing a running RMS level (0..1)
/// that the UI reads to animate the progress wave.
struct Tap<S> {
    inner: S,
    level: Arc<AtomicU32>,
    sum: f32,
    n: u32,
}

const TAP_WINDOW: u32 = 1024;

impl<S: Source> Iterator for Tap<S> {
    type Item = rodio::Sample;

    fn next(&mut self) -> Option<Self::Item> {
        let v = self.inner.next()?;
        self.sum += v * v;
        self.n += 1;
        if self.n >= TAP_WINDOW {
            let rms = (self.sum / self.n as f32).sqrt();
            self.level.store(rms.to_bits(), Ordering::Relaxed);
            self.sum = 0.0;
            self.n = 0;
        }
        Some(v)
    }
}

impl<S: Source> Source for Tap<S> {
    fn current_span_len(&self) -> Option<usize> { self.inner.current_span_len() }
    fn channels(&self) -> rodio::ChannelCount { self.inner.channels() }
    fn sample_rate(&self) -> rodio::SampleRate { self.inner.sample_rate() }
    fn total_duration(&self) -> Option<Duration> { self.inner.total_duration() }
    fn try_seek(&mut self, pos: Duration) -> Result<(), rodio::source::SeekError> { self.inner.try_seek(pos) }
}

pub struct Audio {
    level: Arc<AtomicU32>,
    _sink: MixerDeviceSink,
    player: Player,
    /// Set while the current source is a network stream.
    stream: Option<Arc<StreamStats>>,
}

impl Audio {
    pub fn new() -> Result<Self> {
        let sink = DeviceSinkBuilder::open_default_sink()?;
        let player = Player::connect_new(sink.mixer());
        Ok(Self { level: Arc::new(AtomicU32::new(0)), _sink: sink, player, stream: None })
    }

    pub fn load(&mut self, path: &Path) -> Result<()> {
        self.player.clear();
        self.stream = None;
        let file = std::fs::File::open(path)?;
        let src = rodio::Decoder::try_from(file)?;
        self.player.append(self.tap(src));
        self.player.play();
        Ok(())
    }

    pub fn load_stream(&mut self, resolved: Resolved, duration: Option<Duration>) {
        self.player.clear();
        let (source, stats) = StreamSource::new(resolved, duration);
        self.stream = Some(stats);
        self.player.append(self.tap(source));
        self.player.play();
    }

    fn tap<S: Source>(&self, inner: S) -> Tap<S> {
        Tap { inner, level: self.level.clone(), sum: 0.0, n: 0 }
    }

    /// Recent RMS loudness of the audio being decoded (linear, typically 0..0.5).
    pub fn level(&self) -> f32 {
        f32::from_bits(self.level.load(Ordering::Relaxed))
    }

    pub fn play(&self) { self.player.play() }
    pub fn pause(&self) { self.player.pause() }
    pub fn finished(&self) -> bool { self.player.empty() }
    pub fn set_volume(&self, v: f32) { self.player.set_volume(v as _) }

    pub fn stop(&mut self) {
        self.player.clear();
        self.stream = None;
    }

    pub fn position(&self) -> Duration {
        let pos = self.player.get_pos();
        match &self.stream {
            Some(stats) => pos.saturating_sub(stream::underrun(stats)),
            None => pos,
        }
    }

    /// True while a stream is waiting on the network.
    pub fn buffering(&self) -> bool {
        self.stream.as_ref().is_some_and(|s| s.starved.load(Ordering::Relaxed)) && !self.player.is_paused()
    }

    pub fn seek(&self, pos: Duration) {
        let _ = self.player.try_seek(pos);
    }
}
