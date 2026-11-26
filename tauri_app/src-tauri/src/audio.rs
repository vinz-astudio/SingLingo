use std::fs::File;
use std::io::BufReader;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Sender};
use std::time::Duration;

use rodio::{Decoder, OutputStream, OutputStreamHandle, Sink, Source};

use crate::loudness::Loudness;

/// Read a media file's duration without decoding it fully.
/// Used as a fallback when the streaming decoder cannot report total length
/// (e.g. headerless VBR MP3).
fn probe_duration_ms(path: &Path) -> u64 {
    use lofty::file::AudioFile;
    match lofty::read_from_path(path) {
        Ok(f) => f.properties().duration().as_millis() as u64,
        Err(_) => 0,
    }
}

fn open_decoder(path: &str) -> Option<Decoder<BufReader<File>>> {
    let file = File::open(path).ok()?;
    Decoder::new(BufReader::new(file)).ok()
}

enum AudioOp {
    Open {
        path: String,
        volume: f32,
        speed: f32,
        reply: Sender<(bool, u64)>,
    },
    Play {
        from_ms: Option<u64>,
        reply: Sender<bool>,
    },
    Pause,
    Resume {
        reply: Sender<bool>,
    },
    Seek {
        ms: u64,
        playing: bool,
        reply: Sender<bool>,
    },
    SetVolume(f32),
    SetSpeed(f32),
    PositionMs(Sender<u64>),
    IsStopped(Sender<bool>),
    Close,
}

/// Background audio thread. Owns the cpal/WASAPI output stream and the active
/// sink; all audio control runs here so the non-Send `OutputStream` never
/// crosses a thread boundary. This replaces the legacy MCI (`mpegvideo`,
/// DirectShow) backend, whose renderer glitched when feeding high-latency
/// Bluetooth endpoints.
fn spawn_audio_worker() -> Sender<AudioOp> {
    let (tx, rx) = mpsc::channel::<AudioOp>();
    std::thread::spawn(move || {
        // If the output device is unavailable, keep draining the queue so the
        // UI stays responsive; audio ops simply become no-ops.
        let stream: Option<(OutputStream, OutputStreamHandle)> = OutputStream::try_default().ok();
        let handle = stream.as_ref().map(|(_, h)| h.clone());
        let mut sink: Option<Sink> = None;
        let mut path: Option<String> = None;
        let mut cur_volume: f32 = 0.8;
        let mut cur_speed: f32 = 1.0;
        let mut pending: Option<AudioOp> = None;

        loop {
            let op = match pending.take() {
                Some(p) => p,
                None => match rx.recv() {
                    Ok(o) => o,
                    Err(_) => break,
                },
            };
            match op {
                AudioOp::Open { path: p, volume, speed, reply } => {
                    cur_volume = volume;
                    cur_speed = speed;
                    if let Some(old) = sink.take() {
                        old.stop();
                    }
                    let Some(handle) = handle.as_ref() else {
                        let _ = reply.send((false, 0));
                        continue;
                    };
                    let Some(decoder) = open_decoder(&p) else {
                        let _ = reply.send((false, 0));
                        continue;
                    };
                    let len_ms = decoder
                        .total_duration()
                        .map(|d| d.as_millis() as u64)
                        .filter(|&ms| ms > 0)
                        .unwrap_or_else(|| probe_duration_ms(Path::new(&p)));
                    let new_sink = match Sink::try_new(handle) {
                        Ok(s) => s,
                        Err(_) => {
                            let _ = reply.send((false, 0));
                            continue;
                        }
                    };
                    // Stay paused until an explicit Play; a paused sink will not
                    // start the appended source.
                    new_sink.pause();
                    new_sink.set_volume(volume);
                    new_sink.set_speed(speed);
                    new_sink.append(decoder);
                    sink = Some(new_sink);
                    path = Some(p);
                    let _ = reply.send((true, len_ms));
                }
                AudioOp::Play { from_ms, reply } => {
                    let Some(s) = sink.as_ref() else {
                        let _ = reply.send(false);
                        continue;
                    };
                    // If the sink already drained (track ended), rebuild it so we
                    // can play again from the requested position.
                    if s.empty() {
                        if let (Some(handle), Some(p)) = (handle.as_ref(), path.as_ref()) {
                            if let (Ok(news), Some(dec)) = (Sink::try_new(handle), open_decoder(p)) {
                                news.pause();
                                news.set_volume(cur_volume);
                                news.set_speed(cur_speed);
                                news.append(dec);
                                sink = Some(news);
                            }
                        }
                    }
                    let Some(s) = sink.as_ref() else {
                        let _ = reply.send(false);
                        continue;
                    };
                    if let Some(ms) = from_ms {
                        let _ = s.try_seek(Duration::from_millis(ms));
                    }
                    s.play();
                    let _ = reply.send(true);
                }
                AudioOp::Pause => {
                    if let Some(s) = sink.as_ref() {
                        s.pause();
                    }
                }
                AudioOp::Resume { reply } => {
                    if let Some(s) = sink.as_ref() {
                        s.play();
                        let _ = reply.send(true);
                    } else {
                        let _ = reply.send(false);
                    }
                }
                AudioOp::Seek { mut ms, mut playing, mut reply } => {
                    // Coalesce rapid queued seeks so we never build up a backlog.
                    while let Ok(next_op) = rx.try_recv() {
                        match next_op {
                            AudioOp::Seek { ms: nms, playing: npl, reply: nrep } => {
                                let _ = reply.send(true);
                                ms = nms;
                                playing = npl;
                                reply = nrep;
                            }
                            other => {
                                pending = Some(other);
                                break;
                            }
                        }
                    }
                    let ok = if let Some(s) = sink.as_ref() {
                        let r = s.try_seek(Duration::from_millis(ms)).is_ok();
                        if playing {
                            s.play();
                        }
                        r
                    } else {
                        false
                    };
                    let _ = reply.send(ok);
                }
                AudioOp::SetVolume(mut vol) => {
                    while let Ok(next_op) = rx.try_recv() {
                        match next_op {
                            AudioOp::SetVolume(v) => vol = v,
                            other => {
                                pending = Some(other);
                                break;
                            }
                        }
                    }
                    cur_volume = vol;
                    if let Some(s) = sink.as_ref() {
                        s.set_volume(vol);
                    }
                }
                AudioOp::SetSpeed(speed) => {
                    cur_speed = speed;
                    if let Some(s) = sink.as_ref() {
                        s.set_speed(speed);
                    }
                }
                AudioOp::PositionMs(reply) => {
                    let pos = sink.as_ref().map(|s| s.get_pos().as_millis() as u64).unwrap_or(0);
                    let _ = reply.send(pos);
                }
                AudioOp::IsStopped(reply) => {
                    let stopped = sink.as_ref().map(|s| s.empty()).unwrap_or(true);
                    let _ = reply.send(stopped);
                }
                AudioOp::Close => {
                    if let Some(s) = sink.take() {
                        s.stop();
                    }
                    path = None;
                }
            }
        }
    });
    tx
}

pub struct WinAudio {
    worker: Sender<AudioOp>,
    loaded: bool,
    loaded_path: Option<PathBuf>,
    pub loudness: Loudness,
    track_gain: f64,
    pub is_playing: bool,
    pub is_paused: bool,
    pub length_ms: u64,
    pub volume: u32,
    pub speed: f32,
    anchor_ms: u64,
    anchor_at: Option<std::time::Instant>,
    last_sync: Option<std::time::Instant>,
    last_seek_at: Option<std::time::Instant>,
    last_seek_ms: u64,
}

impl WinAudio {
    pub fn new(media_dir: &Path) -> Self {
        Self {
            worker: spawn_audio_worker(),
            loaded: false,
            loaded_path: None,
            loudness: Loudness::new(media_dir),
            track_gain: 1.0,
            is_playing: false,
            is_paused: false,
            length_ms: 0,
            volume: 80,
            speed: 1.0,
            anchor_ms: 0,
            anchor_at: None,
            last_sync: None,
            last_seek_at: None,
            last_seek_ms: 0,
        }
    }

    fn current_clock_ms(&self) -> u64 {
        if !self.loaded {
            return 0;
        }
        let pos = match self.anchor_at {
            Some(t) if self.is_playing => {
                let elapsed = (t.elapsed().as_secs_f64() * 1000.0 * f64::from(self.speed)).round() as u64;
                self.anchor_ms.saturating_add(elapsed)
            }
            _ => self.anchor_ms,
        };
        if self.length_ms > 0 { pos.min(self.length_ms) } else { pos }
    }

    /// Linear volume for rodio: `1.0` == original level. Matches the old MCI
    /// behaviour of attenuating by the measured loudness gain without ever
    /// amplifying past 100% (so no added clipping).
    fn volume_linear(&self) -> f32 {
        let scaled = (f64::from(self.volume) / 100.0) * self.track_gain;
        scaled.clamp(0.0, 1.0) as f32
    }

    pub fn load(&mut self, path: &Path) -> bool {
        self.close();
        if !path.exists() {
            return false;
        }
        let abs = path.canonicalize().unwrap_or_else(|_| path.to_path_buf());
        let abs_str = abs.to_string_lossy();
        let clean = abs_str.strip_prefix(r"\\?\").unwrap_or(&abs_str).to_string();
        self.track_gain = self.loudness.gain(path);
        self.loudness.prepare(path, true);
        let (tx, rx) = mpsc::channel();
        let _ = self.worker.send(AudioOp::Open {
            path: clean,
            volume: self.volume_linear(),
            speed: self.speed,
            reply: tx,
        });
        let (ok, len_ms) = rx.recv_timeout(std::time::Duration::from_millis(3000)).unwrap_or((false, 0));
        if !ok {
            return false;
        }
        self.loaded_path = Some(path.to_owned());
        self.length_ms = len_ms;
        self.loaded = true;
        true
    }

    pub fn play(&mut self, from_ms: Option<u64>) {
        if !self.loaded {
            return;
        }
        if !self.is_playing && !self.is_paused {
            if let Some(path) = &self.loaded_path {
                self.track_gain = self.loudness.gain(path);
                let _ = self.worker.send(AudioOp::SetVolume(self.volume_linear()));
            }
        }
        let start_ms = from_ms.map(|ms| if self.length_ms > 0 { ms.min(self.length_ms) } else { ms });
        if let Some(ms) = start_ms {
            self.last_seek_at = Some(std::time::Instant::now());
            self.last_seek_ms = ms;
        }
        let (tx, rx) = mpsc::channel();
        let _ = self.worker.send(AudioOp::Play { from_ms: start_ms, reply: tx });
        if rx.recv_timeout(std::time::Duration::from_millis(600)).unwrap_or(false) {
            self.anchor_ms = start_ms.unwrap_or_else(|| if self.is_paused { self.anchor_ms } else { 0 });
            self.anchor_at = Some(std::time::Instant::now());
            self.is_playing = true;
            self.is_paused = false;
        }
    }

    pub fn pause(&mut self) {
        if !self.loaded || !self.is_playing {
            return;
        }
        self.anchor_ms = self.current_clock_ms();
        self.anchor_at = None;
        let _ = self.worker.send(AudioOp::Pause);
        self.is_playing = false;
        self.is_paused = true;
    }

    pub fn resume(&mut self) {
        if !self.loaded {
            return;
        }
        if !self.is_paused {
            self.play(None);
            return;
        }
        let (tx, rx) = mpsc::channel();
        let _ = self.worker.send(AudioOp::Resume { reply: tx });
        if rx.recv_timeout(std::time::Duration::from_millis(600)).unwrap_or(false) {
            self.anchor_at = Some(std::time::Instant::now());
            self.is_playing = true;
            self.is_paused = false;
        }
    }

    pub fn seek_ms(&mut self, ms: u64) -> bool {
        if !self.loaded {
            return false;
        }
        let clamped = if self.length_ms > 0 { ms.min(self.length_ms) } else { ms };
        self.last_seek_at = Some(std::time::Instant::now());
        self.last_seek_ms = clamped;
        self.anchor_ms = clamped;
        self.anchor_at = if self.is_playing { Some(std::time::Instant::now()) } else { None };
        let (tx, rx) = mpsc::channel();
        let _ = self.worker.send(AudioOp::Seek {
            ms: clamped,
            playing: self.is_playing,
            reply: tx,
        });
        rx.recv_timeout(std::time::Duration::from_millis(500)).unwrap_or(false)
    }

    /// Seek to `ms` and ensure playback is running immediately (used when releasing a drag/scrub).
    pub fn seek_and_play(&mut self, ms: u64) -> bool {
        if !self.loaded {
            return false;
        }
        if self.is_playing {
            self.seek_ms(ms)
        } else {
            self.play(Some(ms));
            self.is_playing
        }
    }

    pub fn in_seek_grace(&self, ms: u64) -> bool {
        self.last_seek_at
            .is_some_and(|t| t.elapsed() < std::time::Duration::from_millis(ms))
    }

    pub fn set_volume(&mut self, vol: u32) {
        self.volume = vol.min(100);
        if self.loaded {
            let _ = self.worker.send(AudioOp::SetVolume(self.volume_linear()));
        }
    }

    pub fn set_speed(&mut self, spd: f32) {
        self.anchor_ms = self.current_clock_ms();
        if self.is_playing {
            self.anchor_at = Some(std::time::Instant::now());
        }
        self.speed = spd;
        if self.loaded {
            let _ = self.worker.send(AudioOp::SetSpeed(spd));
        }
    }

    pub fn position_ms(&self) -> u64 {
        if !self.loaded {
            return 0;
        }
        if self.in_seek_grace(300) {
            return self.last_seek_ms;
        }
        self.current_clock_ms()
    }

    /// Re-anchor the in-memory clock against the real output position every
    /// ~2.5s so lyrics never drift. (Name kept for call-site compatibility.)
    pub fn sync_clock_from_mci(&mut self) {
        if !self.loaded || !self.is_playing || self.in_seek_grace(1200) {
            return;
        }
        if self.last_sync.is_some_and(|t| t.elapsed() < std::time::Duration::from_millis(2500)) {
            return;
        }
        self.last_sync = Some(std::time::Instant::now());
        let (tx, rx) = mpsc::channel();
        let _ = self.worker.send(AudioOp::PositionMs(tx));
        if let Ok(real_pos) = rx.recv_timeout(std::time::Duration::from_millis(150)) {
            if real_pos == 0 {
                return;
            }
            let clock_pos = self.current_clock_ms();
            if real_pos.abs_diff(clock_pos) > 150 {
                self.anchor_ms = if self.length_ms > 0 { real_pos.min(self.length_ms) } else { real_pos };
                self.anchor_at = Some(std::time::Instant::now());
            }
        }
    }

    pub fn is_stopped(&self) -> bool {
        if !self.loaded || self.is_paused || !self.is_playing || self.in_seek_grace(1200) {
            return !self.is_paused && !self.is_playing;
        }
        // Only query near the end of the track to avoid mid-song false-positives.
        if self.length_ms > 0 && self.current_clock_ms().saturating_add(800) < self.length_ms {
            return false;
        }
        let (tx, rx) = mpsc::channel();
        let _ = self.worker.send(AudioOp::IsStopped(tx));
        rx.recv_timeout(std::time::Duration::from_millis(150)).unwrap_or(false)
    }

    pub fn close(&mut self) {
        let _ = self.worker.send(AudioOp::Close);
        self.loaded = false;
        self.loaded_path = None;
        self.length_ms = 0;
        self.is_playing = false;
        self.is_paused = false;
        self.anchor_ms = 0;
        self.anchor_at = None;
    }
}

impl Drop for WinAudio {
    fn drop(&mut self) {
        self.close();
    }
}
