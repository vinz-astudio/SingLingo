use std::ffi::OsStr;
use std::os::windows::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Sender};

use crate::loudness::Loudness;

#[link(name = "winmm")]
extern "system" {
    fn mciSendStringW(
        lpszCommand: *const u16,
        lpszReturnString: *mut u16,
        cchReturn: u32,
        hwndCallback: isize,
    ) -> u32;
}

fn to_wide(s: &str) -> Vec<u16> {
    OsStr::new(s).encode_wide().chain(std::iter::once(0)).collect()
}

fn mci_raw(cmd: &str) -> (u32, String) {
    let wcmd = to_wide(cmd);
    let mut buf = [0u16; 256];
    let err = unsafe { mciSendStringW(wcmd.as_ptr(), buf.as_mut_ptr(), 255, 0) };
    let len = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
    let out = String::from_utf16_lossy(&buf[..len]);
    (err, out)
}

enum MciOp {
    Open {
        path: String,
        vol_mci: u32,
        speed_mci: u32,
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
    SetVolume(u32),
    SetSpeed(u32),
    PositionMs(Sender<u64>),
    IsStopped(Sender<bool>),
    Close,
}

fn spawn_mci_worker() -> Sender<MciOp> {
    let (tx, rx) = mpsc::channel::<MciOp>();
    std::thread::spawn(move || {
        const ALIAS: &str = "songenglish_mci";
        let mut pending: Option<MciOp> = None;
        loop {
            let op = match pending.take() {
                Some(p) => p,
                None => match rx.recv() {
                    Ok(o) => o,
                    Err(_) => break,
                },
            };
            match op {
                MciOp::Open { path, vol_mci, speed_mci, reply } => {
                    let _ = mci_raw(&format!("stop {ALIAS}"));
                    let _ = mci_raw(&format!("close {ALIAS}"));
                    let _ = mci_raw("close all");
                    let (err, _) = mci_raw(&format!("open \"{path}\" type mpegvideo alias {ALIAS}"));
                    if err != 0 {
                        let _ = reply.send((false, 0));
                        continue;
                    }
                    let _ = mci_raw(&format!("set {ALIAS} time format milliseconds"));
                    let _ = mci_raw(&format!("setaudio {ALIAS} volume to {vol_mci}"));
                    let _ = mci_raw(&format!("set {ALIAS} speed {speed_mci}"));
                    let (_, len_s) = mci_raw(&format!("status {ALIAS} length"));
                    let len = len_s.trim().parse::<u64>().unwrap_or(0);
                    let _ = reply.send((true, len));
                }
                MciOp::Play { from_ms, reply } => {
                    let (err, _) = if let Some(ms) = from_ms {
                        mci_raw(&format!("play {ALIAS} from {ms}"))
                    } else {
                        mci_raw(&format!("play {ALIAS}"))
                    };
                    let _ = reply.send(err == 0);
                }
                MciOp::Pause => {
                    let _ = mci_raw(&format!("pause {ALIAS}"));
                }
                MciOp::Resume { reply } => {
                    let (err, _) = mci_raw(&format!("resume {ALIAS}"));
                    let _ = reply.send(err == 0);
                }
                MciOp::Seek { mut ms, mut playing, mut reply } => {
                    // Coalesce rapid queued seeks so MCI never builds up a lag backlog
                    while let Ok(next_op) = rx.try_recv() {
                        match next_op {
                            MciOp::Seek { ms: nms, playing: npl, reply: nrep } => {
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
                    let (err, _) = if playing {
                        mci_raw(&format!("play {ALIAS} from {ms}"))
                    } else {
                        mci_raw(&format!("seek {ALIAS} to {ms}"))
                    };
                    let _ = reply.send(err == 0);
                }
                MciOp::SetVolume(mut vol_mci) => {
                    while let Ok(next_op) = rx.try_recv() {
                        match next_op {
                            MciOp::SetVolume(v) => vol_mci = v,
                            other => {
                                pending = Some(other);
                                break;
                            }
                        }
                    }
                    let _ = mci_raw(&format!("setaudio {ALIAS} volume to {vol_mci}"));
                }
                MciOp::SetSpeed(speed_mci) => {
                    let _ = mci_raw(&format!("set {ALIAS} speed {speed_mci}"));
                }
                MciOp::PositionMs(reply) => {
                    let (err, s) = mci_raw(&format!("status {ALIAS} position"));
                    let pos = if err == 0 { s.trim().parse::<u64>().unwrap_or(0) } else { 0 };
                    let _ = reply.send(pos);
                }
                MciOp::IsStopped(reply) => {
                    let (err, s) = mci_raw(&format!("status {ALIAS} mode"));
                    let _ = reply.send(err == 0 && s.trim().eq_ignore_ascii_case("stopped"));
                }
                MciOp::Close => {
                    let _ = mci_raw(&format!("stop {ALIAS}"));
                    let _ = mci_raw(&format!("close {ALIAS}"));
                    let _ = mci_raw("close all");
                }
            }
        }
    });
    tx
}

pub struct WinAudio {
    worker: Sender<MciOp>,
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
    last_mci_sync: Option<std::time::Instant>,
    last_seek_at: Option<std::time::Instant>,
    last_seek_ms: u64,
}

impl WinAudio {
    pub fn new(media_dir: &Path) -> Self {
        Self {
            worker: spawn_mci_worker(),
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
            last_mci_sync: None,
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

    fn vol_mci(&self) -> u32 {
        (f64::from(self.volume * 10) * self.track_gain).round().min(1000.0) as u32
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
        let _ = self.worker.send(MciOp::Open {
            path: clean,
            vol_mci: self.vol_mci(),
            speed_mci: (self.speed * 1000.0) as u32,
            reply: tx,
        });
        let (ok, len_ms) = rx.recv().unwrap_or((false, 0));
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
                let _ = self.worker.send(MciOp::SetVolume(self.vol_mci()));
            }
        }
        let start_ms = from_ms.map(|ms| if self.length_ms > 0 { ms.min(self.length_ms) } else { ms });
        if let Some(ms) = start_ms {
            self.last_seek_at = Some(std::time::Instant::now());
            self.last_seek_ms = ms;
        }
        let (tx, rx) = mpsc::channel();
        let _ = self.worker.send(MciOp::Play { from_ms: start_ms, reply: tx });
        if rx.recv().unwrap_or(false) {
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
        let _ = self.worker.send(MciOp::Pause);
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
        let _ = self.worker.send(MciOp::Resume { reply: tx });
        if rx.recv().unwrap_or(false) {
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
        let _ = self.worker.send(MciOp::Seek {
            ms: clamped,
            playing: self.is_playing,
            reply: tx,
        });
        rx.recv().unwrap_or(false)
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
            let _ = self.worker.send(MciOp::SetVolume(self.vol_mci()));
        }
    }

    pub fn set_speed(&mut self, spd: f32) {
        self.anchor_ms = self.current_clock_ms();
        if self.is_playing {
            self.anchor_at = Some(std::time::Instant::now());
        }
        self.speed = spd;
        if self.loaded {
            let _ = self.worker.send(MciOp::SetSpeed((spd * 1000.0) as u32));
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

    /// Re-anchor the in-memory clock against real MCI output every ~2.5s so lyrics never drift.
    pub fn sync_clock_from_mci(&mut self) {
        if !self.loaded || !self.is_playing || self.in_seek_grace(1200) {
            return;
        }
        if self.last_mci_sync.is_some_and(|t| t.elapsed() < std::time::Duration::from_millis(2500)) {
            return;
        }
        self.last_mci_sync = Some(std::time::Instant::now());
        let (tx, rx) = mpsc::channel();
        let _ = self.worker.send(MciOp::PositionMs(tx));
        if let Ok(mci_pos) = rx.recv() {
            let clock_pos = self.current_clock_ms();
            if mci_pos.abs_diff(clock_pos) > 100 {
                self.anchor_ms = if self.length_ms > 0 { mci_pos.min(self.length_ms) } else { mci_pos };
                self.anchor_at = Some(std::time::Instant::now());
            }
        }
    }

    pub fn is_stopped(&self) -> bool {
        if !self.loaded || self.is_paused || !self.is_playing || self.in_seek_grace(1200) {
            return !self.is_paused && !self.is_playing;
        }
        // Only query MCI near the end of the track to avoid periodic VBR seek false-positives and poll blocking
        if self.length_ms > 0 && self.current_clock_ms().saturating_add(800) < self.length_ms {
            return false;
        }
        let (tx, rx) = mpsc::channel();
        let _ = self.worker.send(MciOp::IsStopped(tx));
        rx.recv().unwrap_or(true)
    }

    pub fn close(&mut self) {
        let _ = self.worker.send(MciOp::Close);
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
