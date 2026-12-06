//! Thin wrapper over rodio playback for local files and network streams.
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::Duration;

use anyhow::Result;
use rodio::{DeviceSinkBuilder, MixerDeviceSink, Player};

use crate::stream::{self, Resolved, StreamSource, StreamStats};

pub struct Audio {
    _sink: MixerDeviceSink,
    player: Player,
    /// Set while the current source is a network stream.
    stream: Option<Arc<StreamStats>>,
}

impl Audio {
    pub fn new() -> Result<Self> {
        let sink = DeviceSinkBuilder::open_default_sink()?;
        let player = Player::connect_new(sink.mixer());
        Ok(Self { _sink: sink, player, stream: None })
    }

    pub fn load(&mut self, path: &Path) -> Result<()> {
        self.player.clear();
        self.stream = None;
        let file = std::fs::File::open(path)?;
        self.player.append(rodio::Decoder::try_from(file)?);
        self.player.play();
        Ok(())
    }

    pub fn load_stream(&mut self, resolved: Resolved, duration: Option<Duration>) {
        self.player.clear();
        let (source, stats) = StreamSource::new(resolved, duration);
        self.stream = Some(stats);
        self.player.append(source);
        self.player.play();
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
