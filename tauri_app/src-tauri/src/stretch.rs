//! Pitch-preserving tempo control for the audio pipeline.
//!
//! `TempoSource` sits between the decoder and the output sink. It pulls decoded
//! f32 samples, runs them through a pure-Rust WSOLA time-stretcher (tempo
//! change without pitch change), and yields the stretched result. Tempo is
//! driven live by a shared atomic so the UI can change speed mid-playback. A
//! second shared atomic tracks how many source frames have been consumed,
//! giving the media (not wall-clock) playback position for lyric sync.

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::Duration;

use rodio::source::SeekError;
use rodio::Source;
use wsola::TimeStretch;

const CHUNK_FRAMES: usize = 2048;

/// Pack an f64 tempo into the shared atomic.
pub fn tempo_to_bits(t: f64) -> u64 {
    t.to_bits()
}

pub struct TempoSource {
    inner: Box<dyn Source<Item = f32> + Send>,
    /// `None` only if the stretcher could not be built; then audio passes
    /// through untouched (tempo ignored) rather than going silent.
    ts: Option<TimeStretch>,
    channels: u16,
    sample_rate: u32,
    tempo_ctl: Arc<AtomicU64>,
    applied_tempo: f32,
    media_frames: Arc<AtomicU64>,
    out: Vec<f32>,
    out_pos: usize,
    scratch: Vec<f32>,
    inner_done: bool,
    flushed: bool,
    /// Whether the WSOLA stretcher is currently engaged. At tempo ~1.0 we
    /// bypass it entirely so normal-speed playback carries no DSP cost.
    mode_stretch: bool,
}

impl TempoSource {
    pub fn new(
        inner: Box<dyn Source<Item = f32> + Send>,
        channels: u16,
        sample_rate: u32,
        tempo_ctl: Arc<AtomicU64>,
        media_frames: Arc<AtomicU64>,
    ) -> Self {
        let channels = channels.max(1);
        let tempo = f64::from_bits(tempo_ctl.load(Ordering::Relaxed)).max(0.1) as f32;
        let ts = TimeStretch::new(sample_rate, channels).ok().map(|mut t| {
            t.set_tempo(tempo);
            t
        });
        Self {
            inner,
            ts,
            channels,
            sample_rate,
            tempo_ctl,
            applied_tempo: tempo,
            media_frames,
            out: Vec::new(),
            out_pos: 0,
            scratch: Vec::with_capacity(CHUNK_FRAMES * channels as usize),
            inner_done: false,
            flushed: false,
            mode_stretch: false,
        }
    }

    fn is_unity(tempo: f32) -> bool {
        (tempo - 1.0).abs() < 1e-3
    }

    /// Pull up to `CHUNK_FRAMES` frames from the inner decoder into `scratch`.
    /// Returns the number of whole frames read; sets `inner_done` at EOF.
    fn fill_scratch(&mut self) -> usize {
        let ch = self.channels as usize;
        self.scratch.clear();
        let mut frames = 0usize;
        'pull: for _ in 0..CHUNK_FRAMES {
            for _ in 0..ch {
                match self.inner.next() {
                    Some(s) => self.scratch.push(s),
                    None => {
                        self.inner_done = true;
                        self.scratch.truncate(frames * ch);
                        break 'pull;
                    }
                }
            }
            frames += 1;
        }
        if frames > 0 {
            self.media_frames.fetch_add(frames as u64, Ordering::Relaxed);
        }
        frames
    }

    /// Copy the next decoded block straight to the output (no DSP).
    fn pump_passthrough(&mut self) -> bool {
        let frames = self.fill_scratch();
        if frames == 0 {
            return false;
        }
        std::mem::swap(&mut self.out, &mut self.scratch);
        self.out_pos = 0;
        true
    }

    /// Refill `self.out`. Returns false only when fully drained.
    /// Each stretcher touch is a short borrow so `self`-methods stay callable.
    fn pump(&mut self) -> bool {
        let ch = self.channels as usize;

        let want = f64::from_bits(self.tempo_ctl.load(Ordering::Relaxed)).max(0.1) as f32;

        // Bypass the stretcher entirely at (near-)normal speed, or if it could
        // not be built. This keeps 1.0x playback as cheap as a plain decoder.
        let use_stretch = self.ts.is_some() && !Self::is_unity(want);
        if use_stretch != self.mode_stretch {
            // Dropping buffered stretcher samples on the transition avoids
            // replaying stale audio; a tiny seam at the speed change is fine.
            if let Some(ts) = self.ts.as_mut() {
                ts.reset();
            }
            self.mode_stretch = use_stretch;
        }
        if !use_stretch {
            return self.pump_passthrough();
        }

        if (want - self.applied_tempo).abs() > 1e-4 {
            if let Some(ts) = self.ts.as_mut() {
                ts.set_tempo(want);
            }
            self.applied_tempo = want;
        }

        loop {
            let out = self
                .ts
                .as_mut()
                .map(|ts| ts.pull(CHUNK_FRAMES * ch))
                .unwrap_or_default();
            if !out.is_empty() {
                self.out = out;
                self.out_pos = 0;
                return true;
            }
            if !self.inner_done {
                let frames = self.fill_scratch();
                if frames > 0 {
                    // Disjoint field borrows: &self.scratch and &mut self.ts.
                    let block = &self.scratch[..frames * ch];
                    if let Some(ts) = self.ts.as_mut() {
                        ts.push(block);
                    }
                }
                continue;
            }
            if !self.flushed {
                self.flushed = true;
                let tail = self.ts.as_mut().map(|ts| ts.flush()).unwrap_or_default();
                if !tail.is_empty() {
                    self.out = tail;
                    self.out_pos = 0;
                    return true;
                }
                continue;
            }
            return false;
        }
    }
}

impl Iterator for TempoSource {
    type Item = f32;

    fn next(&mut self) -> Option<f32> {
        if self.out_pos >= self.out.len() && !self.pump() {
            return None;
        }
        let s = self.out[self.out_pos];
        self.out_pos += 1;
        Some(s)
    }
}

impl Source for TempoSource {
    fn current_frame_len(&self) -> Option<usize> {
        None
    }

    fn channels(&self) -> u16 {
        self.channels
    }

    fn sample_rate(&self) -> u32 {
        self.sample_rate
    }

    fn total_duration(&self) -> Option<Duration> {
        None
    }

    fn try_seek(&mut self, pos: Duration) -> Result<(), SeekError> {
        self.inner.try_seek(pos)?;
        if let Some(ts) = self.ts.as_mut() {
            ts.reset();
        }
        self.out.clear();
        self.out_pos = 0;
        self.inner_done = false;
        self.flushed = false;
        let frames = (pos.as_secs_f64() * f64::from(self.sample_rate)) as u64;
        self.media_frames.store(frames, Ordering::Relaxed);
        Ok(())
    }
}
