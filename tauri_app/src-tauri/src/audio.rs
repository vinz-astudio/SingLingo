use std::ffi::OsStr;
use std::os::windows::ffi::OsStrExt;
use std::path::{Path, PathBuf};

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

pub struct WinAudio {
    alias: &'static str,
    loaded: bool,
    loaded_path: Option<PathBuf>,
    pub loudness: Loudness,
    track_gain: f64,
    pub is_playing: bool,
    pub is_paused: bool,
    pub length_ms: u64,
    pub volume: u32,
    pub speed: f32,
}

impl WinAudio {
    pub fn new(media_dir: &Path) -> Self {
        Self {
            alias: "songenglish_mci",
            loaded: false,
            loaded_path: None,
            loudness: Loudness::new(media_dir),
            track_gain: 1.0,
            is_playing: false,
            is_paused: false,
            length_ms: 0,
            volume: 80,
            speed: 1.0,
        }
    }

    fn mci(&self, cmd: &str) -> (u32, String) {
        let wcmd = to_wide(cmd);
        let mut buf = [0u16; 256];
        let err = unsafe { mciSendStringW(wcmd.as_ptr(), buf.as_mut_ptr(), 255, 0) };
        let len = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
        let out = String::from_utf16_lossy(&buf[..len]);
        (err, out)
    }

    pub fn load(&mut self, path: &Path) -> bool {
        self.close();
        if !path.exists() {
            return false;
        }
        let abs = path.canonicalize().unwrap_or_else(|_| path.to_path_buf());
        let abs_str = abs.to_string_lossy();
        let clean = abs_str.strip_prefix(r"\\?\").unwrap_or(&abs_str);
        let (err, _) = self.mci(&format!("open \"{}\" type mpegvideo alias {}", clean, self.alias));
        if err != 0 {
            return false;
        }
        self.mci(&format!("set {} time format milliseconds", self.alias));
        self.track_gain = self.loudness.gain(path);
        self.loudness.prepare(path, true);
        self.loaded_path = Some(path.to_owned());
        self.apply_volume();
        self.mci(&format!("set {} speed {}", self.alias, (self.speed * 1000.0) as u32));
        let (_, len_s) = self.mci(&format!("status {} length", self.alias));
        self.length_ms = len_s.trim().parse::<u64>().unwrap_or(0);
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
                self.apply_volume();
            }
        }
        let (err, _) = if let Some(ms) = from_ms {
            self.mci(&format!("play {} from {}", self.alias, ms))
        } else {
            self.mci(&format!("play {}", self.alias))
        };
        if err == 0 {
            self.is_playing = true;
            self.is_paused = false;
        }
    }

    pub fn pause(&mut self) {
        if !self.loaded || !self.is_playing {
            return;
        }
        self.mci(&format!("pause {}", self.alias));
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
        let (err, _) = self.mci(&format!("resume {}", self.alias));
        if err == 0 {
            self.is_playing = true;
            self.is_paused = false;
        }
    }

    pub fn seek_ms(&mut self, ms: u64) -> bool {
        if !self.loaded {
            return false;
        }
        let clamped = if self.length_ms > 0 { ms.min(self.length_ms) } else { ms };
        let (error, _) = if self.is_playing {
            self.mci(&format!("play {} from {}", self.alias, clamped))
        } else {
            self.mci(&format!("seek {} to {}", self.alias, clamped))
        };
        error == 0
    }

    pub fn set_volume(&mut self, vol: u32) {
        self.volume = vol.min(100);
        if self.loaded {
            self.apply_volume();
        }
    }

    fn apply_volume(&self) {
        let volume = (f64::from(self.volume * 10) * self.track_gain).round().min(1000.0) as u32;
        self.mci(&format!("setaudio {} volume to {volume}", self.alias));
    }

    pub fn set_speed(&mut self, spd: f32) {
        self.speed = spd;
        if self.loaded {
            self.mci(&format!("set {} speed {}", self.alias, (spd * 1000.0) as u32));
        }
    }

    pub fn position_ms(&self) -> u64 {
        if !self.loaded {
            return 0;
        }
        let (err, s) = self.mci(&format!("status {} position", self.alias));
        if err == 0 {
            s.trim().parse::<u64>().unwrap_or(0)
        } else {
            0
        }
    }

    pub fn is_stopped(&self) -> bool {
        if !self.loaded {
            return true;
        }
        let (err, s) = self.mci(&format!("status {} mode", self.alias));
        err == 0 && s.trim().eq_ignore_ascii_case("stopped")
    }

    pub fn close(&mut self) {
        if self.loaded {
            self.mci(&format!("close {}", self.alias));
        }
        self.loaded = false;
        self.loaded_path = None;
        self.length_ms = 0;
        self.is_playing = false;
        self.is_paused = false;
    }
}

impl Drop for WinAudio {
    fn drop(&mut self) {
        self.close();
    }
}
