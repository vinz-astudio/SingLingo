#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod audio;
mod data;
mod loudness;
mod lyric_dock;
mod singo;
mod stretch;
mod window_preferences;

use audio::WinAudio;
use data::{
    analyze_hover_context, explain_line_fast, generate_quiz_with_songs, ielts_advice, level_rank,
    load_songs, phrase_notes, practice_advice, recommend_song, valid_ielts, AppSettings,
    ContextLookupResult, DictEntry, DictionaryStore, QuizQuestion, Song, StudyLog,
};
use serde::Serialize;
use singo::{track_text, Action, ChatTurn, Recommendation};
use std::io::{BufRead, BufReader, Write};
use std::os::windows::io::AsRawHandle;
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::{mpsc, Mutex, OnceLock};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicUsize, Ordering};
use tauri::{
    menu::{MenuBuilder, MenuItem, PredefinedMenuItem},
    tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent},
    Emitter, Manager, State,
};

static ACTIVE_ALIGN_PID: AtomicU32 = AtomicU32::new(0);
static INTERACTIVE_AI_WAITERS: AtomicUsize = AtomicUsize::new(0);
static LYRICS_VISIBLE: AtomicBool = AtomicBool::new(false);
static AI_CACHE_MEM: OnceLock<Mutex<std::collections::HashMap<String, String>>> = OnceLock::new();
static CHILD_JOB_HANDLE: OnceLock<isize> = OnceLock::new();

pub(crate) fn set_lyrics_visible_flag(visible: bool) {
    LYRICS_VISIBLE.store(visible, Ordering::Relaxed);
}

#[repr(C)]
#[derive(Copy, Clone, Default)]
struct IoCounters {
    read_operation_count: u64,
    write_operation_count: u64,
    other_operation_count: u64,
    read_transfer_count: u64,
    write_transfer_count: u64,
    other_transfer_count: u64,
}

#[repr(C)]
#[derive(Copy, Clone, Default)]
struct JobObjectBasicLimitInformation {
    per_process_user_time_limit: i64,
    per_job_user_time_limit: i64,
    limit_flags: u32,
    minimum_working_set_size: usize,
    maximum_working_set_size: usize,
    active_process_limit: u32,
    affinity: usize,
    priority_class: u32,
    scheduling_class: u32,
}

#[repr(C)]
#[derive(Copy, Clone, Default)]
struct JobObjectExtendedLimitInformation {
    basic_limit_information: JobObjectBasicLimitInformation,
    io_info: IoCounters,
    process_memory_limit: usize,
    job_memory_limit: usize,
    peak_process_memory_used: usize,
    peak_job_memory_used: usize,
}

#[link(name = "kernel32")]
extern "system" {
    fn CreateJobObjectW(lpJobAttributes: *const core::ffi::c_void, lpName: *const u16) -> isize;
    fn SetInformationJobObject(
        hJob: isize,
        JobObjectInformationClass: i32,
        lpJobObjectInformation: *const core::ffi::c_void,
        cbJobObjectInformationLength: u32,
    ) -> i32;
    fn AssignProcessToJobObject(hJob: isize, hProcess: isize) -> i32;
}

pub(crate) fn assign_child_to_job(child: &Child) {
    let job = *CHILD_JOB_HANDLE.get_or_init(|| unsafe {
        let h = CreateJobObjectW(std::ptr::null(), std::ptr::null());
        if h != 0 {
            let mut info = JobObjectExtendedLimitInformation::default();
            // JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE (0x2000) | JOB_OBJECT_LIMIT_PROCESS_MEMORY (0x0100)
            info.basic_limit_information.limit_flags = 0x0000_2000 | 0x0000_0100;
            info.process_memory_limit = 768 * 1024 * 1024; // Hard 768 MB cap per helper process
            let _ = SetInformationJobObject(
                h,
                9, // JobObjectExtendedLimitInformation
                (&info as *const JobObjectExtendedLimitInformation).cast(),
                std::mem::size_of::<JobObjectExtendedLimitInformation>() as u32,
            );
        }
        h
    });
    if job != 0 {
        unsafe {
            let _ = AssignProcessToJobObject(job, child.as_raw_handle() as isize);
        }
    }
}

struct InteractiveAiGuard;
impl InteractiveAiGuard {
    fn acquire() -> Self {
        INTERACTIVE_AI_WAITERS.fetch_add(1, Ordering::SeqCst);
        Self
    }
}
impl Drop for InteractiveAiGuard {
    fn drop(&mut self) {
        INTERACTIVE_AI_WAITERS.fetch_sub(1, Ordering::SeqCst);
    }
}

fn run_command_with_timeout(
    mut cmd: Command,
    timeout: std::time::Duration,
    pid_slot: Option<&'static AtomicU32>,
) -> Result<std::process::Output, String> {
    cmd.stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .creation_flags(0x0800_4000); // CREATE_NO_WINDOW | BELOW_NORMAL_PRIORITY_CLASS
    let mut child = cmd.spawn().map_err(|e| e.to_string())?;
    assign_child_to_job(&child);
    let pid = child.id();
    if let Some(slot) = pid_slot {
        slot.store(pid, Ordering::SeqCst);
    }
    let mut out_pipe = child.stdout.take();
    let mut err_pipe = child.stderr.take();
    let out_handle = std::thread::spawn(move || {
        let mut buf = Vec::new();
        if let Some(mut r) = out_pipe.take() {
            let _ = std::io::Read::read_to_end(&mut r, &mut buf);
        }
        buf
    });
    let err_handle = std::thread::spawn(move || {
        let mut buf = Vec::new();
        if let Some(mut r) = err_pipe.take() {
            let _ = std::io::Read::read_to_end(&mut r, &mut buf);
        }
        buf
    });
    let deadline = std::time::Instant::now() + timeout;
    let status = loop {
        match child.try_wait() {
            Ok(Some(st)) => break st,
            Ok(None) => {
                if std::time::Instant::now() >= deadline {
                    kill_process_tree(pid);
                    let _ = child.kill();
                    let _ = child.wait();
                    if let Some(slot) = pid_slot {
                        slot.store(0, Ordering::SeqCst);
                    }
                    let _ = out_handle.join();
                    let _ = err_handle.join();
                    return Err("执行超时，已自动终止后台进程以防卡死".to_string());
                }
                std::thread::sleep(std::time::Duration::from_millis(80));
            }
            Err(e) => {
                kill_process_tree(pid);
                if let Some(slot) = pid_slot {
                    slot.store(0, Ordering::SeqCst);
                }
                let _ = out_handle.join();
                let _ = err_handle.join();
                return Err(e.to_string());
            }
        }
    };
    if let Some(slot) = pid_slot {
        slot.store(0, Ordering::SeqCst);
    }
    let stdout = out_handle.join().unwrap_or_default();
    let stderr = err_handle.join().unwrap_or_default();
    Ok(std::process::Output {
        status,
        stdout,
        stderr,
    })
}

fn clamp_to_window_monitor_y(
    win: &tauri::WebviewWindow,
    raw_y: i32,
    popup_h: i32,
    margin: i32,
) -> i32 {
    if let Ok(Some(mon)) = win.current_monitor() {
        let min_y = mon.position().y + margin;
        let max_y = (mon.position().y + mon.size().height as i32 - popup_h - margin).max(min_y);
        raw_y.clamp(min_y, max_y)
    } else {
        raw_y
    }
}

fn python_env_score(py: &Path) -> Option<u32> {
    let mut cmd = Command::new(py);
    cmd.args([
        "-c",
        "import importlib.util as u; print(1 + int(bool(u.find_spec('requests'))) * 2 + int(bool(u.find_spec('yt_dlp'))) * 4 + int(bool(u.find_spec('spacy'))))",
    ]);
    let out = run_command_with_timeout(cmd, std::time::Duration::from_secs(4), None).ok()?;
    if !out.status.success() {
        return None;
    }
    String::from_utf8_lossy(&out.stdout).trim().parse::<u32>().ok()
}

fn resolve_python(base_dir: &Path) -> PathBuf {
    static RESOLVED: OnceLock<PathBuf> = OnceLock::new();
    RESOLVED
        .get_or_init(|| {
            let candidates = [
                base_dir.join("python").join("python.exe"),
                base_dir.join(".venv").join("Scripts").join("python.exe"),
                PathBuf::from("python"),
            ];
            let mut best: Option<(u32, PathBuf)> = None;
            for cand in candidates {
                if cand.is_absolute() && !cand.is_file() {
                    continue;
                }
                if let Some(score) = python_env_score(&cand) {
                    if score >= 7 {
                        return cand;
                    }
                    if best.as_ref().is_none_or(|(b_score, _)| score > *b_score) {
                        best = Some((score, cand));
                    }
                }
            }
            best.map(|(_, p)| p).unwrap_or_else(|| PathBuf::from("python"))
        })
        .clone()
}

struct AiWorkerState {
    base_dir: PathBuf,
    provider: String,
    api_base_url: String,
    api_model: String,
    api_key: String,
    failed: bool,
    child: Option<(Child, ChildStdin, mpsc::Receiver<String>)>,
}

impl AiWorkerState {
    fn new(base_dir: PathBuf) -> Self {
        Self {
            base_dir,
            provider: String::new(),
            api_base_url: String::new(),
            api_model: String::new(),
            api_key: String::new(),
            failed: false,
            child: None,
        }
    }

    fn set_api_config(&mut self, url: &str, model: &str, key: &str) {
        if self.api_base_url != url || self.api_model != model || self.api_key != key {
            self.api_base_url = url.to_string();
            self.api_model = model.to_string();
            self.api_key = key.to_string();
            if self.provider == "api" {
                self.stop();
                self.failed = false;
            }
        }
    }

    fn stop(&mut self) {
        if let Some((mut child, _, _)) = self.child.take() {
            kill_process_tree(child.id());
            let _ = child.kill();
            let _ = child.wait();
        }
    }

    fn select(&mut self, provider: &str) {
        if self.provider != provider {
            self.stop();
            self.provider = provider.to_owned();
            self.failed = false;
        }
    }

    fn capability(&mut self, provider: &str) -> &'static str {
        self.select(provider);
        if provider == "off" {
            return "off";
        }
        if self.failed {
            return "failed";
        }
        let response = self.call_json(&serde_json::json!({ "cmd": "status" }));
        match response.as_ref().and_then(|value| value["capability"].as_str()) {
            Some("guided") if provider == "api" => "guided",
            Some("conversation") if provider == "api" => "conversation",
            _ => "missing",
        }
    }

    fn call_json(&mut self, req: &serde_json::Value) -> Option<serde_json::Value> {
        if self.child.is_none() {
            let script = self.base_dir.join("backend").join("ai_worker.py");
            if !script.exists() {
                return None;
            }
            let py = resolve_python(&self.base_dir);
            let mut cmd = Command::new(py);
            cmd.arg(&script)
                .env("SINGO_PROVIDER", &self.provider)
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .stderr(Stdio::null())
                .creation_flags(0x08000000 | 0x00004000); // CREATE_NO_WINDOW | BELOW_NORMAL_PRIORITY_CLASS
            if !self.api_base_url.is_empty() {
                cmd.env("SINGO_API_URL", &self.api_base_url);
            }
            if !self.api_model.is_empty() {
                cmd.env("SINGO_API_MODEL", &self.api_model);
            }
            if !self.api_key.is_empty() {
                cmd.env("SINGO_API_KEY", &self.api_key);
            }
            if let Ok(mut ch) = cmd.spawn() {
                assign_child_to_job(&ch);
                if let (Some(stdin), Some(stdout)) = (ch.stdin.take(), ch.stdout.take()) {
                    let (tx, rx) = mpsc::channel();
                    std::thread::spawn(move || {
                        let reader = BufReader::new(stdout);
                        for line in reader.lines().map_while(Result::ok) {
                            if !line.trim().is_empty() && tx.send(line).is_err() {
                                break;
                            }
                        }
                    });
                    self.child = Some((ch, stdin, rx));
                } else {
                    kill_process_tree(ch.id());
                    let _ = ch.kill();
                    let _ = ch.wait();
                }
            }
        }
        let (_, stdin, rx) = self.child.as_mut()?;
        let line = format!("{}\n", req.to_string());
        if stdin.write_all(line.as_bytes()).is_err() || stdin.flush().is_err() {
            self.stop();
            return None;
        }
        let Ok(resp) = rx.recv_timeout(std::time::Duration::from_secs(32)) else {
            self.stop();
            return None;
        };
        serde_json::from_str::<serde_json::Value>(resp.trim()).ok()
    }

}

struct AppState {
    base_dir: PathBuf,
    media_dir: PathBuf,
    audio: WinAudio,
    songs: Vec<Song>,
    current_idx: Option<usize>,
    active_line_idx: usize,
    is_loop_sentence: bool,
    loop_mode: String, // "list" | "shuffle" | "single" | "sentence"
    paused_by_hover: bool,
    current_play_recorded: bool,
    play_queue: std::collections::VecDeque<usize>,
    dict: DictionaryStore,
    log: StudyLog,
    settings: AppSettings,
    pending_quiz_resume: bool,
    active_quiz: Option<QuizQuestion>,
    quiz_turn: usize,
    snippet_stop_at_ms: Option<u64>,
    pending_chat_import: singo::PendingImport,
}

#[derive(Clone, Serialize)]
struct PlaybackState {
    song_idx: Option<usize>,
    active_line_idx: usize,
    pos_ms: u64,
    len_ms: u64,
    is_playing: bool,
    is_loop_sentence: bool,
    loop_mode: String,
    volume: u32,
    playback_speed: f32,
    lyrics_visible: bool,
    lyrics_timed: bool,
    lyric_offset_ms: i32,
    lyric_duration_difference_s: Option<u32>,
}

#[derive(Clone, Serialize)]
struct SuggestedAction {
    label: String,
    cmd: String,
}

#[derive(Clone, Serialize)]
struct BotReply {
    reply: String,
    action_song_idx: Option<usize>,
    songs_updated: bool,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    suggested_queries: Vec<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    suggested_actions: Vec<SuggestedAction>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pending_import_id: Option<u64>,
}

impl BotReply {
    fn text(reply: impl Into<String>) -> Self {
        Self {
            reply: reply.into(),
            action_song_idx: None,
            songs_updated: false,
            suggested_queries: Vec::new(),
            suggested_actions: Vec::new(),
            pending_import_id: None,
        }
    }

    fn with_queries(reply: impl Into<String>, suggested_queries: Vec<String>) -> Self {
        Self { suggested_queries, ..Self::text(reply) }
    }

    fn with_actions(reply: impl Into<String>, actions: Vec<(&str, &str)>) -> Self {
        let suggested_actions = actions
            .into_iter()
            .map(|(label, cmd)| SuggestedAction {
                label: label.to_string(),
                cmd: cmd.to_string(),
            })
            .collect();
        Self { suggested_actions, ..Self::text(reply) }
    }
}

impl AppState {
    fn new(base_dir: PathBuf) -> Self {
        let media_dir = base_dir.join("media");
        let data_dir = base_dir.join("backend").join("data");
        let dict = DictionaryStore::load(&data_dir);
        let songs = load_songs(&media_dir, &dict.oxford);
        let log = StudyLog::load(&media_dir);
        let settings = AppSettings::load(&media_dir);
        set_lyrics_visible_flag(
            settings.lyric_dock.is_none() && settings.windows.lyrics_visible_or_default(),
        );
        let mut audio = WinAudio::new(&media_dir);
        for song in songs.iter().take(2) {
            if let Some(path) = song.mp3_path(&media_dir) {
                audio.loudness.prepare(&path, false);
            }
        }
        audio.set_volume(settings.volume);
        audio.set_speed(settings.playback_speed.clamp(0.5, 2.0));
        let mut st = Self {
            base_dir,
            media_dir,
            audio,
            songs,
            current_idx: None,
            active_line_idx: 0,
            is_loop_sentence: settings.loop_mode == "sentence",
            loop_mode: settings.loop_mode.clone(),
            paused_by_hover: false,
            current_play_recorded: false,
            play_queue: std::collections::VecDeque::new(),
            dict,
            log,
            settings,
            pending_quiz_resume: false,
            active_quiz: None,
            quiz_turn: 0,
            snippet_stop_at_ms: None,
            pending_chat_import: singo::PendingImport::default(),
        };
        if !st.songs.is_empty() {
            st.load_song_inner(0, false);
        }
        st
    }

    fn change_loop_mode(&mut self, mode: &str) {
        self.is_loop_sentence = mode == "sentence";
        if self.loop_mode != mode {
            self.loop_mode = mode.into();
            self.settings.loop_mode = mode.into();
            self.settings.save(&self.media_dir);
        }
    }

    fn load_song_inner(&mut self, idx: usize, auto_play: bool) {
        if idx >= self.songs.len() {
            return;
        }
        let mp3 = self.songs[idx].mp3_path(&self.media_dir);
        self.current_idx = Some(idx);
        self.active_line_idx = 0;
        self.paused_by_hover = false;
        self.snippet_stop_at_ms = None;
        self.current_play_recorded = false;
        if let Some(p) = mp3 {
            if self.audio.load(&p) && auto_play {
                self.audio.play(None);
                self.record_current_play();
            }
        } else {
            self.audio.close();
        }
    }

    fn record_current_play(&mut self) {
        if self.audio.is_playing && !self.current_play_recorded {
            if let Some(song) = self.current_idx.and_then(|index| self.songs.get(index)) {
                self.log.record_play(&self.media_dir, &song.id);
                self.current_play_recorded = true;
            }
        }
    }

    fn sync_playback(&mut self) -> Option<QuizQuestion> {
        if !self.audio.is_playing {
            return None;
        }
        self.audio.sync_clock_from_mci();
        let pos_ms = self.audio.position_ms();
        if let Some(stop_ms) = self.snippet_stop_at_ms {
            if !self.audio.in_seek_grace(250) && pos_ms >= stop_ms {
                self.snippet_stop_at_ms = None;
                self.audio.pause();
                return None;
            }
        }
        let near_end = self.audio.length_ms == 0 || pos_ms + 1500 >= self.audio.length_ms;
        let stopped = near_end && self.audio.is_stopped();
        if !self.audio.in_seek_grace(320) {
            if let Some(song) = self.current_song().filter(|song| song.has_timed_lyrics()) {
                let lines = &song.analysis.lines;
                let offset_ms = self.lyric_offset(song);
                let next_line_idx = line_at_position(lines, pos_ms, offset_ms);
                if self.is_loop_sentence {
                    if let Some(line) = lines.get(self.active_line_idx) {
                        let start = lyric_time_ms(line.time, offset_ms);
                        let end = lines[self.active_line_idx + 1..].iter()
                            .map(|next| lyric_time_ms(next.time, offset_ms)).find(|next| *next > start)
                            .unwrap_or(self.audio.length_ms).min(self.audio.length_ms);
                        if start < end && (stopped || pos_ms >= end) && self.audio.seek_ms(start) {
                            return None;
                        }
                    }
                }
                self.active_line_idx = next_line_idx;
            }
        }

        if stopped {
            if self.settings.quiz_enabled && self.settings.lyric_dock.is_none() {
                if let Some(q) = self.quiz_question() {
                    if !self.songs.is_empty() {
                        let next = self.current_idx.map(|i| (i + 1) % self.songs.len()).unwrap_or(0);
                        self.load_song_inner(next, false);
                        self.pending_quiz_resume = true;
                        return Some(q);
                    }
                }
            }
            self.next_song_inner();
        }
        None
    }

    fn current_song(&self) -> Option<&Song> {
        self.current_idx.and_then(|idx| self.songs.get(idx))
    }

    fn lyric_offset(&self, song: &Song) -> i32 {
        self.settings.lyric_offsets_ms.get(&song.id).copied().unwrap_or(0).clamp(-30_000, 30_000)
    }

    fn select_lyric_line(&mut self, index: usize, resume: bool) {
        let Some(song) = self.current_song() else { return };
        let Some(line) = song.analysis.lines.get(index) else { return };
        let time = song.has_timed_lyrics().then(|| lyric_time_ms(line.time, self.lyric_offset(song)));
        self.active_line_idx = index;
        if let Some(ms) = time {
            self.audio.seek_ms(ms);
            if resume && !self.audio.is_playing {
                self.audio.resume();
            }
        }
    }

    fn quiz_question(&mut self) -> Option<QuizQuestion> {
        if self.active_quiz.is_none() {
            self.active_quiz = generate_quiz_with_songs(
                &self.log,
                &self.dict,
                &self.songs,
                &self.media_dir,
                &self.settings.lyric_offsets_ms,
                self.quiz_turn,
            );
            if self.active_quiz.is_some() {
                self.quiz_turn = self.quiz_turn.wrapping_add(1);
            }
        }
        self.active_quiz.clone()
    }

    fn next_song_inner(&mut self) {
        if self.songs.is_empty() {
            return;
        }
        while let Some(queued) = self.play_queue.pop_front() {
            if queued < self.songs.len() {
                self.load_song_inner(queued, true);
                return;
            }
        }
        let next = match self.loop_mode.as_str() {
            "single" => self.current_idx.unwrap_or(0),
            "shuffle" if self.songs.len() > 1 => {
                let cur = self.current_idx.unwrap_or(0);
                let step = (std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .map(|d| d.subsec_nanos() as usize)
                    .unwrap_or(1)
                    % (self.songs.len() - 1))
                    + 1;
                (cur + step) % self.songs.len()
            }
            _ => self.current_idx.map(|i| (i + 1) % self.songs.len()).unwrap_or(0),
        };
        self.load_song_inner(next, true);
    }

    fn prev_song_inner(&mut self) {
        if self.songs.is_empty() {
            return;
        }
        let prev = match self.loop_mode.as_str() {
            "single" => self.current_idx.unwrap_or(0),
            _ => self
                .current_idx
                .map(|i| (i + self.songs.len() - 1) % self.songs.len())
                .unwrap_or(0),
        };
        self.load_song_inner(prev, true);
    }

    fn snapshot(&self, lyrics_visible: bool) -> PlaybackState {
        let song = self.current_song();
        let lyrics_timed = song.is_some_and(Song::has_timed_lyrics);
        let duration_difference = song.filter(|_| lyrics_timed && self.audio.length_ms > 0)
            .and_then(|song| song.duration).filter(|duration| *duration > 0.0)
            .map(|duration| (duration - self.audio.length_ms as f64 / 1000.0).abs().round() as u32)
            .filter(|difference| *difference >= 5);
        PlaybackState {
            song_idx: self.current_idx,
            active_line_idx: self.active_line_idx,
            pos_ms: self.audio.position_ms(),
            len_ms: self.audio.length_ms,
            is_playing: self.audio.is_playing,
            is_loop_sentence: self.is_loop_sentence,
            loop_mode: self.loop_mode.clone(),
            volume: self.audio.volume,
            playback_speed: self.audio.speed,
            lyrics_visible,
            lyrics_timed,
            lyric_offset_ms: song.map_or(0, |song| self.lyric_offset(song)),
            lyric_duration_difference_s: duration_difference,
        }
    }
}

fn lyric_time_ms(seconds: f64, offset_ms: i32) -> u64 {
    (seconds * 1000.0 + f64::from(offset_ms)).round().max(0.0) as u64
}

fn line_at_position(lines: &[data::LyricLine], pos_ms: u64, offset_ms: i32) -> usize {
    lines.partition_point(|line| lyric_time_ms(line.time, offset_ms) <= pos_ms).saturating_sub(1)
}

fn is_lyrics_visible(_app: &tauri::AppHandle) -> bool {
    LYRICS_VISIBLE.load(Ordering::Relaxed)
}

fn finish_splash_inner(app: &tauri::AppHandle) {
    static DONE: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
    if DONE.swap(true, std::sync::atomic::Ordering::SeqCst) {
        return;
    }
    if let Some(splash) = app.get_webview_window("splash") {
        let _ = splash.close();
    }
    let edge = app
        .state::<Mutex<AppState>>()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .settings
        .lyric_dock;
    if let Some(edge) = edge {
        lyric_dock::startup(app, edge);
    } else {
        window_preferences::show_saved_windows(app);
    }
}

#[tauri::command]
fn finish_splash(app: tauri::AppHandle) {
    finish_splash_inner(&app);
}

#[tauri::command]
async fn get_songs(app: tauri::AppHandle) -> Vec<Song> {
    tauri::async_runtime::spawn_blocking(move || {
        let state = app.state::<Mutex<AppState>>();
        let (mut songs, study_level, log) = {
            let st = state.lock().unwrap_or_else(|e| e.into_inner());
            (st.songs.clone(), st.settings.study_level.clone(), st.log.clone())
        };
        for song in &mut songs {
            let analysis = &mut song.analysis;
            analysis.vocabulary.explanation = analysis.vocabulary_report(&study_level, &log);
            for word in analysis.lines.iter_mut().flat_map(|line| &mut line.tokens) {
                word.vocabulary_focus = word.focus_for(&study_level, analysis.vocabulary.level);
                word.vocabulary_review = word.needs_review(&log);
            }
        }
        songs
    })
    .await
    .unwrap_or_default()
}

#[tauri::command]
async fn get_song_lines(state: State<'_, Mutex<AppState>>, song_idx: usize) -> Result<Vec<data::LyricLine>, String> {
    let st = state.lock().unwrap_or_else(|e| e.into_inner());
    Ok(st.songs.get(song_idx).map(|s| s.analysis.lines.clone()).unwrap_or_default())
}

#[tauri::command]
async fn get_state(app: tauri::AppHandle, state: State<'_, Mutex<AppState>>) -> Result<PlaybackState, String> {
    let (quiz, snap) = {
        let mut st = state.lock().unwrap_or_else(|e| e.into_inner());
        let q = st.sync_playback();
        let s = st.snapshot(is_lyrics_visible(&app));
        (q, s)
    };
    if let Some(q) = quiz {
        let _ = app.emit("show-quiz", q);
    }
    Ok(snap)
}

#[derive(Clone, Serialize)]
struct DockPlayback {
    edge: lyric_dock::Edge,
    is_playing: bool,
    song_idx: Option<usize>,
    song_title: String,
    grammar_focus: String,
    line_idx: usize,
    text: String,
    prev_text: String,
    next_text: String,
    tokens: Vec<data::Token>,
    pos_ms: u64,
    len_ms: u64,
    line_start_ms: u64,
    line_end_ms: u64,
    loop_mode: String,
    playback_speed: f32,
    volume: u32,
    lyric_offset_ms: i32,
}

#[tauri::command]
async fn get_lyric_dock_state(state: State<'_, Mutex<AppState>>) -> Result<Option<DockPlayback>, String> {
    let mut st = state.lock().unwrap_or_else(|e| e.into_inner());
    let Some(edge) = st.settings.lyric_dock else {
        return Ok(None);
    };
    st.sync_playback();
    let (song_title, grammar_focus, text, prev_text, next_text, tokens, line_start_ms, line_end_ms) =
        if let Some(song) = st.current_song() {
            let offset_ms = st.lyric_offset(song);
            let lines = &song.analysis.lines;
            let cur = lines.get(st.active_line_idx);
            let txt = cur
                .map(|l| l.raw_text.as_str())
                .filter(|t| !t.trim().is_empty())
                .unwrap_or(&song.title)
                .to_owned();
            let prev = st
                .active_line_idx
                .checked_sub(1)
                .and_then(|i| lines.get(i))
                .map(|l| l.raw_text.clone())
                .unwrap_or_default();
            let next = lines
                .get(st.active_line_idx + 1)
                .map(|l| l.raw_text.clone())
                .unwrap_or_default();
            let toks = cur.map(|l| l.tokens.clone()).unwrap_or_default();
            let start_ms = cur.map(|l| lyric_time_ms(l.time, offset_ms)).unwrap_or(0);
            let end_ms = lines
                .get(st.active_line_idx + 1)
                .map(|l| lyric_time_ms(l.time, offset_ms))
                .unwrap_or(start_ms + 5000);
            (
                song.title.clone(),
                song.grammar_focus.clone(),
                txt,
                prev,
                next,
                toks,
                start_ms,
                end_ms,
            )
        } else {
            (
                "SingLingo".into(),
                String::new(),
                "请在浮窗或点击 Singo 搜歌开始学习".into(),
                String::new(),
                String::new(),
                Vec::new(),
                0,
                5000,
            )
        };
    Ok(Some(DockPlayback {
        edge,
        is_playing: st.audio.is_playing,
        song_idx: st.current_idx,
        song_title,
        grammar_focus,
        line_idx: st.active_line_idx,
        text,
        prev_text,
        next_text,
        tokens,
        pos_ms: st.audio.position_ms(),
        len_ms: st.audio.length_ms,
        line_start_ms,
        line_end_ms,
        loop_mode: st.loop_mode.clone(),
        playback_speed: st.audio.speed,
        volume: st.audio.volume,
        lyric_offset_ms: st.current_song().map_or(0, |song| st.lyric_offset(song)),
    }))
}

#[tauri::command]
fn set_lyric_dock(app: tauri::AppHandle, edge: Option<lyric_dock::Edge>) -> Result<(), String> {
    lyric_dock::set_mode(&app, edge)?;
    if edge.is_none() {
        window_preferences::set_visible(&app, "lyrics", true);
        let _ = app.emit("switch-card-tab", "lyrics");
    }
    Ok(())
}

#[tauri::command]
fn move_lyric_dock_to_cursor(app: tauri::AppHandle, x: i32, y: i32) -> Result<(), String> {
    lyric_dock::move_to_point(&app, x, y, true)
}

#[tauri::command]
fn cycle_lyric_dock_screen(app: tauri::AppHandle) -> Result<(), String> {
    lyric_dock::cycle_screen(&app)
}

#[tauri::command]
fn start_lyric_dock_drag(app: tauri::AppHandle, grab_x: Option<f64>) -> Result<(), String> {
    lyric_dock::start_interactive_drag(&app, grab_x.unwrap_or(18.0))
}

#[tauri::command]
fn get_monitor_count(app: tauri::AppHandle) -> usize {
    app.available_monitors().map(|m| m.len()).unwrap_or(1)
}

fn ai_mode_label(ai_mode: &str) -> &'static str {
    match ai_mode {
        "api" => "在线大模型 API",
        _ => "轻量伴学",
    }
}

fn precache_song_sync(app: &tauri::AppHandle, song_idx: usize) {
    let (base_dir, song_id, lines, ai_mode, profile) = {
        let state = app.state::<Mutex<AppState>>();
        let st = state.lock().unwrap_or_else(|e| e.into_inner());
        let Some(song) = st.songs.get(song_idx) else {
            return;
        };
        (
            st.base_dir.clone(),
            song.id.clone(),
            song.analysis.lines.clone(),
            st.settings.ai_mode.clone(),
            st.settings.user_profile.clone(),
        )
    };
    if ai_mode == "off" || lines.is_empty() {
        return;
    }
    let mut updated_any = false;
    for idx in 0..lines.len() {
        {
            let state = app.state::<Mutex<AppState>>();
            let st = state.lock().unwrap_or_else(|e| e.into_inner());
            let still_exists = st.songs.iter().any(|s| s.id == song_id);
            if !still_exists || st.settings.ai_mode == "off" {
                return;
            }
        }
        let curr = lines[idx].raw_text.trim();
        if curr.is_empty() {
            continue;
        }
        let cache_key = format!("sent|{}|{}", song_id, idx);
        if read_ai_cache(&base_dir, &cache_key).is_some() {
            continue;
        }
        let prev = idx.checked_sub(1).and_then(|i| lines.get(i)).map(|l| l.raw_text.as_str()).unwrap_or("");
        let next = lines.get(idx + 1).map(|l| l.raw_text.as_str()).unwrap_or("");
        let req = serde_json::json!({
            "cmd": "sentence",
            "prev": prev,
            "curr": curr,
            "next": next,
            "profile": profile,
        });
        let reply_opt = {
            while INTERACTIVE_AI_WAITERS.load(Ordering::SeqCst) > 0 {
                std::thread::sleep(std::time::Duration::from_millis(150));
            }
            let ai = app.state::<Mutex<AiWorkerState>>();
            let mut aist = ai.lock().unwrap_or_else(|e| e.into_inner());
            aist.call_json(&req)
                .and_then(|r| r.get("reply").and_then(|v| v.as_str()).map(|s| s.trim().to_string()))
        };
        if let Some(reply) = reply_opt {
            if !reply.is_empty() {
                write_ai_cache(&base_dir, cache_key, reply);
                updated_any = true;
                if idx % 5 == 0 {
                    let _ = app.emit("library-updated", ());
                }
            }
        }
        std::thread::sleep(std::time::Duration::from_millis(350));
    }
    if updated_any {
        write_ai_cache(
            &base_dir,
            format!("meta|{}|tag", song_id),
            ai_mode_label(&ai_mode).to_string(),
        );
        let _ = app.emit("library-updated", ());
    }
}

fn spawn_song_precache(app: tauri::AppHandle, song_idx: usize) {
    std::thread::spawn(move || {
        std::thread::sleep(std::time::Duration::from_millis(400));
        precache_song_sync(&app, song_idx);
    });
}

#[tauri::command]
async fn load_song(
    app: tauri::AppHandle,
    idx: usize,
    auto_play: Option<bool>,
) -> Result<PlaybackState, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let state = app.state::<Mutex<AppState>>();
        let snap = {
            let mut st = state.lock().unwrap_or_else(|e| e.into_inner());
            st.load_song_inner(idx, auto_play.unwrap_or(true));
            st.snapshot(is_lyrics_visible(&app))
        };
        let _ = app.emit("state-changed", snap.clone());
        Ok(snap)
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
async fn toggle_play(app: tauri::AppHandle) -> Result<PlaybackState, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let state = app.state::<Mutex<AppState>>();
        let snap = {
            let mut st = state.lock().unwrap_or_else(|e| e.into_inner());
            st.paused_by_hover = false;
            if st.current_idx.is_none() && !st.songs.is_empty() {
                st.load_song_inner(0, true);
            } else if st.audio.is_playing {
                st.audio.pause();
            } else if st.audio.length_ms > 0 {
                st.audio.resume();
                st.record_current_play();
            } else if let Some(i) = st.current_idx {
                st.load_song_inner(i, true);
            }
            st.snapshot(is_lyrics_visible(&app))
        };
        let _ = app.emit("state-changed", snap.clone());
        Ok(snap)
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
async fn pause_for_hover(state: State<'_, Mutex<AppState>>) -> Result<bool, String> {
    let mut st = state.lock().unwrap_or_else(|e| e.into_inner());
    if st.audio.is_playing {
        st.audio.pause();
        st.paused_by_hover = true;
        return Ok(true);
    }
    Ok(false)
}

#[tauri::command]
async fn resume_from_hover(state: State<'_, Mutex<AppState>>) -> Result<(), String> {
    if DOCK_TIP_HOVERED.load(std::sync::atomic::Ordering::SeqCst) {
        return Ok(());
    }
    let mut st = state.lock().unwrap_or_else(|e| e.into_inner());
    if st.paused_by_hover {
        st.paused_by_hover = false;
        if !st.audio.is_playing {
            st.audio.resume();
        }
    }
    Ok(())
}

#[tauri::command]
async fn seek_ms(app: tauri::AppHandle, ms: u64, auto_play: Option<bool>) -> Result<PlaybackState, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let state = app.state::<Mutex<AppState>>();
        let snap = {
            let mut st = state.lock().unwrap_or_else(|e| e.into_inner());
            if auto_play.unwrap_or(false) && !st.audio.is_playing {
                st.audio.seek_and_play(ms);
                st.record_current_play();
            } else {
                st.audio.seek_ms(ms);
            }
            if let Some(song) = st.current_song().filter(|song| song.has_timed_lyrics()) {
                st.active_line_idx = line_at_position(&song.analysis.lines, ms, st.lyric_offset(song));
            }
            st.snapshot(is_lyrics_visible(&app))
        };
        let _ = app.emit("state-changed", snap.clone());
        Ok(snap)
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
async fn seek_line(app: tauri::AppHandle, line_idx: usize) -> Result<PlaybackState, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let state = app.state::<Mutex<AppState>>();
        let snap = {
            let mut st = state.lock().unwrap_or_else(|e| e.into_inner());
            st.select_lyric_line(line_idx, true);
            st.snapshot(is_lyrics_visible(&app))
        };
        let _ = app.emit("state-changed", snap.clone());
        Ok(snap)
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
async fn prev_line(app: tauri::AppHandle) -> Result<PlaybackState, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let state = app.state::<Mutex<AppState>>();
        let snap = {
            let mut st = state.lock().unwrap_or_else(|e| e.into_inner());
            let target = st.active_line_idx.saturating_sub(1);
            st.select_lyric_line(target, false);
            st.snapshot(is_lyrics_visible(&app))
        };
        let _ = app.emit("state-changed", snap.clone());
        Ok(snap)
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
async fn next_line(app: tauri::AppHandle) -> Result<PlaybackState, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let state = app.state::<Mutex<AppState>>();
        let snap = {
            let mut st = state.lock().unwrap_or_else(|e| e.into_inner());
            let target = st.active_line_idx + 1;
            st.select_lyric_line(target, false);
            st.snapshot(is_lyrics_visible(&app))
        };
        let _ = app.emit("state-changed", snap.clone());
        Ok(snap)
    })
    .await
    .map_err(|e| e.to_string())?
}

fn detect_leading_silence_ms(mp3_path: &Path, noise_db: i32) -> Option<i32> {
    let af = format!("silencedetect=noise={noise_db}dB:d=0.35");
    let mut cmd = Command::new("ffmpeg");
    cmd.args([
        "-hide_banner",
        "-i",
        &mp3_path.to_string_lossy(),
        "-t",
        "20",
        "-af",
        &af,
        "-f",
        "null",
        "-",
    ]);
    let out = run_command_with_timeout(cmd, std::time::Duration::from_secs(10), None).ok()?;
    let stderr = String::from_utf8_lossy(&out.stderr);
    for line in stderr.lines() {
        if let Some(rest) = line.split("silence_end:").nth(1) {
            if let Some(num) = rest.trim().split_whitespace().next() {
                if let Ok(sec) = num.parse::<f64>() {
                    return Some((sec * 1000.0).round() as i32);
                }
            }
        }
    }
    None
}

fn is_non_sung_lyric_line(text: &str) -> bool {
    let low = text.trim().to_lowercase();
    low.is_empty()
        || low.contains('♪')
        || low.starts_with("作词")
        || low.starts_with("作曲")
        || low.starts_with("编曲")
        || low.starts_with("lyrics by")
        || low.starts_with("music by")
        || low.starts_with("produced by")
}

fn run_media_align_sync(
    app: &tauri::AppHandle,
    song_id: &str,
    mode: &str,
) -> Result<String, String> {
    let (base_dir, api_url, api_model, api_key) = {
        let state = app.state::<Mutex<AppState>>();
        let st = state.lock().unwrap_or_else(|e| e.into_inner());
        (
            st.base_dir.clone(),
            st.settings.api_base_url.clone(),
            st.settings.api_model.clone(),
            st.settings.api_key.clone(),
        )
    };
    let script = base_dir.join("backend").join("media_align.py");
    if !script.is_file() {
        return Err("未找到 backend/media_align.py".to_string());
    }
    let py = resolve_python(&base_dir);
    let mut cmd = Command::new(py);
    cmd.arg(&script)
        .arg("--song-id")
        .arg(song_id)
        .arg("--mode")
        .arg(mode);
    if !api_url.is_empty() {
        cmd.env("SINGO_API_URL", &api_url);
    }
    if !api_model.is_empty() {
        cmd.env("SINGO_API_MODEL", &api_model);
    }
    if !api_key.is_empty() {
        cmd.env("SINGO_API_KEY", &api_key);
    }
    let out = run_command_with_timeout(
        cmd,
        std::time::Duration::from_secs(150),
        Some(&ACTIVE_ALIGN_PID),
    )
    .map_err(|e| format!("听音对齐未能完成：{e}"))?;
    let stdout = String::from_utf8_lossy(&out.stdout).trim().to_string();
    let parsed = serde_json::from_str::<serde_json::Value>(&stdout)
        .map_err(|_| format!("听音对齐返回无效结果：{}", stdout.chars().take(160).collect::<String>()))?;
    if parsed["ok"] != true {
        let err = parsed["error"].as_str().unwrap_or("听音对齐失败");
        return Err(err.to_string());
    }

    let library_changed = parsed["library_changed"].as_bool().unwrap_or(false);
    let offset_opt = parsed["offset_ms"].as_i64().map(|v| v.clamp(-30_000, 30_000) as i32);
    let message = parsed["message"].as_str().unwrap_or("对齐完成。").to_string();

    let state = app.state::<Mutex<AppState>>();
    let mut st = state.lock().unwrap_or_else(|e| e.into_inner());
    let was_playing = st.audio.is_playing;
    let pos_ms = st.audio.position_ms();
    if library_changed {
        let current_id = st.current_song().map(|s| s.id.clone());
        st.songs = load_songs(&st.media_dir, &st.dict.oxford);
        st.current_idx = current_id.and_then(|id| st.songs.iter().position(|s| s.id == id));
        if st.current_song().is_some_and(|s| s.id == song_id) {
            if let Some(idx) = st.current_idx {
                st.load_song_inner(idx, was_playing);
                if pos_ms > 0 {
                    st.audio.seek_ms(pos_ms);
                }
            }
        }
    }
    if let Some(offset_ms) = offset_opt {
        let mut settings = st.settings.clone();
        if offset_ms == 0 {
            settings.lyric_offsets_ms.remove(song_id);
        } else {
            settings.lyric_offsets_ms.insert(song_id.to_string(), offset_ms);
        }
        settings.try_save(&st.media_dir)?;
        st.settings = settings;
        if let Some(song) = st.current_song().filter(|s| s.id == song_id).cloned() {
            st.active_line_idx = line_at_position(&song.analysis.lines, st.audio.position_ms(), offset_ms);
        }
    }
    let snap = st.snapshot(is_lyrics_visible(app));
    drop(st);
    if library_changed {
        let _ = app.emit("songs-updated", ());
        let _ = app.emit("library-updated", ());
    }
    let _ = app.emit("state-changed", snap);
    Ok(message)
}

fn run_repair_audio_sync(
    app: &tauri::AppHandle,
    song_id: Option<&str>,
    all_missing: bool,
) -> Result<String, String> {
    let (base_dir, api_url, api_model, api_key) = {
        let state = app.state::<Mutex<AppState>>();
        let st = state.lock().unwrap_or_else(|e| e.into_inner());
        (
            st.base_dir.clone(),
            st.settings.api_base_url.clone(),
            st.settings.api_model.clone(),
            st.settings.api_key.clone(),
        )
    };
    let script = base_dir.join("backend").join("media_align.py");
    if !script.is_file() {
        return Err("未找到 backend/media_align.py".to_string());
    }
    let py = resolve_python(&base_dir);
    let mut cmd = Command::new(py);
    cmd.arg(&script).arg("--mode").arg("repair_missing");
    if let Some(id) = song_id {
        cmd.arg("--song-id").arg(id);
    }
    if all_missing || song_id.is_none() {
        cmd.arg("--all-missing");
    }
    if !api_url.is_empty() {
        cmd.env("SINGO_API_URL", &api_url);
    }
    if !api_model.is_empty() {
        cmd.env("SINGO_API_MODEL", &api_model);
    }
    if !api_key.is_empty() {
        cmd.env("SINGO_API_KEY", &api_key);
    }
    let out = run_command_with_timeout(
        cmd,
        std::time::Duration::from_secs(150),
        Some(&ACTIVE_ALIGN_PID),
    )
    .map_err(|e| format!("音频补齐未能完成：{e}"))?;
    let stdout = String::from_utf8_lossy(&out.stdout).trim().to_string();
    let parsed = serde_json::from_str::<serde_json::Value>(&stdout)
        .map_err(|_| format!("音频补齐返回无效结果：{}", stdout.chars().take(160).collect::<String>()))?;
    let library_changed = parsed["library_changed"].as_bool().unwrap_or(false);
    if parsed["ok"] != true && !library_changed {
        let err = parsed["error"].as_str().unwrap_or("补齐本地音频失败");
        return Err(err.to_string());
    }
    let message = parsed["message"]
        .as_str()
        .filter(|s| !s.trim().is_empty())
        .unwrap_or("音频检查与补齐已完成。")
        .to_string();

    if library_changed {
        let state = app.state::<Mutex<AppState>>();
        let mut st = state.lock().unwrap_or_else(|e| e.into_inner());
        let current_id = st.current_song().map(|s| s.id.clone());
        st.songs = load_songs(&st.media_dir, &st.dict.oxford);
        st.current_idx = current_id.and_then(|id| st.songs.iter().position(|s| s.id == id));
        if let Some(idx) = st.current_idx {
            if !st.audio.is_playing {
                st.load_song_inner(idx, false);
            }
        }
        let snap = st.snapshot(is_lyrics_visible(app));
        drop(st);
        let _ = app.emit("songs-updated", ());
        let _ = app.emit("library-updated", ());
        let _ = app.emit("state-changed", snap);
    }
    Ok(message)
}

#[tauri::command]
async fn auto_sync_lyric_timing(app: tauri::AppHandle, song_id: Option<String>) -> Result<String, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let state = app.state::<Mutex<AppState>>();
        let (target_id, ai_mode, mp3_path, first_lyric_ms, last_lyric_ms, lrc_dur_ms, audio_dur_ms, title) = {
            let st = state.lock().unwrap_or_else(|e| e.into_inner());
            let song = match &song_id {
                Some(id) => st.songs.iter().find(|s| &s.id == id),
                None => st.current_song(),
            }
            .ok_or_else(|| "当前没有可校准的歌曲。".to_string())?;
            let mp3 = song
                .mp3_path(&st.media_dir)
                .ok_or_else(|| "未找到该歌曲的本地音频文件。".to_string())?;
            let first_ms = song
                .analysis
                .lines
                .iter()
                .find(|l| !is_non_sung_lyric_line(&l.raw_text))
                .or_else(|| song.analysis.lines.first())
                .map(|l| (l.time * 1000.0).round() as i32)
                .unwrap_or(0);
            let last_ms = song
                .analysis
                .lines
                .last()
                .map(|l| (l.time * 1000.0).round() as i32)
                .unwrap_or(0);
            let lrc_dur = song.duration.map(|d| (d * 1000.0).round() as i32).unwrap_or(0);
            let audio_dur = st.audio.length_ms as i32;
            (song.id.clone(), st.settings.ai_mode.clone(), mp3, first_ms, last_ms, lrc_dur, audio_dur, song.title.clone())
        };
        if ai_mode == "api" {
            if let Ok(msg) = run_media_align_sync(&app, &target_id, "smart") {
                return Ok(msg);
            }
        }
        let silence_36 = detect_leading_silence_ms(&mp3_path, -36).unwrap_or(0);
        let silence_28 = if silence_36 <= 500 && audio_dur_ms > lrc_dur_ms + 1200 {
            detect_leading_silence_ms(&mp3_path, -28).unwrap_or(0)
        } else {
            0
        };
        let silence_end_ms = silence_36.max(silence_28);
        let mut offset = if silence_end_ms > 500 && first_lyric_ms < silence_end_ms {
            silence_end_ms - first_lyric_ms
        } else if lrc_dur_ms > 0 && audio_dur_ms > lrc_dur_ms + 1500 && audio_dur_ms <= lrc_dur_ms + 15_000 {
            let diff = audio_dur_ms - lrc_dur_ms;
            if last_lyric_ms + diff <= audio_dur_ms {
                diff
            } else {
                0
            }
        } else {
            0
        };
        offset = offset.clamp(-15_000, 15_000);
        if offset == 0 {
            return Ok(format!("《{}》音频与歌词时间轴已对齐（无需偏移）。", title));
        }
        let mut st = state.lock().unwrap_or_else(|e| e.into_inner());
        let mut settings = st.settings.clone();
        settings.lyric_offsets_ms.insert(target_id, offset);
        settings.try_save(&st.media_dir)?;
        st.settings = settings;
        let snap = st.snapshot(is_lyrics_visible(&app));
        drop(st);
        let _ = app.emit("state-changed", snap);
        Ok(format!(
            "已自动将《{}》歌词延后 {:.2} 秒以对齐音频前奏。",
            title,
            offset as f64 / 1000.0
        ))
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
async fn adjust_lyric_timing(
    app: tauri::AppHandle,
    state: State<'_, Mutex<AppState>>,
    song_id: String,
    step_ms: i32,
) -> Result<PlaybackState, String> {
    if !matches!(step_ms, -500 | -250 | 0 | 250 | 500) {
        return Err("Invalid timing step".into());
    }
    let (settings, media_dir, snap) = {
        let mut st = state.lock().unwrap_or_else(|error| error.into_inner());
        let song = st
            .current_song()
            .filter(|song| song.id == song_id && song.has_timed_lyrics())
            .ok_or("Current song changed or has no timing")?;
        let offset = if step_ms == 0 {
            0
        } else {
            (st.lyric_offset(song) + step_ms).clamp(-30_000, 30_000)
        };
        let line = line_at_position(&song.analysis.lines, st.audio.position_ms(), offset);
        let mut settings = st.settings.clone();
        if offset == 0 {
            settings.lyric_offsets_ms.remove(&song_id);
        } else {
            settings.lyric_offsets_ms.insert(song_id, offset);
        }
        st.settings = settings.clone();
        st.active_line_idx = line;
        (settings, st.media_dir.clone(), st.snapshot(is_lyrics_visible(&app)))
    };
    settings.try_save(&media_dir)?;
    let _ = app.emit("state-changed", snap.clone());
    Ok(snap)
}

#[tauri::command]
async fn shift_lyric_offset(
    app: tauri::AppHandle,
    state: State<'_, Mutex<AppState>>,
    step_ms: i32,
) -> Result<PlaybackState, String> {
    let song_id = {
        let st = state.lock().unwrap_or_else(|e| e.into_inner());
        st.current_song()
            .filter(|s| s.has_timed_lyrics())
            .map(|s| s.id.clone())
            .ok_or("当前歌曲没有时间轴歌词")?
    };
    adjust_lyric_timing(app, state, song_id, step_ms).await
}

#[tauri::command]
async fn prev_song(app: tauri::AppHandle) -> Result<PlaybackState, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let state = app.state::<Mutex<AppState>>();
        let snap = {
            let mut st = state.lock().unwrap_or_else(|e| e.into_inner());
            st.prev_song_inner();
            st.snapshot(is_lyrics_visible(&app))
        };
        let _ = app.emit("state-changed", snap.clone());
        Ok(snap)
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
async fn next_song(app: tauri::AppHandle) -> Result<PlaybackState, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let state = app.state::<Mutex<AppState>>();
        let snap = {
            let mut st = state.lock().unwrap_or_else(|e| e.into_inner());
            st.next_song_inner();
            st.snapshot(is_lyrics_visible(&app))
        };
        let _ = app.emit("state-changed", snap.clone());
        Ok(snap)
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
async fn set_playback_speed(
    app: tauri::AppHandle,
    state: State<'_, Mutex<AppState>>,
    speed: f32,
) -> Result<PlaybackState, String> {
    let (settings, media_dir, snap) = {
        let mut st = state.lock().unwrap_or_else(|e| e.into_inner());
        let clamped = speed.clamp(0.5, 2.0);
        st.audio.set_speed(clamped);
        st.settings.playback_speed = clamped;
        (
            st.settings.clone(),
            st.media_dir.clone(),
            st.snapshot(is_lyrics_visible(&app)),
        )
    };
    settings.save(&media_dir);
    let _ = app.emit("state-changed", snap.clone());
    Ok(snap)
}

#[tauri::command]
async fn set_volume(state: State<'_, Mutex<AppState>>, vol: u32) -> Result<(), String> {
    let to_save = {
        let mut st = state.lock().unwrap_or_else(|e| e.into_inner());
        let v = vol.min(100);
        st.audio.set_volume(v);
        if st.settings.volume != v {
            st.settings.volume = v;
            Some((st.settings.clone(), st.media_dir.clone()))
        } else {
            None
        }
    };
    if let Some((settings, media_dir)) = to_save {
        settings.save(&media_dir);
    }
    Ok(())
}

#[tauri::command]
async fn set_loop_mode(
    app: tauri::AppHandle,
    state: State<'_, Mutex<AppState>>,
    mode: String,
) -> Result<PlaybackState, String> {
    let snap = {
        let mut st = state.lock().unwrap_or_else(|e| e.into_inner());
        let mode = match mode.as_str() {
            "shuffle" | "single" | "sentence" | "list" => mode.as_str(),
            _ => "list",
        };
        st.change_loop_mode(mode);
        st.snapshot(is_lyrics_visible(&app))
    };
    let _ = app.emit("state-changed", snap.clone());
    Ok(snap)
}

#[tauri::command]
async fn toggle_loop_sentence(
    app: tauri::AppHandle,
    state: State<'_, Mutex<AppState>>,
) -> Result<PlaybackState, String> {
    let snap = {
        let mut st = state.lock().unwrap_or_else(|e| e.into_inner());
        let mode = if st.is_loop_sentence { "list" } else { "sentence" };
        st.change_loop_mode(mode);
        st.snapshot(is_lyrics_visible(&app))
    };
    let _ = app.emit("state-changed", snap.clone());
    Ok(snap)
}

#[tauri::command]
async fn lookup_word(
    app: tauri::AppHandle,
    word: String,
    lemma: String,
    song_title: String,
    line_text: String,
    line_tokens: Vec<String>,
    token_idx: usize,
    tok_kind: String,
    grammar_focus: String,
) -> ContextLookupResult {
    let word_bg = word.clone();
    let lemma_bg = lemma.clone();
    let line_text_bg = line_text.clone();
    let line_tokens_bg = line_tokens.clone();
    let tok_kind_bg = tok_kind.clone();
    let grammar_focus_bg = grammar_focus.clone();
    tauri::async_runtime::spawn_blocking(move || {
        let state = app.state::<Mutex<AppState>>();
        let local_entry = {
            let mut st = state.lock().unwrap_or_else(|e| e.into_inner());
            let media_dir = st.media_dir.clone();
            if let Some(entry) = st.dict.get_local(&word_bg, &lemma_bg) {
                let changed = st.log.record_hover(
                    &media_dir,
                    &word_bg,
                    &lemma_bg,
                    &entry.zh_explain,
                    &entry.phonetic,
                    &song_title,
                );
                if changed {
                    let _ = app.emit("lyrics-profile-updated", ());
                }
                Some(entry)
            } else {
                None
            }
        };

        let entry = if let Some(e) = local_entry {
            e
        } else {
            let (tx, rx) = mpsc::channel();
            {
                let st = state.lock().unwrap_or_else(|e| e.into_inner());
                st.dict.spawn_lookup(word_bg.clone(), lemma_bg.clone(), tx);
            }
            if let Ok((key, e)) = rx.recv_timeout(std::time::Duration::from_secs(4)) {
                let mut st = state.lock().unwrap_or_else(|e| e.into_inner());
                let media_dir = st.media_dir.clone();
                st.dict.insert_and_save(key, e.clone());
                let changed = st.log.record_hover(
                    &media_dir,
                    &word_bg,
                    &lemma_bg,
                    &e.zh_explain,
                    &e.phonetic,
                    &song_title,
                );
                if changed {
                    let _ = app.emit("lyrics-profile-updated", ());
                }
                e
            } else {
                DictEntry {
                    zh_explain: "暂无释义".into(),
                    ..Default::default()
                }
            }
        };

        analyze_hover_context(
            &word_bg,
            &lemma_bg,
            &entry,
            &line_text_bg,
            &line_tokens_bg,
            token_idx,
            &tok_kind_bg,
            &grammar_focus_bg,
        )
    })
    .await
    .unwrap_or_else(|_| {
        analyze_hover_context(
            &word,
            &lemma,
            &DictEntry {
                zh_explain: "暂无释义".into(),
                ..Default::default()
            },
            &line_text,
            &line_tokens,
            token_idx,
            &tok_kind,
            &grammar_focus,
        )
    })
}

#[tauri::command]
async fn singo_capability(app: tauri::AppHandle, retry: bool) -> String {
    tauri::async_runtime::spawn_blocking(move || {
        let mode = app.state::<Mutex<AppState>>().lock().unwrap_or_else(|e| e.into_inner()).settings.ai_mode.clone();
        let _ai_guard = InteractiveAiGuard::acquire();
        let worker = app.state::<Mutex<AiWorkerState>>();
        let mut worker = worker.lock().unwrap_or_else(|e| e.into_inner());
        if retry {
            worker.stop();
            worker.failed = false;
        }
        worker.capability(&mode).to_owned()
    }).await.unwrap_or_else(|_| "failed".into())
}

#[tauri::command]
async fn explain_current_lyric(app: tauri::AppHandle, song_id: String, line_idx: usize, ai_mode: Option<String>) -> BotReply {
    tauri::async_runtime::spawn_blocking(move || {
        let (mode, level, profile, line, notes) = {
            let state = app.state::<Mutex<AppState>>();
            let mut st = state.lock().unwrap_or_else(|e| e.into_inner());
            st.pending_chat_import.clear();
            let selected = st.songs.iter().find(|song| song.id == song_id)
                .and_then(|song| song.analysis.lines.get(line_idx).map(|line| (song, line)));
            let Some((song, line)) = selected.filter(|(_, line)| !line.raw_text.trim().is_empty()) else {
                return BotReply::text("这句歌词目前无法读取。请重新选择歌曲。");
            };
            let level = st.settings.study_level.clone();
            let profile = st.settings.user_profile.clone();
            let notes = explain_line_fast(line, &song.grammar_focus, &level, song.analysis.vocabulary.level);
            (st.settings.ai_mode.clone(), level, profile, line.raw_text.clone(), notes)
        };
        let original = format!("原句：{line}");
        let local = format!("{original}\n\n本地笔记\n{notes}");
        if ai_mode.as_deref() != Some(mode.as_str()) || mode == "off" {
            let hint = if mode == "api" {
                "点击「用 API 讲解当前句」可请求整句翻译。"
            } else {
                "AI 就绪后，点击「讲解当前句」可请求整句翻译。"
            };
            return BotReply::text(format!("{local}\n\n{hint}"));
        }
        let _ai_guard = InteractiveAiGuard::acquire();
        let worker = app.state::<Mutex<AiWorkerState>>();
        let mut worker = worker.lock().unwrap_or_else(|e| e.into_inner());
        if !matches!(worker.capability(&mode), "guided" | "conversation") {
            return BotReply::text(format!("{local}\n\n当前 AI 不可用，未生成整句翻译。"));
        }
        let req = serde_json::json!({ "cmd": "explain", "line": line, "level": level, "profile": profile });
        let response = worker.call_json(&req);
        if let Some(reply) = response.as_ref().filter(|r| r["ok"] == true)
            .and_then(|r| r["reply"].as_str()).filter(|s| !s.trim().is_empty()) {
            return BotReply::text(format!("{original}\n\n{reply}\n\nAI 生成 · 可对照原句核实"));
        }
        if response.is_none() {
            worker.failed = true;
        }
        BotReply::text(format!("{local}\n\n这次 AI 没有给出完整讲解。可以重试这句。"))
    }).await.unwrap_or_else(|_| BotReply::text("歌词讲解暂不可用。"))
}

#[tauri::command]
async fn search_songs(app: tauri::AppHandle, query: String) -> BotReply {
    tauri::async_runtime::spawn_blocking(move || {
        let state = app.state::<Mutex<AppState>>();
        let mut st = state.lock().unwrap_or_else(|e| e.into_inner());
        st.pending_chat_import.clear();
        let base = st.base_dir.clone();
        drop(st);
        verified_search(&base, query.trim())
    }).await.unwrap_or_else(|_| BotReply::text("搜歌暂不可用。"))
}

#[tauri::command]
async fn get_settings(state: State<'_, Mutex<AppState>>) -> Result<AppSettings, String> {
    Ok(state.lock().unwrap_or_else(|e| e.into_inner()).settings.clone())
}

fn apply_windows_autostart(enabled: bool) {
    if let Ok(exe) = std::env::current_exe() {
        let key = r"HKCU\Software\Microsoft\Windows\CurrentVersion\Run";
        if enabled {
            let val = format!("\"{}\"", exe.to_string_lossy());
            let _ = Command::new("reg")
                .args(["add", key, "/v", "SingLingo", "/t", "REG_SZ", "/d", &val, "/f"])
                .creation_flags(0x08000000)
                .output();
        } else {
            let _ = Command::new("reg")
                .args(["delete", key, "/v", "SingLingo", "/f"])
                .creation_flags(0x08000000)
                .output();
        }
    }
}

#[tauri::command]
async fn save_settings(
    app: tauri::AppHandle,
    ai_mode: String,
    quiz_enabled: bool,
    study_level: Option<String>,
    study_style: Option<String>,
    study_ielts: Option<String>,
    user_profile: Option<String>,
    auto_translate_on_startup: Option<bool>,
    dock_font_size: Option<u32>,
    card_font_size: Option<u32>,
    tip_font_size: Option<u32>,
    api_base_url: Option<String>,
    api_model: Option<String>,
    api_key: Option<String>,
    auto_launch: Option<bool>,
) -> AppSettings {
    tauri::async_runtime::spawn_blocking(move || {
        let state = app.state::<Mutex<AppState>>();
        let ai = app.state::<Mutex<AiWorkerState>>();
        let (saved, media_dir, changed, font_changed, level_changed, autostart_change) = {
            let mut st = state.lock().unwrap_or_else(|e| e.into_inner());
            let changed = matches!(ai_mode.as_str(), "off" | "api") && st.settings.ai_mode != ai_mode;
            if changed {
                st.settings.ai_mode = ai_mode;
                st.pending_chat_import.clear();
            }
            st.settings.quiz_enabled = quiz_enabled;
            let mut level_changed = false;
            if let Some(level) = study_level.filter(|level| level.is_empty() || level_rank(level).is_some()) {
                let level = level.to_ascii_uppercase();
                level_changed = st.settings.study_level != level;
                st.settings.study_level = level;
            }
            if let Some(band) = study_ielts.filter(|band| band.is_empty() || valid_ielts(band)) {
                st.settings.study_ielts = band;
            }
            if let Some(style) = study_style.filter(|style| matches!(style.as_str(), "" | "pop" | "folk" | "rock" | "chill")) {
                st.settings.study_style = style;
            }
            if let Some(profile) = user_profile {
                st.settings.user_profile = profile.trim().chars().take(800).collect();
            }
            if let Some(auto_trans) = auto_translate_on_startup {
                st.settings.auto_translate_on_startup = auto_trans;
            }
            if let Some(u) = api_base_url {
                st.settings.api_base_url = u.trim().to_string();
            }
            if let Some(m) = api_model {
                st.settings.api_model = m.trim().to_string();
            }
            if let Some(k) = api_key {
                st.settings.api_key = k.trim().to_string();
            }
            let mut autostart_change = None;
            if let Some(al) = auto_launch {
                if st.settings.auto_launch != al {
                    st.settings.auto_launch = al;
                    autostart_change = Some(al);
                }
            }
            let mut font_changed = false;
            if let Some(sz) = dock_font_size {
                let clamped = sz.clamp(11, 22);
                if st.settings.dock_font_size != clamped {
                    st.settings.dock_font_size = clamped;
                    font_changed = true;
                }
            }
            if let Some(sz) = card_font_size {
                let clamped = sz.clamp(11, 22);
                if st.settings.card_font_size != clamped {
                    st.settings.card_font_size = clamped;
                    font_changed = true;
                }
            }
            if let Some(sz) = tip_font_size {
                let clamped = sz.clamp(11, 22);
                if st.settings.tip_font_size != clamped {
                    st.settings.tip_font_size = clamped;
                    font_changed = true;
                }
            }
            (
                st.settings.clone(),
                st.media_dir.clone(),
                changed,
                font_changed,
                level_changed,
                autostart_change,
            )
        };
        saved.save(&media_dir);
        if let Some(al) = autostart_change {
            apply_windows_autostart(al);
        }
        {
            let mut aist = ai.lock().unwrap_or_else(|e| e.into_inner());
            aist.set_api_config(&saved.api_base_url, &saved.api_model, &saved.api_key);
            if changed {
                aist.select(&saved.ai_mode);
            }
        }
        if font_changed {
            let _ = app.emit("font-size-updated", saved.clone());
        }
        if level_changed {
            let _ = app.emit("lyrics-profile-updated", ());
        }
        saved
    })
    .await
    .unwrap_or_default()
}

#[tauri::command]
async fn save_placement_level(
    app: tauri::AppHandle,
    state: State<'_, Mutex<AppState>>,
    level: String,
) -> Result<(), String> {
    if level_rank(&level).is_none() {
        return Err("Invalid placement level".into());
    }
    let (settings, media_dir) = {
        let mut st = state.lock().unwrap_or_else(|error| error.into_inner());
        let mut settings = st.settings.clone();
        settings.study_level = level.to_ascii_uppercase();
        st.settings = settings.clone();
        (settings, st.media_dir.clone())
    };
    settings.try_save(&media_dir)?;
    let _ = app.emit("lyrics-profile-updated", ());
    Ok(())
}

#[tauri::command]
async fn get_level_advice(state: State<'_, Mutex<AppState>>) -> Result<serde_json::Value, String> {
    let st = state.lock().unwrap_or_else(|e| e.into_inner());
    Ok(serde_json::json!({
        "ielts": ielts_advice(&st.settings.study_ielts),
        "practice": practice_advice(&st.settings.study_level, &st.log, &st.dict),
    }))
}

#[tauri::command]
async fn get_quiz_question(state: State<'_, Mutex<AppState>>) -> Result<Option<QuizQuestion>, String> {
    let mut st = state.lock().unwrap_or_else(|e| e.into_inner());
    if !st.settings.quiz_enabled || st.settings.lyric_dock.is_some() {
        return Ok(None);
    }
    Ok(st.quiz_question())
}

#[tauri::command]
async fn trigger_manual_quiz(state: State<'_, Mutex<AppState>>) -> Result<Option<QuizQuestion>, String> {
    let mut st = state.lock().unwrap_or_else(|e| e.into_inner());
    st.active_quiz = generate_quiz_with_songs(
        &st.log,
        &st.dict,
        &st.songs,
        &st.media_dir,
        &st.settings.lyric_offsets_ms,
        st.quiz_turn,
    );
    if st.active_quiz.is_some() {
        st.quiz_turn = st.quiz_turn.wrapping_add(1);
    }
    Ok(st.active_quiz.clone())
}

#[tauri::command]
async fn play_quiz_snippet(
    app: tauri::AppHandle,
    song_idx: usize,
    start_ms: u64,
    end_ms: u64,
) -> Result<bool, String> {
    let app_for_task = app.clone();
    let (ok, stop_ms, dur_wait_ms, snap) = tauri::async_runtime::spawn_blocking(move || {
        let state = app_for_task.state::<Mutex<AppState>>();
        let mut st = state.lock().unwrap_or_else(|e| e.into_inner());
        if song_idx >= st.songs.len() || st.songs[song_idx].mp3_path(&st.media_dir).is_none() {
            return (false, 0, 0, None);
        }
        let was_pending = st.pending_quiz_resume;
        if st.current_idx != Some(song_idx) {
            st.load_song_inner(song_idx, false);
        }
        st.pending_quiz_resume = was_pending;
        let clamped_stop = end_ms.max(start_ms + 1800);
        st.snippet_stop_at_ms = Some(clamped_stop);
        st.audio.play(Some(start_ms));
        let wait_ms = ((clamped_stop.saturating_sub(start_ms)) as f64 / f64::from(st.audio.speed.max(0.5))).round() as u64;
        (true, clamped_stop, wait_ms.clamp(1200, 12_000), Some(st.snapshot(is_lyrics_visible(&app_for_task))))
    })
    .await
    .map_err(|e| e.to_string())?;

    if let Some(s) = snap {
        let _ = app.emit("state-changed", s);
        let app_bg = app.clone();
        std::thread::spawn(move || {
            std::thread::sleep(std::time::Duration::from_millis(dur_wait_ms + 120));
            let state = app_bg.state::<Mutex<AppState>>();
            let paused_snap = {
                let mut st = state.lock().unwrap_or_else(|e| e.into_inner());
                if st.snippet_stop_at_ms == Some(stop_ms) {
                    st.snippet_stop_at_ms = None;
                    st.audio.pause();
                    Some(st.snapshot(is_lyrics_visible(&app_bg)))
                } else {
                    None
                }
            };
            if let Some(s) = paused_snap {
                let _ = app_bg.emit("state-changed", s);
            }
        });
    }
    Ok(ok)
}

#[tauri::command]
async fn complete_match_quiz(
    app: tauri::AppHandle,
    state: State<'_, Mutex<AppState>>,
    results: Vec<(String, bool)>,
) -> Result<(), String> {
    let updated = {
        let mut st = state.lock().unwrap_or_else(|e| e.into_inner());
        st.active_quiz = None;
        let media = st.media_dir.clone();
        let mut changed = false;
        for (lemma, correct) in results {
            if st.log.record_quiz(&media, &lemma, correct) {
                changed = true;
            }
        }
        changed
    };
    if updated {
        let _ = app.emit("lyrics-profile-updated", ());
    }
    Ok(())
}

#[tauri::command]
async fn show_quiz_window(app: tauri::AppHandle, state: State<'_, Mutex<AppState>>) -> Result<bool, String> {
    let may_show = {
        let st = state.lock().unwrap_or_else(|e| e.into_inner());
        st.settings.lyric_dock.is_none() && st.active_quiz.is_some()
    };
    let shown = may_show && app.get_webview_window("lyrics").is_some_and(|window| window.show().is_ok());
    if shown {
        set_lyrics_visible_flag(true);
    }
    Ok(shown)
}

#[tauri::command]
async fn answer_quiz(app: tauri::AppHandle, state: State<'_, Mutex<AppState>>, choice: usize) -> Result<(), String> {
    let updated = {
        let mut st = state.lock().unwrap_or_else(|e| e.into_inner());
        let Some(q) = st.active_quiz.take() else { return Ok(()) };
        if choice < q.options.len() {
            let media = st.media_dir.clone();
            st.log.record_quiz(&media, &q.lemma, choice == q.correct_idx)
        } else {
            false
        }
    };
    if updated {
        let _ = app.emit("lyrics-profile-updated", ());
    }
    Ok(())
}

pub(crate) fn finish_quiz_sync(app: &tauri::AppHandle, resume_play: bool) {
    let snap = {
        let state = app.state::<Mutex<AppState>>();
        let mut st = state.lock().unwrap_or_else(|e| e.into_inner());
        st.active_quiz = None;
        if st.pending_quiz_resume {
            st.pending_quiz_resume = false;
            if resume_play && !st.audio.is_playing {
                st.audio.play(None);
            }
            Some(st.snapshot(is_lyrics_visible(app)))
        } else {
            None
        }
    };
    if let Some(s) = snap {
        let _ = app.emit("state-changed", s);
    }
}

#[tauri::command]
async fn finish_quiz(app: tauri::AppHandle, resume_play: bool) -> Result<(), String> {
    tauri::async_runtime::spawn_blocking(move || {
        finish_quiz_sync(&app, resume_play);
    })
    .await
    .map_err(|e| e.to_string())
}

#[derive(Clone, Serialize)]
struct OnboardReply {
    message: String,
    suggested_queries: Vec<String>,
}

#[tauri::command]
async fn onboard_recommend(
    app: tauri::AppHandle,
    state: State<'_, Mutex<AppState>>,
    level: String,
    style: String,
) -> Result<OnboardReply, String> {
    let (settings, media_dir, result) = {
        let mut st = state.lock().unwrap_or_else(|error| error.into_inner());
        st.settings.study_level = if level_rank(&level).is_some() { level.to_ascii_uppercase() } else { String::new() };
        st.settings.study_style = match style.as_str() {
            "folk" | "rock" | "chill" => style, _ => "pop".into(),
        };
        let request = if st.settings.study_level.is_empty() { "推荐 A2" } else { "推荐" };
        let res = recommend_for_chat(&st.songs, &st.log, &st.settings, request);
        (st.settings.clone(), st.media_dir.clone(), res)
    };
    settings.save(&media_dir);
    let _ = app.emit("lyrics-profile-updated", ());
    Ok(OnboardReply { message: result.reply, suggested_queries: result.suggested_queries })
}

fn graceful_shutdown(app: &tauri::AppHandle) {
    lyric_dock::release();
    window_preferences::save_bounds(app);
    for slot in [&ACTIVE_CLI_PID, &ACTIVE_ALIGN_PID] {
        let pid = slot.swap(0, Ordering::SeqCst);
        if pid != 0 {
            kill_process_tree(pid);
        }
    }
    if let Some(ai_m) = app.try_state::<Mutex<AiWorkerState>>() {
        if let Ok(mut ai) = ai_m.try_lock() {
            ai.stop();
        }
    }
    if let Some(st_m) = app.try_state::<Mutex<AppState>>() {
        if let Ok(mut st) = st_m.try_lock() {
            st.audio.close();
        }
    }
    app.exit(0);
    std::thread::spawn(|| {
        std::thread::sleep(std::time::Duration::from_millis(250));
        std::process::exit(0);
    });
}

#[tauri::command]
fn quit_app(app: tauri::AppHandle) {
    graceful_shutdown(&app);
}

#[tauri::command]
fn toggle_lyrics_window(app: tauri::AppHandle) -> bool {
    window_preferences::toggle(&app, "lyrics")
}

#[tauri::command]
fn hide_current_window(app: tauri::AppHandle, window: tauri::Window) {
    window_preferences::set_visible(&app, window.label(), false);
}

#[allow(dead_code)]
#[tauri::command]
fn set_bot_layout(app: tauri::AppHandle, bar: bool, expanded: bool) {
    if let Some(bot_win) = app.get_webview_window("bot") {
        let (w, h) = if bar {
            (660.0_f64, if expanded { 126.0 } else { 84.0 })
        } else {
            (264.0_f64, 264.0_f64)
        };
        let _ = bot_win.set_size(tauri::Size::Logical(tauri::LogicalSize::new(w, h)));
        if let (Ok(pos), Ok(Some(mon))) = (bot_win.outer_position(), bot_win.current_monitor()) {
            let sf = mon.scale_factor();
            let pw = (w * sf) as i32;
            let ph = (h * sf) as i32;
            let mp = mon.position();
            let ms = mon.size();
            let nx = pos.x.clamp(mp.x + 8, (mp.x + ms.width as i32 - pw - 8).max(mp.x + 8));
            let ny = pos.y.clamp(mp.y + 8, (mp.y + ms.height as i32 - ph - 8).max(mp.y + 8));
            if nx != pos.x || ny != pos.y {
                let _ = bot_win.set_position(tauri::Position::Physical(tauri::PhysicalPosition::new(nx, ny)));
            }
        }
    }
}

fn open_card_near_dock(
    app: &tauri::AppHandle,
    event_name: &str,
    payload: &str,
    anchor_x: Option<f64>,
) {
    let dock_edge = app
        .state::<Mutex<AppState>>()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .settings
        .lyric_dock;
    let Some(card) = app.get_webview_window("lyrics") else {
        return;
    };
    if let Some(edge) = dock_edge {
        if let Some(dock_win) = app.get_webview_window(lyric_dock::LABEL) {
            if let (Ok(dpos), Ok(dsz), Ok(csz)) =
                (dock_win.outer_position(), dock_win.outer_size(), card.outer_size())
            {
                let sf = dock_win.scale_factor().unwrap_or(1.0);
                let cw = csz.width as i32;
                let ch = csz.height as i32;
                let raw_x = match anchor_x {
                    Some(ax) => dpos.x + (ax * sf) as i32 - (cw / 2),
                    None => dpos.x + 12,
                };
                let max_x = (dpos.x + dsz.width as i32 - cw - 8).max(dpos.x + 8);
                let tx = raw_x.clamp(dpos.x + 8, max_x);
                let ty = match edge {
                    lyric_dock::Edge::Bottom => dpos.y - ch - 8,
                    lyric_dock::Edge::Top => dpos.y + dsz.height as i32 + 8,
                };
                let cy = clamp_to_window_monitor_y(&dock_win, ty, ch, 8);
                let _ = card.set_position(tauri::Position::Physical(
                    tauri::PhysicalPosition::new(tx, cy),
                ));
            }
        }
        let _ = card.show();
        set_lyrics_visible_flag(true);
        let _ = card.set_focus();
    } else {
        window_preferences::set_visible(app, "lyrics", true);
    }
    let _ = app.emit(event_name, payload);
}

#[tauri::command]
fn open_settings_tab(app: tauri::AppHandle, anchor_x: Option<f64>) {
    if let Some(card) = app.get_webview_window("lyrics") {
        if card.is_visible().unwrap_or(false) {
            open_card_near_dock(&app, "toggle-settings-from-btn", "", anchor_x);
            return;
        }
    }
    open_card_near_dock(&app, "open-settings", "", anchor_x);
}

#[tauri::command]
fn open_chat_tab(app: tauri::AppHandle, anchor_x: Option<f64>) {
    if let Some(card) = app.get_webview_window("lyrics") {
        if card.is_visible().unwrap_or(false) {
            open_card_near_dock(&app, "toggle-chat-from-bot", "", anchor_x);
            return;
        }
    }
    open_card_near_dock(&app, "switch-card-tab", "chat", anchor_x);
}

fn ai_cache_path(base_dir: &Path) -> PathBuf {
    base_dir.join("backend").join("data").join("ai_context_cache.json")
}

fn ai_cache_mem(base_dir: &Path) -> &'static Mutex<std::collections::HashMap<String, String>> {
    AI_CACHE_MEM.get_or_init(|| {
        let map = std::fs::read_to_string(ai_cache_path(base_dir))
            .ok()
            .and_then(|s| serde_json::from_str::<std::collections::HashMap<String, String>>(&s).ok())
            .unwrap_or_default();
        Mutex::new(map)
    })
}

fn persist_ai_cache(base_dir: &Path, map: &std::collections::HashMap<String, String>) {
    if let Ok(json) = serde_json::to_string_pretty(map) {
        let p = ai_cache_path(base_dir);
        let tmp = p.with_extension("json.tmp");
        if std::fs::write(&tmp, &json).is_ok() && std::fs::rename(&tmp, &p).is_err() {
            let _ = std::fs::write(&p, &json);
            let _ = std::fs::remove_file(&tmp);
        }
    }
}

fn read_ai_cache(base_dir: &Path, key: &str) -> Option<String> {
    let guard = ai_cache_mem(base_dir).lock().unwrap_or_else(|e| e.into_inner());
    guard.get(key).cloned()
}

fn write_ai_cache(base_dir: &Path, key: String, val: String) {
    let mut guard = ai_cache_mem(base_dir).lock().unwrap_or_else(|e| e.into_inner());
    guard.insert(key, val);
    persist_ai_cache(base_dir, &guard);
}

fn clear_song_ai_cache(base_dir: &Path, song_id: &str) {
    let mut guard = ai_cache_mem(base_dir).lock().unwrap_or_else(|e| e.into_inner());
    let sent_prefix = format!("sent|{}|", song_id);
    let meta_key = format!("meta|{}|tag", song_id);
    let before = guard.len();
    guard.retain(|k, _| !k.starts_with(&sent_prefix) && k != &meta_key);
    if guard.len() != before {
        persist_ai_cache(base_dir, &guard);
    }
}

#[derive(Serialize)]
struct SongLibraryItem {
    idx: usize,
    id: String,
    title: String,
    artist: String,
    level: String,
    line_count: usize,
    translated_count: usize,
    trans_tag: String,
}

#[tauri::command]
async fn get_library_overview(app: tauri::AppHandle) -> Vec<SongLibraryItem> {
    tauri::async_runtime::spawn_blocking(move || {
        let state = app.state::<Mutex<AppState>>();
        let (base_dir, song_rows): (PathBuf, Vec<(usize, String, String, String, String, usize)>) = {
            let st = state.lock().unwrap_or_else(|e| e.into_inner());
            let rows = st
                .songs
                .iter()
                .enumerate()
                .map(|(idx, song)| {
                    let line_count = song
                        .analysis
                        .lines
                        .iter()
                        .filter(|l| !l.raw_text.trim().is_empty())
                        .count();
                    (
                        idx,
                        song.id.clone(),
                        song.title.clone(),
                        song.artist.clone(),
                        song.analysis.vocabulary.level.unwrap_or("综合").to_string(),
                        line_count,
                    )
                })
                .collect();
            (st.base_dir.clone(), rows)
        };
        let cache_map = ai_cache_mem(&base_dir)
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        song_rows
            .into_iter()
            .map(|(idx, id, title, artist, level, line_count)| {
                let prefix = format!("sent|{}|", id);
                let translated_count = cache_map.keys().filter(|k| k.starts_with(&prefix)).count();
                let trans_tag = cache_map
                    .get(&format!("meta|{}|tag", id))
                    .cloned()
                    .unwrap_or_else(|| {
                        if translated_count > 0 {
                            "已缓存".to_string()
                        } else {
                            "未预译".to_string()
                        }
                    });
                SongLibraryItem {
                    idx,
                    id,
                    title,
                    artist,
                    level,
                    line_count,
                    translated_count,
                    trans_tag,
                }
            })
            .collect()
    })
    .await
    .unwrap_or_default()
}

#[tauri::command]
fn retranslate_song(
    app: tauri::AppHandle,
    state: State<'_, Mutex<AppState>>,
    song_idx: usize,
    force: bool,
) -> String {
    let (base_dir, song_id, title, ai_mode) = {
        let st = state.lock().unwrap_or_else(|e| e.into_inner());
        let Some(song) = st.songs.get(song_idx) else {
            return "未找到该歌曲。".to_string();
        };
        (
            st.base_dir.clone(),
            song.id.clone(),
            song.title.clone(),
            st.settings.ai_mode.clone(),
        )
    };
    if ai_mode == "off" {
        return "请先在「⚙ 设置」开启「在线大模型 API」，再执行整句预译。".to_string();
    }
    if force {
        clear_song_ai_cache(&base_dir, &song_id);
        let _ = app.emit("library-updated", ());
    }
    spawn_song_precache(app, song_idx);
    format!("已开始用「{}」一直翻译《{}》到底，完成后会自动保存复用。", ai_mode_label(&ai_mode), title)
}

#[tauri::command]
fn retranslate_all_songs(
    app: tauri::AppHandle,
    state: State<'_, Mutex<AppState>>,
    force: bool,
) -> String {
    let (base_dir, song_ids, ai_mode) = {
        let st = state.lock().unwrap_or_else(|e| e.into_inner());
        let ids: Vec<String> = st.songs.iter().map(|s| s.id.clone()).collect();
        (st.base_dir.clone(), ids, st.settings.ai_mode.clone())
    };
    if ai_mode == "off" {
        return "请先在「⚙ 设置」开启「在线大模型 API」，再一键更新全部翻译。".to_string();
    }
    if song_ids.is_empty() {
        return "曲库暂无歌曲。".to_string();
    }
    if force {
        for id in &song_ids {
            clear_song_ai_cache(&base_dir, id);
        }
        let _ = app.emit("library-updated", ());
    }
    let count = song_ids.len();
    let app_bg = app.clone();
    std::thread::spawn(move || {
        for idx in 0..count {
            precache_song_sync(&app_bg, idx);
        }
        let _ = app_bg.emit("library-updated", ());
    });
    format!("已开始用「{}」按顺序翻译全部 {} 首歌到底，完成后会自动保存复用。", ai_mode_label(&ai_mode), count)
}

fn delete_song_inner(
    app: &tauri::AppHandle,
    st: &mut AppState,
    song_idx: usize,
) -> Result<(String, PlaybackState), String> {
    let Some(target) = st.songs.get(song_idx).cloned() else {
        return Err("未找到该歌曲".to_string());
    };
    let lib_path = st.media_dir.join("library.json");
    let raw = std::fs::read_to_string(&lib_path).map_err(|e| e.to_string())?;
    let mut obj: serde_json::Map<String, serde_json::Value> =
        serde_json::from_str(&raw).map_err(|e| e.to_string())?;
    obj.retain(|k, v| {
        k != &target.id && v.get("id").and_then(|x| x.as_str()) != Some(target.id.as_str())
    });
    let next_json = serde_json::to_string_pretty(&obj).map_err(|e| e.to_string())?;
    std::fs::write(&lib_path, next_json).map_err(|e| e.to_string())?;
    if let Some(audio_path) = target.mp3_path(&st.media_dir) {
        let _ = std::fs::remove_file(audio_path);
    }
    clear_song_ai_cache(&st.base_dir, &target.id);
    let was_current = st.current_idx == Some(song_idx);
    if was_current {
        st.audio.close();
        st.current_idx = None;
        st.active_line_idx = 0;
    }
    let current_id = st.current_idx.and_then(|i| st.songs.get(i)).map(|s| s.id.clone());
    st.songs = load_songs(&st.media_dir, &st.dict.oxford);
    st.current_idx = current_id.and_then(|id| st.songs.iter().position(|s| s.id == id));
    let snap = st.snapshot(is_lyrics_visible(app));
    Ok((format!("已从曲库删除《{}》", target.title), snap))
}

#[tauri::command]
async fn delete_song(
    app: tauri::AppHandle,
    song_idx: usize,
) -> Result<String, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let state = app.state::<Mutex<AppState>>();
        let (msg, snap) = {
            let mut st = state.lock().unwrap_or_else(|e| e.into_inner());
            delete_song_inner(&app, &mut st, song_idx)?
        };
        let _ = app.emit("songs-updated", ());
        let _ = app.emit("library-updated", ());
        let _ = app.emit("state-changed", snap);
        Ok(msg)
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
async fn lookup_word_ai(
    app: tauri::AppHandle,
    word: String,
    line_text: String,
) -> String {
    tauri::async_runtime::spawn_blocking(move || {
        let state = app.state::<Mutex<AppState>>();
        let ai = app.state::<Mutex<AiWorkerState>>();
        let (ai_mode, base_dir) = {
            let st = state.lock().unwrap_or_else(|e| e.into_inner());
            (st.settings.ai_mode.clone(), st.base_dir.clone())
        };
        if ai_mode == "off" || word.trim().is_empty() || line_text.trim().is_empty() {
            return String::new();
        }
        let key = format!("{}|{}", word.trim().to_lowercase(), line_text.trim());
        if let Some(cached) = read_ai_cache(&base_dir, &key) {
            return cached;
        }
        let req = serde_json::json!({
            "cmd": "hover",
            "word": word,
            "line": line_text,
        });
        let _ai_guard = InteractiveAiGuard::acquire();
        let mut st = ai.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(resp) = st.call_json(&req) {
            if let Some(ctx_txt) = resp.get("context").and_then(|v| v.as_str()) {
                let trimmed = ctx_txt.trim().to_string();
                if !trimmed.is_empty() {
                    write_ai_cache(&base_dir, key, trimmed.clone());
                    return trimmed;
                }
            }
        }
        String::new()
    })
    .await
    .unwrap_or_default()
}

#[tauri::command]
async fn explain_line_with_context(app: tauri::AppHandle, line_idx: Option<usize>) -> String {
    tauri::async_runtime::spawn_blocking(move || {
        let state = app.state::<Mutex<AppState>>();
        let ai = app.state::<Mutex<AiWorkerState>>();
        let (base_dir, song_id, idx, prev_l, curr_l, next_l, fast_fallback, ai_mode, profile) = {
            let st = state.lock().unwrap_or_else(|e| e.into_inner());
            let Some(song) = st.current_song() else {
                return "当前没有可讲解的歌词。".to_string();
            };
            let target = line_idx.unwrap_or(st.active_line_idx);
            let lines = &song.analysis.lines;
            let curr = lines.get(target).map(|l| l.raw_text.clone()).unwrap_or_default();
            let prev = target.checked_sub(1).and_then(|i| lines.get(i)).map(|l| l.raw_text.clone()).unwrap_or_default();
            let next = lines.get(target + 1).map(|l| l.raw_text.clone()).unwrap_or_default();
            let fast = lines
                .get(target)
                .map(|l| explain_line_fast(l, &song.grammar_focus, &st.settings.study_level, None))
                .unwrap_or_default();
            (
                st.base_dir.clone(),
                song.id.clone(),
                target,
                prev,
                curr,
                next,
                fast,
                st.settings.ai_mode.clone(),
                st.settings.user_profile.clone(),
            )
        };
        if curr_l.is_empty() {
            return fast_fallback;
        }
        let cache_key = format!("sent|{}|{}", song_id, idx);
        if let Some(cached) = read_ai_cache(&base_dir, &cache_key) {
            return cached;
        }
        if ai_mode != "off" {
            let req = serde_json::json!({
                "cmd": "sentence",
                "prev": prev_l,
                "curr": curr_l,
                "next": next_l,
                "profile": profile,
            });
            let _ai_guard = InteractiveAiGuard::acquire();
            let mut aist = ai.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(resp) = aist.call_json(&req) {
                if let Some(reply) = resp.get("reply").and_then(|v| v.as_str()) {
                    let trimmed = reply.trim().to_string();
                    if !trimmed.is_empty() {
                        write_ai_cache(&base_dir, cache_key, trimmed.clone());
                        return trimmed;
                    }
                }
            }
        }
        fast_fallback
    })
    .await
    .unwrap_or_default()
}

static DOCK_TIP_HOVERED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
static DOCK_TIP_VISIBLE: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

#[tauri::command]
fn show_dock_tip(
    app: tauri::AppHandle,
    client_x: f64,
    payload: serde_json::Value,
    update_only: Option<bool>,
) {
    if update_only == Some(true)
        && !DOCK_TIP_VISIBLE.load(std::sync::atomic::Ordering::SeqCst)
    {
        return;
    }
    let Some(tip) = app.get_webview_window("dock-tip") else {
        return;
    };
    let dock_edge = app
        .state::<Mutex<AppState>>()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .settings
        .lyric_dock;
    if let (Some(edge), Some(dock_win)) = (dock_edge, app.get_webview_window(lyric_dock::LABEL)) {
        if let (Ok(dpos), Ok(dsz), Ok(tsz)) =
            (dock_win.outer_position(), dock_win.outer_size(), tip.outer_size())
        {
            let sf = dock_win.scale_factor().unwrap_or(1.0);
            let px = dpos.x + (client_x * sf) as i32 - (tsz.width as i32 / 2);
            let tx = px.clamp(dpos.x + 8, (dpos.x + dsz.width as i32 - tsz.width as i32 - 8).max(dpos.x + 8));
            let ty = match edge {
                lyric_dock::Edge::Bottom => dpos.y - tsz.height as i32 - 6,
                lyric_dock::Edge::Top => dpos.y + dsz.height as i32 + 6,
            };
            let cy = clamp_to_window_monitor_y(&dock_win, ty, tsz.height as i32, 4);
            let _ = tip.set_position(tauri::Position::Physical(tauri::PhysicalPosition::new(tx, cy)));
        }
    }
    DOCK_TIP_VISIBLE.store(true, std::sync::atomic::Ordering::SeqCst);
    let _ = app.emit("dock-tip-data", payload);
    if update_only != Some(true) {
        let _ = tip.show();
    }
}

#[tauri::command]
async fn set_dock_tip_hovered(
    app: tauri::AppHandle,
    state: State<'_, Mutex<AppState>>,
    hovered: bool,
) -> Result<(), String> {
    DOCK_TIP_HOVERED.store(hovered, std::sync::atomic::Ordering::SeqCst);
    if !hovered {
        DOCK_TIP_VISIBLE.store(false, std::sync::atomic::Ordering::SeqCst);
        if let Some(tip) = app.get_webview_window("dock-tip") {
            let _ = tip.hide();
        }
        let snap_opt = {
            let mut st = state.lock().unwrap_or_else(|e| e.into_inner());
            if st.paused_by_hover {
                st.paused_by_hover = false;
                st.audio.resume();
                Some(st.snapshot(is_lyrics_visible(&app)))
            } else {
                None
            }
        };
        if let Some(snap) = snap_opt {
            let _ = app.emit("state-changed", snap);
        }
        let _ = app.emit("dock-tip-closed", ());
    }
    Ok(())
}

#[tauri::command]
fn hide_dock_tip(app: tauri::AppHandle, force: Option<bool>) {
    if force != Some(true) && DOCK_TIP_HOVERED.load(std::sync::atomic::Ordering::SeqCst) {
        return;
    }
    DOCK_TIP_HOVERED.store(false, std::sync::atomic::Ordering::SeqCst);
    DOCK_TIP_VISIBLE.store(false, std::sync::atomic::Ordering::SeqCst);
    if let Some(tip) = app.get_webview_window("dock-tip") {
        let _ = tip.hide();
    }
}

#[tauri::command]
fn resize_dock_tip(app: tauri::AppHandle, height: f64) {
    let Some(tip) = app.get_webview_window("dock-tip") else {
        return;
    };
    let h = height.clamp(120.0, 280.0);
    let _ = tip.set_size(tauri::Size::Logical(tauri::LogicalSize::new(320.0, h)));
    let dock_edge = app
        .state::<Mutex<AppState>>()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .settings
        .lyric_dock;
    if let (Some(edge), Some(dock_win)) = (dock_edge, app.get_webview_window(lyric_dock::LABEL)) {
        if let (Ok(dpos), Ok(dsz), Ok(tpos), Ok(tsz)) = (
            dock_win.outer_position(),
            dock_win.outer_size(),
            tip.outer_position(),
            tip.outer_size(),
        ) {
            let ty = match edge {
                lyric_dock::Edge::Bottom => dpos.y - tsz.height as i32 - 6,
                lyric_dock::Edge::Top => dpos.y + dsz.height as i32 + 6,
            };
            let cy = clamp_to_window_monitor_y(&dock_win, ty, tsz.height as i32, 4);
            let _ = tip.set_position(tauri::Position::Physical(tauri::PhysicalPosition::new(
                tpos.x,
                cy,
            )));
        }
    }
}

static INGEST_LOCK: Mutex<()> = Mutex::new(());

fn valid_track_query(query: &str) -> bool {
    !query.is_empty() && query.chars().count() <= 160
        && !query.contains(['\n', '\r', '\0']) && !query.starts_with('-')
}

fn valid_track_selection(query: &str) -> bool {
    valid_track_query(query) && query.split_once(" - ").is_some_and(|(artist, title)| {
        !artist.trim().is_empty() && !title.trim().is_empty()
    })
}

fn recent_track_candidates(history: &[ChatTurn]) -> Vec<String> {
    history.iter().rev().take(8).find(|turn| !turn.queries.is_empty())
        .into_iter().flat_map(|turn| &turn.queries).take(5)
        .filter(|query| valid_track_selection(query))
        .cloned().collect()
}

fn run_ingest_helper(
    app: &tauri::AppHandle,
    state: &State<'_, Mutex<AppState>>,
    query: &str,
    play: bool,
) -> BotReply {
    if !valid_track_query(query) {
        return BotReply::text("请输入歌手或歌名，最多 160 个字符。");
    }
    let _ingest = INGEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let base_dir = {
        let mut st = state.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(index) = st.songs.iter().position(|song| {
            let names = [track_text(&song.artist, &song.title), format!("{} {}", song.artist, song.title)];
            (song_has_audio(song, &st.media_dir) || !play)
                && names.iter().any(|name| name.eq_ignore_ascii_case(query))
        }) {
            let label = track_text(&st.songs[index].artist, &st.songs[index].title);
            if !play {
                let audio = song_has_audio(&st.songs[index], &st.media_dir);
                return BotReply::text(format!("{label}：已在曲库。{}", audio_message(audio)));
            }
            st.load_song_inner(index, true);
            let message = if st.audio.is_playing {
                format!("正在播放曲库中的 {label}。")
            } else {
                format!("已选中曲库中的 {label}。音频未能播放。")
            };
            return BotReply { action_song_idx: Some(index), ..BotReply::text(message) };
        }
        st.base_dir.clone()
    };
    let response = match call_song_cli(&base_dir, &["--no-ai", "--require-audio", query]) {
        Ok(value) => value,
        Err(message) => return BotReply::text(message),
    };
    let (Some(id), Some(title), Some(artist)) = (
        response["song_id"].as_str(), response["title"].as_str(), response["artist"].as_str(),
    ) else {
        return BotReply::text("入库助手未返回歌曲记录。请查看曲库后重试。");
    };
    let mut st = state.lock().unwrap_or_else(|e| e.into_inner());
    let songs = load_songs(&st.media_dir, &st.dict.oxford);
    let Some(index) = songs.iter().position(|song| song.id == id) else {
        return BotReply::text(format!("《{title}》— {artist}：曲库未能读到入库记录。"));
    };
    let current_id = st.current_idx.and_then(|i| st.songs.get(i)).map(|song| song.id.clone());
    st.songs = songs;
    st.current_idx = current_id.and_then(|id| st.songs.iter().position(|song| song.id == id));
    if play {
        st.load_song_inner(index, true);
    }
    let playing = play && st.audio.is_playing;
    let audio = song_has_audio(&st.songs[index], &st.media_dir);
    let snap = st.snapshot(is_lyrics_visible(app));
    drop(st);
    let _ = app.emit("songs-updated", ());
    let _ = app.emit("library-updated", ());
    let _ = app.emit("state-changed", snap);
    BotReply {
        reply: if playing {
            format!("✅ 已入库并开始播放：《{title}》— {artist}")
        } else {
            format!("已保存《{title}》— {artist} 的歌词和分析。{}", audio_message(audio))
        },
        action_song_idx: play.then_some(index),
        songs_updated: true,
        suggested_queries: Vec::new(),
        suggested_actions: if !audio {
            vec![SuggestedAction {
                label: "重试下载音频".into(),
                cmd: format!("搜 {artist} - {title}"),
            }]
        } else {
            vec![
                SuggestedAction { label: "讲解当前句".into(), cmd: "__explain_line__".into() },
                SuggestedAction { label: "出题造句练习".into(), cmd: "出题造句".into() },
            ]
        },
        pending_import_id: None,
    }
}

#[tauri::command]
async fn import_song_candidate(app: tauri::AppHandle, query: String) -> BotReply {
    tauri::async_runtime::spawn_blocking(move || {
        let query = query.trim();
        if !valid_track_selection(query) {
            return BotReply::text("请先搜歌，再选择一首明确的候选歌曲。");
        }
        let state = app.state::<Mutex<AppState>>();
        state.lock().unwrap_or_else(|e| e.into_inner()).pending_chat_import.clear();
        run_ingest_helper(&app, &state, query, true)
    }).await.unwrap_or_else(|_| BotReply::text("入库未完成，请重试。"))
}

fn build_user_profile_summary(settings: &AppSettings, log: &StudyLog, songs: &[Song]) -> String {
    let mut parts = Vec::new();
    let level = if settings.study_level.trim().is_empty() { "未设置" } else { settings.study_level.trim() };
    parts.push(format!("英语水平：{}", level));
    if !settings.study_style.trim().is_empty() {
        parts.push(format!("偏好风格：{}", settings.study_style.trim()));
    }
    if !settings.study_ielts.trim().is_empty() {
        parts.push(format!("雅思/考试目标：{}", settings.study_ielts.trim()));
    }
    if !settings.user_profile.trim().is_empty() {
        parts.push(format!("补充背景：{}", settings.user_profile.trim()));
    }
    let titles: Vec<String> = songs.iter().take(20).map(|s| format!("《{}》({})", s.title, s.artist)).collect();
    if titles.is_empty() {
        parts.push("曲库暂无歌曲".to_string());
    } else {
        parts.push(format!("曲库共 {} 首（已听 {} 首）：{}", songs.len(), log.songs.len(), titles.join("、")));
    }
    let top_words: Vec<String> = log.top_words(5).into_iter().map(|w| w.word).collect();
    if !top_words.is_empty() {
        parts.push(format!("常查生词：{}", top_words.join("、")));
    }
    parts.join("；")
}

fn normalize_user_intent(raw: &str) -> String {
    let mut s = raw.trim().trim_end_matches(['。', '！', '？', '?', '!', '~', '～']).trim().to_string();
    for prefix in ["请问", "请", "帮我", "麻烦你", "麻烦", "能不能", "可以", "给我", "把"] {
        if let Some(rest) = s.strip_prefix(prefix) {
            s = rest.trim().to_string();
        }
    }
    s
}

fn handle_flexible_script_intent(app: &tauri::AppHandle, st: &mut AppState, trimmed: &str) -> Option<BotReply> {
    let norm = normalize_user_intent(trimmed);
    let low = norm.to_lowercase();

    // 1. Playback & control intents (flexible synonym matching -> real Rust execution)
    if matches!(norm.as_str(), "暂停" | "停一下" | "先停下" | "别放了" | "暂停播放") || low == "pause" {
        st.audio.pause();
        let snap = st.snapshot(is_lyrics_visible(app));
        let _ = app.emit("state-changed", snap);
        return Some(BotReply::with_actions(
            "⏸️ 已暂停播放。",
            vec![("继续播放", "继续播放"), ("讲解当前句", "__explain_line__"), ("下一首", "下一首")],
        ));
    }
    if matches!(norm.as_str(), "播放" | "继续" | "继续播放" | "接着放" | "放歌" | "恢复播放") || low == "play" {
        st.audio.resume();
        st.record_current_play();
        let title = st.current_song().map(|s| s.title.clone()).unwrap_or_else(|| "当前歌曲".into());
        let snap = st.snapshot(is_lyrics_visible(app));
        let _ = app.emit("state-changed", snap);
        return Some(BotReply::with_actions(
            format!("▶️ 已继续播放《{}》。", title),
            vec![("暂停", "暂停"), ("讲解当前句", "__explain_line__"), ("下一首", "下一首")],
        ));
    }
    if matches!(norm.as_str(), "下一首" | "切歌" | "换一首" | "下一曲" | "放下一首") || low == "next" {
        st.next_song_inner();
        let title = st.current_song().map(|s| s.title.clone()).unwrap_or_else(|| "未知歌曲".into());
        let snap = st.snapshot(is_lyrics_visible(app));
        let _ = app.emit("state-changed", snap);
        return Some(BotReply::with_actions(
            format!("⏭️ 已切到下一首：《{}》。", title),
            vec![("上一首", "上一首"), ("讲解当前句", "__explain_line__"), ("单句循环", "单句循环")],
        ));
    }
    if matches!(norm.as_str(), "上一首" | "前一首" | "上一曲" | "回上一首") || low == "prev" {
        st.prev_song_inner();
        let title = st.current_song().map(|s| s.title.clone()).unwrap_or_else(|| "未知歌曲".into());
        let snap = st.snapshot(is_lyrics_visible(app));
        let _ = app.emit("state-changed", snap);
        return Some(BotReply::with_actions(
            format!("⏮️ 已回到上一首：《{}》。", title),
            vec![("下一首", "下一首"), ("讲解当前句", "__explain_line__")],
        ));
    }
    if norm.contains("调慢") || norm.contains("慢一点") || norm.contains("放慢") || norm.contains("太快了") {
        let next_spd = if st.audio.speed > 0.9 { 0.85 } else { 0.75 };
        st.audio.set_speed(next_spd);
        st.settings.playback_speed = next_spd;
        st.settings.save(&st.media_dir);
        let snap = st.snapshot(is_lyrics_visible(app));
        let _ = app.emit("state-changed", snap);
        return Some(BotReply::with_actions(
            format!("🐢 播放速度已调慢到 {:.2}x，方便跟听。", next_spd),
            vec![("恢复 1.0x", "恢复原速"), ("讲解当前句", "__explain_line__"), ("单句循环", "单句循环")],
        ));
    }
    if norm.contains("恢复原速") || norm.contains("正常速度") || norm.contains("原速") {
        st.audio.set_speed(1.0);
        st.settings.playback_speed = 1.0;
        st.settings.save(&st.media_dir);
        let snap = st.snapshot(is_lyrics_visible(app));
        let _ = app.emit("state-changed", snap);
        return Some(BotReply::with_actions(
            "⚡ 播放速度已恢复为 1.0x。",
            vec![("调慢一点", "调慢一点"), ("讲解当前句", "__explain_line__")],
        ));
    }
    if norm.contains("调快") || norm.contains("快一点") {
        let next_spd = if st.audio.speed < 0.95 { 1.0 } else { 1.25 };
        st.audio.set_speed(next_spd);
        st.settings.playback_speed = next_spd;
        st.settings.save(&st.media_dir);
        let snap = st.snapshot(is_lyrics_visible(app));
        let _ = app.emit("state-changed", snap);
        return Some(BotReply::with_actions(
            format!("⚡ 播放速度已调整为 {:.2}x。", next_spd),
            vec![("恢复 1.0x", "恢复原速"), ("讲解当前句", "__explain_line__")],
        ));
    }
    if matches!(norm.as_str(), "静音" | "关掉声音" | "闭嘴" | "声音关掉") {
        st.audio.set_volume(0);
        st.settings.volume = 0;
        st.settings.save(&st.media_dir);
        let snap = st.snapshot(is_lyrics_visible(app));
        let _ = app.emit("state-changed", snap);
        return Some(BotReply::with_actions(
            "🔇 已静音。",
            vec![("恢复音量", "取消静音"), ("暂停播放", "暂停")],
        ));
    }
    if matches!(norm.as_str(), "取消静音" | "打开声音" | "恢复音量" | "开启声音") {
        let vol = if st.audio.volume == 0 { 45 } else { st.audio.volume };
        st.audio.set_volume(vol);
        st.settings.volume = vol;
        st.settings.save(&st.media_dir);
        let snap = st.snapshot(is_lyrics_visible(app));
        let _ = app.emit("state-changed", snap);
        return Some(BotReply::with_actions(
            format!("🔊 已恢复音量至 {}%。", vol),
            vec![("静音", "静音"), ("讲解当前句", "__explain_line__")],
        ));
    }

    if st.settings.ai_mode == "off" && (low.contains("profile") || norm.contains("学习档案") || norm.contains("我的水平") || norm.contains("英语水平") || norm.contains("了解我")) {
        let summary = build_user_profile_summary(&st.settings, &st.log, &st.songs);
        return Some(BotReply::with_actions(
            format!("我已经读取到你设置好的学习档案：\n{}", summary),
            vec![
                ("推荐适合我水平的歌", "推荐"),
                ("讲解当前句", "__explain_line__"),
                ("去设置修改学习档案", "__open_settings__"),
            ],
        ));
    }
    if norm.contains("有什么歌") || norm.contains("哪些歌") || norm.contains("歌单里") || norm.contains("曲库里") {
        if st.songs.is_empty() {
            return Some(BotReply::with_actions(
                "你目前的曲库还是空的。",
                vec![("推荐适合我的歌", "推荐")],
            ));
        }
        let list: Vec<String> = st.songs.iter().enumerate().map(|(i, s)| format!("{}. {} — {} ({})", i + 1, s.title, s.artist, s.level_badge())).collect();
        return Some(BotReply::with_actions(
            format!("你曲库里目前有 {} 首歌：\n{}", st.songs.len(), list.join("\n")),
            vec![("推荐还没入库的新歌", "换新歌推荐"), ("讲解当前句", "__explain_line__")],
        ));
    }

    if st.settings.ai_mode == "off" && (norm.contains("造句") || norm == "练句" || norm == "考考我") {
        let top = st.log.top_words(3);
        let cur_line = st
            .current_song()
            .and_then(|s| s.analysis.lines.get(st.active_line_idx))
            .map(|l| l.raw_text.clone())
            .unwrap_or_default();
        let target_word = top.first().map(|w| format!("{}（{}）", w.word, w.zh)).unwrap_or_else(|| "used to（过去常常）".into());
        let ctx_note = if cur_line.is_empty() {
            String::new()
        } else {
            format!("\n参考当前歌词：{}", cur_line)
        };
        return Some(BotReply::with_actions(
            format!("✍️ 来练一句实战造句：\n请用 **{}** 造一个完整的英文句子，直接发给我，我来帮你批改并给出更地道的表达。{}", target_word, ctx_note),
            vec![("换个词出题", "出题造句"), ("讲解当前句", "__explain_line__")],
        ));
    }

    // Flexible search / download intent: 找/下载/我想听 + 歌名或歌手
    for prefix in ["下载", "搜一首", "找一首", "找一下", "查一下歌", "我想听", "想听"] {
        if let Some(rest) = norm.strip_prefix(prefix) {
            let q = rest.trim().trim_start_matches(['：', ':', '的', '歌']).trim();
            if !q.is_empty() && !matches!(q, "歌" | "英文歌" | "一首歌") {
                if let Some(idx) = st.songs.iter().position(|s| {
                    s.title.to_lowercase().contains(&q.to_lowercase())
                        || track_text(&s.artist, &s.title).to_lowercase().contains(&q.to_lowercase())
                }) {
                    let label = track_text(&st.songs[idx].artist, &st.songs[idx].title);
                    st.load_song_inner(idx, true);
                    let snap = st.snapshot(is_lyrics_visible(app));
                    let _ = app.emit("state-changed", snap);
                    return Some(BotReply::with_actions(
                        format!("🎵 曲库里已有这首歌，已为你开始播放：《{}》", label),
                        vec![("讲解当前句", "__explain_line__"), ("出题造句练习", "出题造句")],
                    ));
                }
                let base = st.base_dir.clone();
                return Some(verified_search(&base, q));
            }
        }
    }

    // 2. Honest out-of-scope boundary + rich clickable alternatives
    let out_of_scope = [
        "写代码", "写个程序", "python", "javascript", "天气", "新闻", "股票",
        "算命", "画画", "做表格", "excel", "剪辑", "下载视频", "电影", "机票", "写论文",
    ];
    if out_of_scope.iter().any(|k| low.contains(k)) {
        return Some(BotReply::with_actions(
            "这个我做不到：Singo 目前专注于英语歌曲播放、歌词逐句精讲、查词记忆和曲库管理，不支持编程、实时天气/新闻或通用百科任务。\n你可以直接点下面我拿手的操作，或在设置里接入云端大模型：",
            vec![
                ("讲解当前句歌词", "__explain_line__"),
                ("推荐适合我的英文歌", "推荐"),
                ("查看我的生词本", "我的生词"),
                ("调慢到跟听语速", "调慢一点"),
                ("去设置接入 API 大模型", "__open_settings__"),
            ],
        ));
    }
    None
}

#[tauri::command]
async fn bot_command(
    app: tauri::AppHandle,
    cmd: String,
    history: Option<Vec<ChatTurn>>,
) -> BotReply {
    tauri::async_runtime::spawn_blocking(move || {
        let state = app.state::<Mutex<AppState>>();
        let ai = app.state::<Mutex<AiWorkerState>>();
        let history = history.unwrap_or_default();
        bot_command_sync(&app, &state, &ai, &cmd, &history[history.len().saturating_sub(8)..])
    })
    .await
    .unwrap_or(BotReply::text("❌ 后台处理异常，请重试。"))
}

#[tauri::command]
async fn confirm_chat_import(app: tauri::AppHandle, import_id: u64) -> BotReply {
    tauri::async_runtime::spawn_blocking(move || {
        let state = app.state::<Mutex<AppState>>();
        let tracks = state.lock().unwrap_or_else(|e| e.into_inner()).pending_chat_import.take(import_id);
        let Some(tracks) = tracks else {
            return BotReply::text("这次入库确认已失效。请重新选择歌曲。");
        };
        let results: Vec<_> = tracks.iter().map(|track| run_ingest_helper(&app, &state, track, false)).collect();
        let lines: Vec<_> = results.iter().map(|result| result.reply.as_str()).collect();
        BotReply {
            songs_updated: results.iter().any(|result| result.songs_updated),
            ..BotReply::text(lines.join("\n"))
        }
    })
    .await
    .unwrap_or_else(|_| BotReply::text("本次入库中断。可以查询曲库核对保存结果。"))
}

fn recommend_for_chat(songs: &[Song], log: &StudyLog, settings: &AppSettings, query: &str) -> BotReply {
    let style = [("摇滚", "rock"), ("民谣", "folk"), ("流行", "pop"), ("舒缓", "chill")]
        .into_iter().find(|(name, _)| query.contains(name)).map(|(_, style)| style);
    let options = Recommendation {
        level: singo::level_in(query).map(str::to_owned),
        style: style.map(str::to_owned),
        count: Some(if query.contains("一首") || query.contains("1 首") { 1 } else { 2 }),
        slow: query.contains("慢") || query.contains("slow"),
        fresh: false,
    };
    recommend_from_catalog(songs, log, settings, &options, &[])
}

fn recommend_from_catalog(songs: &[Song], log: &StudyLog, settings: &AppSettings, options: &Recommendation, history: &[ChatTurn]) -> BotReply {
    let level = options.level.as_deref().unwrap_or(&settings.study_level);
    let style = options.style.as_deref();
    let in_library = |artist: &str, title: &str| {
        let target_full = track_text(artist, title).to_lowercase();
        let target_title = title.trim().to_lowercase();
        songs.iter().any(|local| {
            let lt = local.title.trim().to_lowercase();
            let la = local.artist.trim().to_lowercase();
            let stripped = lt
                .split_once(" - ")
                .map(|(_, t)| t.trim().to_string())
                .unwrap_or_else(|| lt.clone());
            (la.eq_ignore_ascii_case(artist) && (lt == target_title || stripped == target_title))
                || lt == target_full
                || stripped == target_title
        })
    };
    let in_history = |artist: &str, title: &str| {
        let label = track_text(artist, title);
        history.iter().any(|turn| turn.queries.contains(&label))
    };
    let mut picks: Vec<_> = singo::PICKS.iter().filter(|song| {
        (level.is_empty() || song.level.eq_ignore_ascii_case(level))
            && (!options.slow || song.slow)
            && style.is_none_or(|style| song.style == style)
            && !in_library(song.artist, song.title)
            && !in_history(song.artist, song.title)
    }).collect();
    // Broaden gracefully: relax style first, then level/history, but NEVER recommend songs already in the library
    if picks.is_empty() {
        picks = singo::PICKS.iter().filter(|song| {
            (level.is_empty() || song.level.eq_ignore_ascii_case(level))
                && (!options.slow || song.slow)
                && !in_library(song.artist, song.title)
                && !in_history(song.artist, song.title)
        }).collect();
    }
    if picks.is_empty() {
        picks = singo::PICKS.iter().filter(|song| {
            !in_library(song.artist, song.title) && !in_history(song.artist, song.title)
        }).collect();
    }
    if picks.is_empty() {
        picks = singo::PICKS.iter().filter(|song| {
            !in_library(song.artist, song.title)
        }).collect();
    }
    picks.sort_by_key(|song| {
        let plays = songs.iter().find(|local| {
            local.artist.eq_ignore_ascii_case(song.artist) && local.title.eq_ignore_ascii_case(song.title)
        }).and_then(|local| log.songs.get(&local.id)).map_or(0, |stat| stat.plays);
        (song.style != settings.study_style, plays)
    });
    if picks.is_empty() {
        return BotReply::text("推荐曲目已全部在你的曲库中了！你可以直接用「搜 歌手 - 歌名」导入任何你想学的新歌。");
    }
    let count = options.count.unwrap_or(2).clamp(1, 5);
    let picks = &picks[..picks.len().min(count)];
    let mut lines = vec!["难度是练习建议。点击歌曲可搜歌入库。".to_string()];
    if picks.len() < count {
        lines.push(format!("本地资料只有 {} 首符合条件。", picks.len()));
    }
    for song in picks {
        lines.push(format!("《{}》— {} · {} · {}", song.title, song.artist, song.level, song.focus));
    }
    BotReply::with_queries(lines.join("\n"), picks.iter().map(|song| track_text(song.artist, song.title)).collect())
}

fn prepare_search(songs: &[Song], query: &str) -> BotReply {
    let is_clue = ["歌词", "副歌", "有一句"].iter().any(|word| query.contains(word));
    find_song_candidates(songs, query, is_clue)
}

fn find_song_candidates(songs: &[Song], query: &str, is_clue: bool) -> BotReply {
    let query = query.trim();
    if !valid_track_query(query) {
        return BotReply::text("请提供歌名、歌手或一小段歌词。");
    }
    let low = query.to_lowercase().replace('’', "'");
    let clues = singo::words(&low);
    let mut matches = Vec::new();
    for song in songs {
        let title = song.title.to_lowercase();
        let artist = song.artist.to_lowercase();
        let lyric_match = is_clue && song.analysis.lines.iter().any(|line| {
            let lyric = line.raw_text.to_lowercase().replace('’', "'");
            let tokens = singo::words(&lyric);
            clues.len() >= 4 && tokens.windows(clues.len()).any(|part| part == clues)
        });
        if (!is_clue && (low == artist || (!title.is_empty() && low.contains(&title)))) || lyric_match {
            matches.push(track_text(&song.artist, &song.title));
        }
    }
    for song in singo::PICKS {
        let title = song.title.to_lowercase();
        let title_tokens = singo::words(&title);
        if (!is_clue && low == song.artist.to_lowercase()) || (!title_tokens.is_empty()
            && clues.windows(title_tokens.len()).any(|words| words == title_tokens)
            && (!is_clue || title_tokens.len() >= 3)) {
            let label = track_text(song.artist, song.title);
            if !matches.iter().any(|item| item.eq_ignore_ascii_case(&label)) {
                matches.push(label);
            }
        }
    }
    if !matches.is_empty() {
        matches.truncate(3);
        return BotReply::with_queries("这些歌曲和请求中的线索相符。选择候选即可搜歌入库。", matches);
    }
    if is_clue || singo::words(query).is_empty() {
        return BotReply::text("没能从本地资料确认歌曲。请提供歌名、歌手，或输入「搜 歌名」。");
    }
    BotReply::with_queries("点击下方按钮，用你提供的关键词搜歌。", vec![query.to_string()])
}

fn song_has_audio(song: &Song, media_dir: &Path) -> bool {
    song.mp3_path(media_dir).is_some_and(|path| path.is_file())
}

fn decode_song_cli_response(stdout: &[u8], success: bool) -> Result<serde_json::Value, String> {
    let bad_reply = || "搜歌助手没有返回有效结果。请重试，或检查项目中的 Python 环境。".to_owned();
    let stdout = std::str::from_utf8(stdout).map_err(|_| bad_reply())?;
    let value = stdout.trim_start_matches('\u{feff}').lines().rev().find_map(|line| {
        serde_json::from_str::<serde_json::Value>(line).ok().filter(|value| value["ok"].is_boolean())
    }).ok_or_else(bad_reply)?;
    if value["ok"] == false {
        return Err(value["error"].as_str().filter(|message| !message.trim().is_empty())
            .unwrap_or("搜歌助手未能完成处理。请重试。").to_owned());
    }
    if !success {
        return Err(bad_reply());
    }
    Ok(value)
}

static ACTIVE_CLI_PID: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);

fn kill_process_tree(pid: u32) {
    if pid == 0 {
        return;
    }
    let _ = Command::new("taskkill")
        .args(["/F", "/T", "/PID", &pid.to_string()])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .creation_flags(0x08000000)
        .status();
}

fn call_song_cli(base_dir: &Path, args: &[&str]) -> Result<serde_json::Value, String> {
    let script = base_dir.join("backend").join("cli_ingest.py");
    if !script.is_file() {
        return Err("找不到搜歌脚本。请将 SingLingo.exe 放在完整项目目录中。".into());
    }
    let py = resolve_python(base_dir);
    let mut child = Command::new(py)
        .arg(script)
        .args(args)
        .env("PYTHONIOENCODING", "utf-8")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .creation_flags(0x0800_4000) // CREATE_NO_WINDOW | BELOW_NORMAL_PRIORITY_CLASS
        .spawn()
        .map_err(|_| "无法启动搜歌助手。请检查 Python 是否已安装。".to_owned())?;
    assign_child_to_job(&child);
    let pid = child.id();
    ACTIVE_CLI_PID.store(pid, std::sync::atomic::Ordering::SeqCst);
    let mut stdout_pipe = child.stdout.take();
    let stdout_handle = std::thread::spawn(move || {
        let mut buf = Vec::new();
        if let Some(mut out) = stdout_pipe.take() {
            let _ = std::io::Read::read_to_end(&mut out, &mut buf);
        }
        buf
    });
    let timeout = if args.contains(&"--search-only") {
        std::time::Duration::from_secs(20)
    } else {
        std::time::Duration::from_secs(75)
    };
    let deadline = std::time::Instant::now() + timeout;
    let status = loop {
        match child.try_wait() {
            Ok(Some(st)) => break Some(st),
            Ok(None) => {
                if std::time::Instant::now() >= deadline {
                    kill_process_tree(pid);
                    let _ = child.kill();
                    let _ = child.wait();
                    ACTIVE_CLI_PID.store(0, std::sync::atomic::Ordering::SeqCst);
                    return Err("搜歌或下载超时，已自动中断以防卡死，请重试。".into());
                }
                std::thread::sleep(std::time::Duration::from_millis(100));
            }
            Err(_) => break None,
        }
    };
    ACTIVE_CLI_PID.store(0, std::sync::atomic::Ordering::SeqCst);
    let stdout_bytes = stdout_handle.join().unwrap_or_default();
    decode_song_cli_response(&stdout_bytes, status.is_some_and(|s| s.success()))
}

fn verified_search(base_dir: &Path, query: &str) -> BotReply {
    if !valid_track_query(query) {
        return BotReply::text("请输入歌名或歌手，最多 160 个字符。");
    }
    let response = match call_song_cli(base_dir, &["--search-only", query]) {
        Ok(value) => value,
        Err(message) => return BotReply::text(message),
    };
    let Ok(matches) = serde_json::from_value::<Vec<String>>(response["matches"].clone()) else {
        return BotReply::text("搜歌助手未返回候选列表。请重试。");
    };
    if matches.is_empty() {
        return BotReply::text("歌词来源没有返回匹配结果。可以补充歌手或核对歌名。");
    }
    BotReply::with_queries("歌词来源找到了这些候选。选择歌曲即可入库。", matches)
}

fn audio_message(available: bool) -> &'static str {
    if available { "有本地音频文件。" } else { "没有本地音频。" }
}

fn study_progress(settings: &AppSettings, log: &StudyLog) -> BotReply {
    let level = if settings.study_level.is_empty() { "未设置" } else { &settings.study_level };
    let plays: u64 = log.songs.values().map(|song| u64::from(song.plays)).sum();
    let played = log.songs.values().filter(|song| song.plays > 0).count();
    let lookups: u64 = log.words.values().map(|word| u64::from(word.count)).sum();
    BotReply::text(format!(
        "学习目标：{level}\n累计查过 {} 个不同单词，共 {lookups} 次。\n累计播放过 {played} 首歌，共 {plays} 次。\n输入「常查词」可复习高频生词。",
        log.words.len()
    ))
}

fn describe_library_tracks(songs: &[Song], media_dir: &Path, tracks: &[String]) -> BotReply {
    if tracks.is_empty() {
        return BotReply::text("你想核对哪首歌的入库和音频状态？");
    }
    let lines: Vec<_> = tracks.iter().map(|label| {
        let song = songs.iter().find(|song| track_text(&song.artist, &song.title).eq_ignore_ascii_case(label));
        match song {
            Some(song) => format!("{label}：已入库。{}", audio_message(song_has_audio(song, media_dir))),
            None => format!("{label}：曲库里没有这首歌。"),
        }
    }).collect();
    BotReply::text(lines.join("\n"))
}

fn select_tracks(candidates: &[String], selection: &[usize], all: bool) -> Option<Vec<String>> {
    if candidates.is_empty() || (!all && selection.is_empty()) {
        return None;
    }
    if all {
        return Some(candidates.to_vec());
    }
    let mut result = Vec::new();
    for index in selection {
        let track = index.checked_sub(1).and_then(|index| candidates.get(index))?;
        if !result.contains(track) {
            result.push(track.clone());
        }
    }
    Some(result)
}

fn find_song_idx_by_query(songs: &[Song], query: &str) -> Option<usize> {
    let q = query.trim().to_lowercase();
    if q.is_empty() {
        return None;
    }
    songs.iter().position(|s| {
        let full = track_text(&s.artist, &s.title).to_lowercase();
        s.title.to_lowercase() == q || full == q
    }).or_else(|| {
        songs.iter().position(|s| {
            let full = track_text(&s.artist, &s.title).to_lowercase();
            s.title.to_lowercase().contains(&q)
                || s.artist.to_lowercase().contains(&q)
                || full.contains(&q)
        })
    })
}

fn align_action_buttons(title: &str, has_plus: bool, has_audio: bool) -> Vec<SuggestedAction> {
    if !has_audio {
        return if has_plus {
            vec![
                SuggestedAction {
                    label: "下载并补齐音频".to_string(),
                    cmd: format!("给 {title} 下载音频"),
                },
                SuggestedAction {
                    label: "补齐全部缺失音频".to_string(),
                    cmd: "补齐全部缺失音频".to_string(),
                },
            ]
        } else {
            Vec::new()
        };
    }
    let mut actions = vec![SuggestedAction {
        label: "整首重打时间轴".to_string(),
        cmd: format!("给 {title} 整首重打时间轴"),
    }];
    if has_plus {
        actions.insert(0, SuggestedAction {
            label: "换一个歌词版本".to_string(),
            cmd: format!("给 {title} 换一个歌词版本"),
        });
        actions.push(SuggestedAction {
            label: "换一个音频版本".to_string(),
            cmd: format!("给 {title} 换一个音频版本"),
        });
    }
    actions
}

fn parse_deterministic_align_cmd(raw: &str) -> Option<(&'static str, Option<String>)> {
    let norm = normalize_user_intent(raw);
    match norm.as_str() {
        "补齐全部缺失音频" | "检查并补齐缺失音频" | "补齐缺失音频" => {
            return Some(("repair_all", None));
        }
        "整首重打时间轴" | "听整首歌重新打歌词时间轴" | "重新打歌词时间轴" => {
            return Some(("retime", None));
        }
        "换一个歌词版本" | "换一个更匹配的歌词版本" | "换更匹配的歌词版本" => {
            return Some(("replace_lyrics", None));
        }
        "换一个音频版本" | "换一个更匹配的音频版本" | "换更匹配的音频版本" | "重新下载音频" => {
            return Some(("replace_audio", None));
        }
        "听音对齐" | "自动对齐歌词" | "检查歌词对齐" => {
            return Some(("smart", None));
        }
        _ => {}
    }
    if let Some(rest) = norm.strip_prefix("给 ").or_else(|| norm.strip_prefix("给")) {
        for (suffix, mode) in [
            ("换一个歌词版本", "replace_lyrics"),
            ("整首重打时间轴", "retime"),
            ("换一个音频版本", "replace_audio"),
            ("下载音频", "replace_audio"),
            ("补齐音频", "replace_audio"),
        ] {
            if let Some(song_q) = rest.strip_suffix(suffix).map(str::trim).filter(|s| !s.is_empty()) {
                return Some((mode, Some(song_q.to_string())));
            }
        }
    }
    if let Some(rest) = norm.strip_prefix("检查 ").or_else(|| norm.strip_prefix("检查")) {
        if let Some(song_q) = rest.strip_suffix("的歌词对齐").map(str::trim).filter(|s| !s.is_empty()) {
            return Some(("smart", Some(song_q.to_string())));
        }
    }
    None
}

fn execute_align_for_target(
    app: &tauri::AppHandle,
    state: &State<'_, Mutex<AppState>>,
    query: Option<&str>,
    mode: &str,
) -> BotReply {
    if mode == "repair_all" {
        return match run_repair_audio_sync(app, None, true) {
            Ok(msg) => BotReply::text(msg),
            Err(e) => BotReply::text(format!("音频检查与补齐未完成：{e}")),
        };
    }
    let (base_dir, song_id, title, has_audio) = {
        let mut st = state.lock().unwrap_or_else(|e| e.into_inner());
        let target_idx = match query.map(str::trim).filter(|q| !q.is_empty()) {
            Some(q) => {
                let Some(idx) = find_song_idx_by_query(&st.songs, q) else {
                    return BotReply::text(format!("曲库里没找到《{q}》，请核对歌名或先搜歌入库。"));
                };
                idx
            }
            None => {
                let Some(idx) = st.current_idx else {
                    return BotReply::text("请先选择一首歌曲，或直接说明要校准的歌名。");
                };
                idx
            }
        };
        if st.current_idx != Some(target_idx) {
            let keep_playing = st.audio.is_playing;
            st.load_song_inner(target_idx, keep_playing);
            let snap = st.snapshot(is_lyrics_visible(app));
            let _ = app.emit("state-changed", snap);
        }
        let s = &st.songs[target_idx];
        let has_audio = song_has_audio(s, &st.media_dir);
        (st.base_dir.clone(), s.id.clone(), s.title.clone(), has_audio)
    };
    let has_plus = has_plus_pack(&base_dir);
    if !has_audio {
        if matches!(mode, "replace_audio" | "download_audio") {
            return match run_repair_audio_sync(app, Some(&song_id), false) {
                Ok(msg) => {
                    let now_has_audio = state
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .songs
                        .iter()
                        .find(|s| s.id == song_id)
                        .is_some_and(|s| s.mp3_path(&base_dir.join("media")).is_some());
                    BotReply {
                        suggested_actions: align_action_buttons(&title, has_plus, now_has_audio),
                        ..BotReply::text(msg)
                    }
                }
                Err(e) => BotReply {
                    suggested_actions: align_action_buttons(&title, has_plus, false),
                    ..BotReply::text(format!("音频下载未完成：{e}"))
                },
            };
        }
        let msg = if has_plus {
            format!("《{title}》当前没有本地音频文件，无法对齐歌词。点击下方按钮可直接重新下载补齐。")
        } else {
            format!("《{title}》当前没有本地音频文件，无法对齐歌词。当前为开源纯净版，请前往「曲库 → 导入本地 MP3/LRC」补齐音频，或导入 Plus 加强包。")
        };
        return BotReply {
            suggested_actions: align_action_buttons(&title, has_plus, false),
            ..BotReply::text(msg)
        };
    }
    match run_media_align_sync(app, &song_id, mode) {
        Ok(msg) => BotReply {
            suggested_actions: align_action_buttons(&title, has_plus, true),
            ..BotReply::text(msg)
        },
        Err(e) => BotReply {
            suggested_actions: align_action_buttons(&title, has_plus, true),
            ..BotReply::text(format!("对齐未完成：{e}"))
        },
    }
}

fn unsupported_feature_reply(request_summary: &str, has_plus: bool) -> BotReply {
    let summary = request_summary.trim();
    if !has_plus && (summary.contains("搜歌") || summary.contains("下载") || summary.contains("音频") || summary.contains("歌词")) {
        return BotReply::text(
            "当前运行的是开源纯净版（未安装 Plus 加强包），不具备联网搜歌与下载音频的脚本。\n你可以前往「曲库」导入本地 MP3/WAV/M4A + LRC，或在「设置 → 扩展组件包」导入加强包后使用。",
        );
    }
    BotReply::text(format!(
        "SingLingo 目前不具备「{}」这个功能的脚本。\n我目前能真实执行的操作只有：英语单词/歌词讲解、生词小考、推荐未入库歌曲、播停切歌/倍速/循环控制、歌词偏移微调与 AI 听音时间轴对齐{}。",
        if summary.is_empty() { "该项操作" } else { summary },
        if has_plus { "、以及搜歌入库与缺失音频补齐" } else { "" }
    ))
}

fn apply_chat_action(
    app: &tauri::AppHandle,
    state: &State<'_, Mutex<AppState>>,
    action: Action,
    history: &[ChatTurn],
    candidates: &[String],
) -> BotReply {
    let mut st = state.lock().unwrap_or_else(|e| e.into_inner());
    if st.settings.ai_mode != "api" {
        return BotReply::text("对话模式已切换。请在当前模式继续。");
    }
    match action {
        Action::RecommendSongs(options) => recommend_from_catalog(&st.songs, &st.log, &st.settings, &options, history),
        Action::FindSong { query } => {
            if let Some(idx) = find_song_idx_by_query(&st.songs, &query) {
                let title = st.songs[idx].title.clone();
                let artist = st.songs[idx].artist.clone();
                return BotReply {
                    suggested_actions: vec![
                        SuggestedAction { label: "播放这首歌".into(), cmd: format!("播放 {title}") },
                        SuggestedAction { label: "AI 听音检查对齐".into(), cmd: format!("检查 {title} 的歌词对齐") },
                        SuggestedAction { label: "换一个歌词版本".into(), cmd: format!("给 {title} 换一个歌词版本") },
                    ],
                    ..BotReply::text(format!("《{title}》— {artist} 已在你的曲库中，无需重复入库。你想播放它还是校准它的歌词？"))
                };
            }
            let result = find_song_candidates(&st.songs, &query, false);
            if result.suggested_queries != [query.trim()] {
                return result;
            }
            let base_dir = st.base_dir.clone();
            drop(st);
            verified_search(&base_dir, query.trim())
        }
        Action::FindSongByLyric { query } => find_song_candidates(&st.songs, &query, true),
        Action::Capabilities {} => BotReply::text(singo::CAPABILITIES),
        Action::StudyProgress {} => study_progress(&st.settings, &st.log),
        Action::DeleteSong { query } => {
            let target_idx = match query.as_deref().map(str::trim).filter(|q| !q.is_empty()) {
                Some(q) => find_song_idx_by_query(&st.songs, q),
                None => st.current_idx,
            };
            let Some(idx) = target_idx else {
                return BotReply::text("曲库里没找到要删除的歌曲，请说明完整歌名。");
            };
            match delete_song_inner(app, &mut st, idx) {
                Ok((msg, snap)) => {
                    drop(st);
                    let _ = app.emit("songs-updated", ());
                    let _ = app.emit("library-updated", ());
                    let _ = app.emit("state-changed", snap);
                    BotReply::text(format!("🗑️ {msg}"))
                }
                Err(e) => BotReply::text(format!("删除失败：{e}")),
            }
        }
        Action::PlaySong { query } => {
            let Some(idx) = find_song_idx_by_query(&st.songs, &query) else {
                return BotReply::text(format!("曲库里没找到《{query}》，需要我帮你搜歌并入库吗？"));
            };
            let title = st.songs[idx].title.clone();
            let artist = st.songs[idx].artist.clone();
            st.load_song_inner(idx, true);
            let snap = st.snapshot(is_lyrics_visible(app));
            drop(st);
            let _ = app.emit("state-changed", snap);
            BotReply::with_actions(
                format!("▶️ 已切换并开始播放：《{title}》— {artist}"),
                vec![("讲解当前句", "__explain_line__"), ("暂停", "暂停"), ("调慢一点", "调慢一点")],
            )
        }
        Action::PlaybackControl { action, speed, loop_mode } => {
            let reply = match action.as_str() {
                "play" => {
                    st.audio.resume();
                    st.record_current_play();
                    "▶️ 已继续播放。".to_string()
                }
                "pause" => {
                    st.audio.pause();
                    "⏸️ 已暂停播放。".to_string()
                }
                "next" => {
                    st.next_song_inner();
                    let title = st.current_song().map(|s| s.title.clone()).unwrap_or_else(|| "未知歌曲".into());
                    format!("⏭️ 已切到下一首：《{title}》")
                }
                "prev" => {
                    st.prev_song_inner();
                    let title = st.current_song().map(|s| s.title.clone()).unwrap_or_else(|| "未知歌曲".into());
                    format!("⏮️ 已回到上一首：《{title}》")
                }
                "set_speed" => {
                    let spd = speed.unwrap_or(1.0).clamp(0.5, 1.5);
                    st.audio.set_speed(spd);
                    st.settings.playback_speed = spd;
                    st.settings.save(&st.media_dir);
                    format!("⚡ 播放速度已设为 {:.2}x。", spd)
                }
                "set_loop" => {
                    let mode = loop_mode.as_deref().unwrap_or("list");
                    if !matches!(mode, "list" | "single" | "sentence" | "shuffle") {
                        return BotReply::text("不支持的循环模式，可选：列表循环、单曲循环、单句循环、随机播放。");
                    }
                    st.change_loop_mode(mode);
                    let label = match mode {
                        "single" => "单曲循环",
                        "sentence" => "单句循环",
                        "shuffle" => "随机播放",
                        _ => "列表循环",
                    };
                    format!("🔁 播放模式已切换为：{label}")
                }
                _ => return BotReply::text("未识别的播放控制指令。"),
            };
            let snap = st.snapshot(is_lyrics_visible(app));
            drop(st);
            let _ = app.emit("state-changed", snap);
            BotReply::text(reply)
        }
        Action::AdjustLyricTiming { query, delta_ms, reset } => {
            let target_idx = match query.as_deref().map(str::trim).filter(|q| !q.is_empty()) {
                Some(q) => {
                    let Some(idx) = find_song_idx_by_query(&st.songs, q) else {
                        return BotReply::text(format!("曲库里没找到《{q}》，请核对歌名。"));
                    };
                    idx
                }
                None => {
                    let Some(idx) = st.current_idx else {
                        return BotReply::text("请先选择一首歌曲，再调节歌词时间轴。");
                    };
                    idx
                }
            };
            if st.current_idx != Some(target_idx) {
                let keep_playing = st.audio.is_playing;
                st.load_song_inner(target_idx, keep_playing);
            }
            let song = st.songs[target_idx].clone();
            if !song.has_timed_lyrics() {
                return BotReply::text(format!("《{}》没有时间轴歌词，无法微调偏移；你可以让我为它更换歌词版本或整首重打时间轴。", song.title));
            }
            let offset = if reset {
                0
            } else {
                (st.lyric_offset(&song) + delta_ms.unwrap_or(0)).clamp(-30_000, 30_000)
            };
            let line = line_at_position(&song.analysis.lines, st.audio.position_ms(), offset);
            let mut settings = st.settings.clone();
            if offset == 0 {
                settings.lyric_offsets_ms.remove(&song.id);
            } else {
                settings.lyric_offsets_ms.insert(song.id.clone(), offset);
            }
            if let Err(e) = settings.try_save(&st.media_dir) {
                return BotReply::text(format!("保存歌词偏移失败：{e}"));
            }
            st.settings = settings;
            st.active_line_idx = line;
            let snap = st.snapshot(is_lyrics_visible(app));
            drop(st);
            let _ = app.emit("state-changed", snap);
            let msg = if offset == 0 {
                format!("⏱️ 已将《{}》的歌词时间轴重置为 0 秒。", song.title)
            } else {
                format!("⏱️ 已将《{}》的歌词偏移调整为 {:+.2} 秒。", song.title, f64::from(offset) / 1000.0)
            };
            BotReply::text(msg)
        }
        Action::AlignSongMedia { query, mode } => {
            drop(st);
            let m = mode.as_deref().unwrap_or("smart");
            execute_align_for_target(app, state, query.as_deref(), m)
        }
        Action::RepairMissingAudio { query, all_missing } => {
            let target_id = query
                .as_deref()
                .map(str::trim)
                .filter(|q| !q.is_empty())
                .and_then(|q| find_song_idx_by_query(&st.songs, q))
                .map(|idx| st.songs[idx].id.clone());
            let base_dir = st.base_dir.clone();
            drop(st);
            if !has_plus_pack(&base_dir) {
                return unsupported_feature_reply("在线下载缺失音频", false);
            }
            match run_repair_audio_sync(app, target_id.as_deref(), all_missing) {
                Ok(msg) => BotReply::text(msg),
                Err(e) => BotReply::text(format!("音频补齐未完成：{e}")),
            }
        }
        Action::StartVocabQuiz {} => {
            let q_opt = st.quiz_question();
            drop(st);
            if let Some(q) = q_opt {
                let _ = app.emit("show-quiz", q);
                BotReply::text("🎲 已为你打开生词小考卡片，可以在主窗口作答！")
            } else {
                BotReply::text("当前生词本里还没有带释义的生词。先悬停查询几个歌词生词，再点击「生词 → 随堂小考」。")
            }
        }
        Action::UnsupportedFeature { request_summary } => {
            let has_plus = has_plus_pack(&st.base_dir);
            drop(st);
            unsupported_feature_reply(&request_summary, has_plus)
        }
        Action::LibraryStatus { query } => {
            let named: Vec<_> = query.as_deref().filter(|name| !name.trim().is_empty()).map(|name| {
                let name = name.trim();
                let mut matches: Vec<_> = st.songs.iter().filter(|song| song.title.eq_ignore_ascii_case(name)
                    || song.artist.eq_ignore_ascii_case(name)
                    || track_text(&song.artist, &song.title).eq_ignore_ascii_case(name))
                    .take(5)
                    .map(|song| track_text(&song.artist, &song.title)).collect();
                if matches.is_empty() {
                    matches.push(name.to_owned());
                }
                matches
            }).unwrap_or_default();
            if named.is_empty() && candidates.is_empty() {
                if st.songs.is_empty() {
                    return BotReply::text("你的曲库目前还是空的。");
                }
                let has_plus = has_plus_pack(&st.base_dir);
                let mut ok_count = 0usize;
                let mut missing: Vec<String> = Vec::new();
                for s in &st.songs {
                    let label = track_text(&s.artist, &s.title);
                    if song_has_audio(s, &st.media_dir) {
                        ok_count += 1;
                    } else {
                        missing.push(label);
                    }
                }
                let mut msg = format!("曲库共 {} 首歌曲：{} 首本地音频正常，{} 首缺少本地音频。", st.songs.len(), ok_count, missing.len());
                if !missing.is_empty() {
                    msg.push_str("\n以下歌曲目前缺少本地音频：\n• ");
                    msg.push_str(&missing.join("\n• "));
                }
                let actions = if !missing.is_empty() && has_plus {
                    vec![SuggestedAction {
                        label: "一键补齐全部缺失音频".into(),
                        cmd: "补齐全部缺失音频".into(),
                    }]
                } else {
                    Vec::new()
                };
                return BotReply {
                    suggested_actions: actions,
                    ..BotReply::text(msg)
                };
            }
            describe_library_tracks(&st.songs, &st.media_dir, if named.is_empty() { candidates } else { &named })
        }
        Action::AddSongs { selection, all } => {
            let Some(tracks) = select_tracks(candidates, &selection, all) else {
                return BotReply::text("你想把哪几首歌加入曲库？可以按候选顺序选，也可以把歌名发给我。");
            };
            let reply = format!("请确认加入曲库的歌曲。确认后我会尝试获取歌词和音频。\n{}", tracks.join("\n"));
            BotReply {
                pending_import_id: Some(st.pending_chat_import.stage(tracks)),
                ..BotReply::text(reply)
            }
        }
    }
}

fn bot_command_sync(
    app: &tauri::AppHandle,
    state: &State<'_, Mutex<AppState>>,
    ai: &State<'_, Mutex<AiWorkerState>>,
    cmd: &str,
    history: &[ChatTurn],
) -> BotReply {
    state.lock().unwrap_or_else(|e| e.into_inner()).pending_chat_import.clear();
    let trimmed = cmd.trim();
    if trimmed.is_empty() {
        return BotReply::with_actions(
            "你可以直接点下面的常用功能，或输入歌名/英语问题：",
            vec![
                ("讲解当前句", "__explain_line__"),
                ("推荐一首歌", "推荐"),
                ("查看生词记录", "我的生词"),
                ("调慢语速", "调慢一点"),
                ("打开设置 / API", "__open_settings__"),
            ],
        );
    }

    if trimmed.chars().count() > 800 {
        return BotReply::text("请把问题缩短到 800 字符以内。");
    }

    let low_cmd = trimmed.to_lowercase();
    if let Some(query) = singo::explicit_song_search(trimmed) {
        let base = state.lock().unwrap_or_else(|e| e.into_inner()).base_dir.clone();
        return verified_search(&base, query);
    }
    if let Some((align_mode, song_q)) = parse_deterministic_align_cmd(trimmed) {
        return execute_align_for_target(app, state, song_q.as_deref(), align_mode);
    }

    let mut st = state.lock().unwrap_or_else(|error| error.into_inner());
    if let Some(script_reply) = handle_flexible_script_intent(&app, &mut st, trimmed) {
        return script_reply;
    }
    if matches!(trimmed.trim_end_matches(['？', '?', '。']), "我的学习档案" | "我的学习水平" | "我的英语水平" | "学习档案" | "查看学习档案" | "水平建议") {
        let settings = &st.settings;
        let level = if settings.study_level.is_empty() { "未设置" } else { &settings.study_level };
        let mut text = format!("学习级别：{level}。你可以在「设置 → 学习档案」里修改。");
        for advice in [practice_advice(level, &st.log, &st.dict), ielts_advice(&settings.study_ielts)].into_iter().flatten() {
            if advice.level != level { text.push_str(&format!("\n{}", advice.reason)); }
        }
        return BotReply::text(text);
    }
    if singo::song_vocabulary_question(trimmed) {
        let Some(song) = st.current_idx.and_then(|index| st.songs.get(index)) else {
            return BotReply::text("请先在歌词页选一首歌，我会根据它的词汇分布说明。");
        };
        let words = singo::words(trimmed);
        let detail = song.analysis.lines.iter().flat_map(|line| &line.tokens)
            .find(|token| token.kind == "word" && words.iter().any(|word| token.text.eq_ignore_ascii_case(word)))
            .map(|token| {
                let focus = token.focus_for(&st.settings.study_level, song.analysis.vocabulary.level);
                let review = if token.needs_review(&st.log) { "近期查过多次或在练习中答错，所以也标为待复习。" } else { "" };
                let detail = match (token.cefr.as_str(), focus) {
                    ("UNLISTED", _) => format!("{} 在本地词表中未分级。", token.text),
                    (level, true) => format!("{} 的词表等级是 {level}，高于当前标注所用的级别。", token.text),
                    (level, false) => format!("{} 的词表等级是 {level}。", token.text),
                };
                format!("{detail}{review}\n\n")
            }).unwrap_or_default();
        return BotReply::text(format!("{detail}《{}》\n{}", song.title,
            song.analysis.vocabulary_report(&st.settings.study_level, &st.log)));
    }
    if st.settings.ai_mode == "off" {
        if let Some(reply) = singo::help_reply(trimmed) {
            return BotReply::text(reply);
        }
    }
    if trimmed == "学习进度" || trimmed.contains("我的学习进度") {
        return study_progress(&st.settings, &st.log);
    }
    if matches!(low_cmd.as_str(), "搜" | "搜歌" | "search") {
        return BotReply::text("输入「搜 歌名」或「搜 歌手 - 歌名」。");
    }
    if st.settings.ai_mode == "off" {
        if let Some(query) = singo::search_request(trimmed) {
            return prepare_search(&st.songs, query);
        }
    }
    let request = trimmed.strip_prefix("请").unwrap_or(trimmed).trim_start();
    let request = request.strip_prefix("帮我").unwrap_or(request).trim_start();
    if st.settings.ai_mode == "off" && ((request.starts_with("推荐")
        && (request.contains('歌') || singo::level_in(request).is_some())) || low_cmd.starts_with("recommend ")) {
        return recommend_for_chat(&st.songs, &st.log, &st.settings, &low_cmd);
    }
    if st.settings.ai_mode == "off" {
        if let Some(note) = singo::study_note(trimmed, history) {
            return BotReply::text(note);
        }
    }
    if matches!(request, "关闭小考" | "关掉小考") {
        st.settings.quiz_enabled = false;
        st.settings.save(&st.media_dir);
        return BotReply::text("✅ Singo 已为你关闭「生词主动小考」。");
    }
    if matches!(request, "开启小考" | "打开小考") {
        st.settings.quiz_enabled = true;
        st.settings.save(&st.media_dir);
        return BotReply::text("✅ Singo 已开启「生词主动小考」。");
    }
    if matches!(request, "单句循环" | "单曲循环" | "随机播放" | "列表循环") {
        let m = if request.contains("单句") { "sentence" } else if request.contains("单曲") { "single" } else if request.contains("随机") { "shuffle" } else { "list" };
        st.change_loop_mode(m);
        let snap = st.snapshot(is_lyrics_visible(&app));
        let _ = app.emit("state-changed", snap);
        return BotReply::text(format!("✅ 播放模式已切换为：{request}"));
    }

    if trimmed == "推荐" {
        let target = &st.settings.study_level;
        if let Some((rec, reason)) = recommend_song(&st.songs, &st.log, target) {
            let rec_id = rec.id.clone();
            let title = rec.title.clone();
            let artist = rec.artist.clone();
            let badge = rec.level_badge();
            let grammar = rec.grammar_focus.clone();
            if let Some(idx) = st.songs.iter().position(|x| x.id == rec_id) {
                st.load_song_inner(idx, true);
                let playback = if st.audio.is_playing { "已开始播放。" } else { "已选中。音频不可用。" };
                let msg = format!(
                    "✨ 为你推荐：《{}》— {} ({})\n💡 {}\n🎯 语法重点：{}\n{}",
                    title,
                    artist,
                    badge,
                    reason,
                    if grammar.is_empty() { "未标注" } else { &grammar },
                    playback
                );
                return BotReply {
                    reply: msg,
                    action_song_idx: Some(idx),
                    songs_updated: false,
                    suggested_queries: Vec::new(),
                    suggested_actions: Vec::new(),
                    pending_import_id: None,
                };
            }
        }
        return recommend_for_chat(&st.songs, &st.log, &st.settings, trimmed);
    }

    if trimmed == "随机" {
        if !st.songs.is_empty() {
            let next = st.current_idx.map(|i| (i + 1) % st.songs.len()).unwrap_or(0);
            let title = st.songs[next].title.clone();
            st.load_song_inner(next, true);
            return BotReply {
                reply: format!("🔀 已切换至：《{}》", title),
                action_song_idx: Some(next),
                songs_updated: false,
                suggested_queries: Vec::new(),
                suggested_actions: Vec::new(),
                pending_import_id: None,
            };
        }
    }

    if matches!(trimmed, "常查词" | "生词" | "生词记录" | "我的生词" | "查词记录") {
        let top = st.log.top_words(6);
        let msg = if top.is_empty() {
            "📖 还没有生词记录。悬停歌词单词可开始记录。".to_string()
        } else {
            let items: Vec<String> = top
                .iter()
                .map(|w| format!("• {} ({}次) {}", w.word, w.count, w.zh))
                .collect();
            format!("📖 你最常查的单词：\n{}", items.join("\n"))
        };
        return BotReply::text(msg);
    }

    let active_lyric = st.current_idx.and_then(|index| st.songs.get(index))
        .is_some_and(|song| song.analysis.lines.get(st.active_line_idx).is_some());
    let mut dictionary_hint = None;
    if let Some(term) = singo::dictionary_term(trimmed) {
        let term = term.trim().to_lowercase();
        if let Some(entry) = st.dict.get_local(&term, &term).or_else(|| st.dict.oxford.get(&term).cloned()) {
            let media_dir = st.media_dir.clone();
            if st.log.record_hover(&media_dir, &term, &term, &entry.zh_explain, &entry.phonetic, "") {
                let _ = app.emit("lyrics-profile-updated", ());
            }
            let entry_text = format!("{} {} {}\n{}\n{}", entry.word, entry.phonetic, entry.cefr, entry.zh_explain, entry.definition);
            if !active_lyric || trimmed.starts_with("查词 ") || st.settings.ai_mode == "off" {
                return BotReply::text(entry_text.trim());
            }
            dictionary_hint = Some(entry_text);
        } else if trimmed.starts_with("查词 ") {
            return BotReply::text("本地词典没有查到该词。请试一下单词原形。");
        }
    }

    let wants_lyric = ["讲这句", "这句歌词", "当前歌词", "翻译这句", "这句怎么"]
        .iter().any(|term| trimmed.contains(term));
    let song = st.current_idx.and_then(|index| st.songs.get(index));
    let line = song.and_then(|song| song.analysis.lines.get(st.active_line_idx));
    let phrase_hints = phrase_notes(trimmed);
    if wants_lyric && line.is_none() && phrase_hints.is_empty() && singo::words(trimmed).len() < 3 {
        return BotReply::text("当前没有歌词可讲。请先选一首有歌词的歌。");
    }
    let lyric_hint = if phrase_hints.is_empty() {
        line.map(|line| explain_line_fast(
            line, song.map_or("", |song| song.grammar_focus.as_str()), &st.settings.study_level,
            song.and_then(|song| song.analysis.vocabulary.level),
        ))
    } else {
        Some(phrase_hints.join("\n"))
    };
    let song_title = song.map(|song| track_text(&song.artist, &song.title));
    let line_text = line.map(|line| line.raw_text.clone());
    let mut candidates = recent_track_candidates(history);
    candidates.retain(|cand| {
        !st.songs.iter().any(|local| track_text(&local.artist, &local.title).eq_ignore_ascii_case(cand))
    });
    let ai_mode = st.settings.ai_mode.clone();
    let level = st.settings.study_level.clone();
    let profile = build_user_profile_summary(&st.settings, &st.log, &st.songs);
    let library_summary = if st.songs.is_empty() {
        "（空）".to_string()
    } else {
        st.songs
            .iter()
            .take(35)
            .enumerate()
            .map(|(i, s)| {
                let dur_txt = s
                    .duration
                    .filter(|d| *d > 0.0)
                    .map(|d| format!(", 歌词{}s", d.round() as i32))
                    .unwrap_or_default();
                let audio_tag = if song_has_audio(s, &st.media_dir) { "" } else { ", 缺本地音频" };
                format!("{}. {} — {} ({}{}{})", i + 1, s.title, s.artist, s.level_badge(), dur_txt, audio_tag)
            })
            .collect::<Vec<_>>()
            .join("；")
    };
    let playback_summary = format!(
        "语速 {:.2}x，循环模式 {}，当前歌词偏移 {:+.2}s",
        st.audio.speed,
        st.settings.loop_mode,
        song.map(|s| f64::from(st.lyric_offset(s)) / 1000.0).unwrap_or(0.0)
    );
    if trimmed == "讲这句" {
        if let Some(reference) = &lyric_hint {
            return BotReply::text(reference.clone());
        }
    }
    let fallback = lyric_hint.clone().filter(|_| wants_lyric || !phrase_hints.is_empty())
        .or_else(|| dictionary_hint.clone());
    let grammar_hint = singo::grammar_reference(trimmed, history).map(str::to_owned);
    let fallback = fallback.or_else(|| grammar_hint.clone());
    let reference = [dictionary_hint, lyric_hint].into_iter().flatten().collect::<Vec<_>>().join("\n");
    drop(st);

    let _ai_guard = InteractiveAiGuard::acquire();
    let mut worker = ai.lock().unwrap_or_else(|e| e.into_inner());
    if worker.capability(&ai_mode) != "conversation" {
        return BotReply::text(fallback.unwrap_or_else(|| "当前可用搜歌、查词和伴学按钮。对话能力见「设置」。".into()));
    }

    let req = serde_json::json!({
        "cmd": "chat",
        "tool_protocol": 1,
        "query": trimmed,
        "song": song_title.unwrap_or_else(|| "（当前未播放）".to_string()),
        "line": line_text,
        "reference": reference,
        "grammar_reference": grammar_hint,
        "playback": playback_summary,
        "library": library_summary,
        "level": level,
        "profile": profile,
        "history": history,
        "candidates": candidates,
    });
    let response = worker.call_json(&req);
    if response.is_none() {
        worker.stop();
    }
    drop(worker);
    if let Some(resp) = response {
        if resp.get("ok").and_then(|v| v.as_bool()) == Some(true) {
            if state.lock().unwrap_or_else(|e| e.into_inner()).settings.ai_mode != "api" {
                return BotReply::text("对话模式已切换。请在当前模式继续。");
            }
            if let Some(action) = resp.get("action").cloned() {
                let Ok(action) = serde_json::from_value(action) else {
                    return BotReply::text("我没能识别这次操作的参数。请说明要处理的歌曲或条件。");
                };
                return apply_chat_action(app, state, action, history, &candidates);
            }
            if let Some(reply) = resp.get("reply").and_then(|v| v.as_str()).filter(|v| !v.trim().is_empty()) {
                if resp["app_reply"] == true {
                    return BotReply::text(reply);
                }
                let footer = if resp["tools_enabled"] == false {
                    "AI 生成 · 此回复未执行曲库操作"
                } else {
                    "AI 生成 · 可对照词典或歌词核实"
                };
                return BotReply::text(format!("{reply}\n\n{footer}"));
            }
        } else if let Some(err) = resp.get("error").and_then(|v| v.as_str()).filter(|s| !s.trim().is_empty()) {
            return BotReply::text(format!("⚠️ AI 服务请求未完成（{err}），本次未执行曲库操作，请稍后重试。"));
        }
    }

    BotReply::text(fallback.unwrap_or_else(|| "AI 服务暂时繁忙或未返回有效回复，请稍后重试。".into()))
}

#[derive(Serialize)]
struct VocabItem {
    lemma: String,
    word: String,
    phonetic: String,
    zh: String,
    song: String,
    count: u32,
    quiz_correct: u32,
    quiz_wrong: u32,
    mastered: bool,
}

#[tauri::command]
async fn get_vocab_list(state: State<'_, Mutex<AppState>>) -> Result<Vec<VocabItem>, String> {
    let st = state.lock().unwrap_or_else(|e| e.into_inner());
    let mut items: Vec<VocabItem> = st
        .log
        .words
        .values()
        .map(|w| VocabItem {
            lemma: w.lemma.clone(),
            word: w.word.clone(),
            phonetic: w.phonetic.clone(),
            zh: w.zh.clone(),
            song: w.song.clone(),
            count: w.count,
            quiz_correct: w.quiz_correct,
            quiz_wrong: w.quiz_wrong,
            mastered: w.mastered,
        })
        .collect();
    items.sort_by(|a, b| a.mastered.cmp(&b.mastered).then_with(|| b.count.cmp(&a.count)));
    Ok(items)
}

#[tauri::command]
async fn toggle_vocab_mastered(state: State<'_, Mutex<AppState>>, lemma: String) -> Result<bool, String> {
    let (res, to_save) = {
        let mut st = state.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(w) = st.log.words.get_mut(&lemma) {
            w.mastered = !w.mastered;
            let m = w.mastered;
            (m, Some((st.log.clone(), st.media_dir.clone())))
        } else {
            (false, None)
        }
    };
    if let Some((log, media_dir)) = to_save {
        log.save(&media_dir);
    }
    Ok(res)
}

#[tauri::command]
async fn delete_vocab_word(state: State<'_, Mutex<AppState>>, lemma: String) -> Result<bool, String> {
    let (removed, to_save) = {
        let mut st = state.lock().unwrap_or_else(|e| e.into_inner());
        let r = st.log.words.remove(&lemma).is_some();
        (r, r.then(|| (st.log.clone(), st.media_dir.clone())))
    };
    if let Some((log, media_dir)) = to_save {
        log.save(&media_dir);
    }
    Ok(removed)
}

#[derive(Clone, Serialize)]
struct ApiDiscoveryResult {
    base_url: String,
    models: Vec<String>,
    selected_model: String,
    provider_name: String,
}

fn normalize_api_root(raw: &str) -> String {
    let trimmed = raw.trim().trim_end_matches('/');
    trimmed
        .strip_suffix("/chat/completions")
        .unwrap_or(trimmed)
        .trim_end_matches('/')
        .to_string()
}

fn pick_preferred_model(models: &[String], prefer_free: bool) -> String {
    if prefer_free {
        let free_preferred = [
            "google/gemini-2.0-flash-exp:free",
            "deepseek/deepseek-chat-v3-0324:free",
            "deepseek/deepseek-r1:free",
            "meta-llama/llama-3.3-70b-instruct:free",
            "qwen/qwen3-32b:free",
        ];
        for p in free_preferred {
            if let Some(found) = models.iter().find(|m| m.eq_ignore_ascii_case(p)) {
                return found.clone();
            }
        }
        if let Some(any_free) = models.iter().find(|m| {
            let low = m.to_lowercase();
            low.ends_with(":free") && !low.contains("embed") && !low.contains("vision-only")
        }) {
            return any_free.clone();
        }
    }
    let preferred = [
        "google/gemini-2.5-flash",
        "google/gemini-2.0-flash-001",
        "openai/gpt-4o-mini",
        "gpt-4o-mini",
        "gpt-4.1-mini",
        "deepseek-chat",
        "gemini-3.8-flash",
        "gemini-3.5-flash",
        "gemini-3.5-flash-lite",
        "gemini-flash-latest",
        "gemini-2.5-flash",
        "gemini-2.0-flash",
        "qwen-plus",
        "qwen-turbo",
        "moonshot-v1-8k",
        "llama-3.3-70b-versatile",
    ];
    for p in preferred {
        if let Some(found) = models.iter().find(|m| m.eq_ignore_ascii_case(p) || m.ends_with(&format!("/{p}"))) {
            return found.clone();
        }
    }
    models
        .iter()
        .find(|m| {
            let low = m.to_lowercase();
            !low.contains("embed") && !low.contains("tts") && !low.contains("whisper") && !low.contains("dall-e")
        })
        .or_else(|| models.first())
        .cloned()
        .unwrap_or_default()
}

fn parse_ureq_error(err: ureq::Error) -> String {
    match err {
        ureq::Error::Status(code, resp) => {
            let body = resp.into_string().unwrap_or_default();
            let msg = serde_json::from_str::<serde_json::Value>(&body)
                .ok()
                .and_then(|v| v["error"]["message"].as_str().map(str::to_string))
                .unwrap_or_else(|| body.chars().take(120).collect());
            format!("HTTP {code}: {msg}")
        }
        ureq::Error::Transport(t) => format!("网络连接失败（{}）", t),
    }
}

fn probe_models_at(root: &str, api_key: &str) -> Result<Vec<String>, String> {
    let url = format!("{}/models", root.trim_end_matches('/'));
    let resp = ureq::get(&url)
        .set("Authorization", &format!("Bearer {}", api_key.trim()))
        .set("User-Agent", "SingLingo/1.0")
        .timeout(std::time::Duration::from_secs(10))
        .call()
        .map_err(parse_ureq_error)?;
    let json = resp.into_json::<serde_json::Value>().map_err(|e| e.to_string())?;
    let data = json
        .get("data")
        .and_then(|v| v.as_array())
        .ok_or_else(|| "接口未返回标准 models.data 列表".to_string())?;
    let mut models: Vec<String> = data
        .iter()
        .filter_map(|item| item.get("id").and_then(|v| v.as_str()))
        .map(|s| s.strip_prefix("models/").unwrap_or(s).trim().to_string())
        .filter(|s| !s.is_empty())
        .collect();
    models.sort();
    models.dedup();
    if models.is_empty() {
        Err("模型列表为空".to_string())
    } else {
        Ok(models)
    }
}

fn probe_google_native_models(api_key: &str) -> Result<Vec<String>, String> {
    let url = format!(
        "https://generativelanguage.googleapis.com/v1beta/models?key={}",
        api_key.trim()
    );
    let resp = ureq::get(&url)
        .set("User-Agent", "SingLingo/1.0")
        .timeout(std::time::Duration::from_secs(10))
        .call()
        .map_err(parse_ureq_error)?;
    let json = resp.into_json::<serde_json::Value>().map_err(|e| e.to_string())?;
    let arr = json
        .get("models")
        .and_then(|v| v.as_array())
        .ok_or_else(|| "Google 接口未返回 models 列表".to_string())?;
    let mut models: Vec<String> = arr
        .iter()
        .filter(|m| {
            m.get("supportedGenerationMethods")
                .and_then(|v| v.as_array())
                .is_none_or(|methods| methods.iter().any(|x| x.as_str() == Some("generateContent")))
        })
        .filter_map(|m| m.get("name").and_then(|v| v.as_str()))
        .map(|s| s.strip_prefix("models/").unwrap_or(s).trim().to_string())
        .filter(|s| !s.is_empty())
        .collect();
    models.sort();
    models.dedup();
    if models.is_empty() {
        Err("Google 模型列表为空".to_string())
    } else {
        Ok(models)
    }
}

fn discover_api_sync(api_key: &str, api_base_url: Option<&str>) -> Result<ApiDiscoveryResult, String> {
    let key = api_key.trim();
    if key.is_empty() {
        return Err("请先填入 API Key。".to_string());
    }
    let custom = api_base_url.map(normalize_api_root).unwrap_or_default();
    let is_google = custom.is_empty() && (key.starts_with("AIza") || key.starts_with("AQ."));
    let candidates: Vec<(&str, String)> = if !custom.is_empty() {
        vec![("自定义接口", custom)]
    } else if key.starts_with("sk-or-v1-") {
        vec![("OpenRouter", "https://openrouter.ai/api/v1".into())]
    } else if is_google {
        vec![("Google Gemini (AI Studio)", "https://generativelanguage.googleapis.com/v1beta/openai".into())]
    } else if key.starts_with("gsk_") {
        vec![("Groq", "https://api.groq.com/openai/v1".into())]
    } else {
        vec![
            ("OpenAI", "https://api.openai.com/v1".into()),
            ("DeepSeek", "https://api.deepseek.com/v1".into()),
            ("Moonshot / Kimi", "https://api.moonshot.cn/v1".into()),
            ("阿里云百炼 / Qwen", "https://dashscope.aliyuncs.com/compatible-mode/v1".into()),
            ("SiliconFlow", "https://api.siliconflow.cn/v1".into()),
        ]
    };
    let mut last_err = String::new();
    for (name, root) in candidates {
        let is_openrouter = key.starts_with("sk-or-v1-") || root.contains("openrouter.ai");
        match probe_models_at(&root, key) {
            Ok(models) => {
                let selected_model = pick_preferred_model(&models, is_openrouter);
                return Ok(ApiDiscoveryResult {
                    base_url: format!("{}/chat/completions", root.trim_end_matches('/')),
                    models,
                    selected_model,
                    provider_name: name.to_string(),
                });
            }
            Err(e) => {
                last_err = format!("{name}: {e}");
            }
        }
        if is_google {
            if let Ok(models) = probe_google_native_models(key) {
                let selected_model = pick_preferred_model(&models, false);
                return Ok(ApiDiscoveryResult {
                    base_url: "https://generativelanguage.googleapis.com/v1beta/openai/chat/completions".into(),
                    models,
                    selected_model,
                    provider_name: "Google Gemini (AI Studio)".to_string(),
                });
            }
        }
    }
    Err(format!("未能拉取模型列表（{last_err}）。如果是国内网络直连 Google AI Studio，可能需要开启系统代理或填写中转站地址。"))
}

fn sha256_bytes(data: &[u8]) -> [u8; 32] {
    const K: [u32; 64] = [
        0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4, 0xab1c5ed5,
        0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe, 0x9bdc06a7, 0xc19bf174,
        0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f, 0x4a7484aa, 0x5cb0a9dc, 0x76f988da,
        0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7, 0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967,
        0x27b70a85, 0x2e1b2138, 0x4d2c6dfc, 0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85,
        0xa2bfe8a1, 0xa81a664b, 0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070,
        0x19a4c116, 0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3,
        0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7, 0xc67178f2,
    ];
    let mut h: [u32; 8] = [
        0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a,
        0x510e527f, 0x9b05688c, 0x1f83d9ab, 0x5be0cd19,
    ];
    let mut msg = data.to_vec();
    let bit_len = (data.len() as u64).wrapping_mul(8);
    msg.push(0x80);
    while msg.len() % 64 != 56 {
        msg.push(0);
    }
    msg.extend_from_slice(&bit_len.to_be_bytes());
    for chunk in msg.chunks_exact(64) {
        let mut w = [0u32; 64];
        for i in 0..16 {
            w[i] = u32::from_be_bytes([chunk[i * 4], chunk[i * 4 + 1], chunk[i * 4 + 2], chunk[i * 4 + 3]]);
        }
        for i in 16..64 {
            let s0 = w[i - 15].rotate_right(7) ^ w[i - 15].rotate_right(18) ^ (w[i - 15] >> 3);
            let s1 = w[i - 2].rotate_right(17) ^ w[i - 2].rotate_right(19) ^ (w[i - 2] >> 10);
            w[i] = w[i - 16].wrapping_add(s0).wrapping_add(w[i - 7]).wrapping_add(s1);
        }
        let [mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut hh] = h;
        for i in 0..64 {
            let s1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
            let ch = (e & f) ^ ((!e) & g);
            let temp1 = hh.wrapping_add(s1).wrapping_add(ch).wrapping_add(K[i]).wrapping_add(w[i]);
            let s0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
            let maj = (a & b) ^ (a & c) ^ (b & c);
            let temp2 = s0.wrapping_add(maj);
            hh = g;
            g = f;
            f = e;
            e = d.wrapping_add(temp1);
            d = c;
            c = b;
            b = a;
            a = temp1.wrapping_add(temp2);
        }
        for (slot, val) in h.iter_mut().zip([a, b, c, d, e, f, g, hh]) {
            *slot = slot.wrapping_add(val);
        }
    }
    let mut out = [0u8; 32];
    for (i, word) in h.iter().enumerate() {
        out[i * 4..i * 4 + 4].copy_from_slice(&word.to_be_bytes());
    }
    out
}

fn base64url_no_pad(bytes: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";
    let mut out = String::with_capacity((bytes.len() * 4).div_ceil(3));
    let mut i = 0;
    while i < bytes.len() {
        let b0 = bytes[i] as u32;
        let b1 = if i + 1 < bytes.len() { bytes[i + 1] as u32 } else { 0 };
        let b2 = if i + 2 < bytes.len() { bytes[i + 2] as u32 } else { 0 };
        let triple = (b0 << 16) | (b1 << 8) | b2;
        out.push(TABLE[((triple >> 18) & 0x3f) as usize] as char);
        out.push(TABLE[((triple >> 12) & 0x3f) as usize] as char);
        if i + 1 < bytes.len() {
            out.push(TABLE[((triple >> 6) & 0x3f) as usize] as char);
        }
        if i + 2 < bytes.len() {
            out.push(TABLE[(triple & 0x3f) as usize] as char);
        }
        i += 3;
    }
    out
}

fn pkce_s256_challenge(verifier: &str) -> String {
    base64url_no_pad(&sha256_bytes(verifier.as_bytes()))
}

fn make_pkce_verifier() -> String {
    static SEQ: AtomicUsize = AtomicUsize::new(1);
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let seq = SEQ.fetch_add(1, Ordering::Relaxed);
    let seed = format!("SingLingo:{nanos}:{}:{}:{seq}", std::process::id(), (&nanos as *const _ as usize));
    base64url_no_pad(&sha256_bytes(seed.as_bytes()))
}

fn open_url_in_browser(url: &str) -> Result<(), String> {
    if !url.starts_with("https://") {
        return Err("仅支持打开 https:// 安全链接。".into());
    }
    Command::new("cmd")
        .args(["/C", "start", "", url])
        .creation_flags(0x08000000)
        .spawn()
        .map_err(|e| format!("无法打开默认浏览器：{e}"))?;
    Ok(())
}

#[tauri::command]
async fn open_external_url(url: String) -> Result<(), String> {
    open_url_in_browser(url.trim())
}

fn url_decode_param(raw: &str) -> String {
    let mut bytes = Vec::with_capacity(raw.len());
    let src = raw.as_bytes();
    let mut i = 0;
    while i < src.len() {
        if src[i] == b'%' && i + 2 < src.len() {
            if let Ok(hex) = std::str::from_utf8(&src[i + 1..i + 3]) {
                if let Ok(val) = u8::from_str_radix(hex, 16) {
                    bytes.push(val);
                    i += 3;
                    continue;
                }
            }
        }
        bytes.push(if src[i] == b'+' { b' ' } else { src[i] });
        i += 1;
    }
    String::from_utf8_lossy(&bytes).into_owned()
}

fn extract_oauth_code(request_line: &str) -> Option<String> {
    let path = request_line.split_whitespace().nth(1)?;
    let (_, query) = path.split_once('?')?;
    for pair in query.split('&') {
        if let Some((k, v)) = pair.split_once('=') {
            if k == "code" && !v.is_empty() {
                return Some(url_decode_param(v));
            }
        }
    }
    None
}

#[derive(Clone, Serialize)]
struct OpenRouterAuthResult {
    api_key: String,
    base_url: String,
    models: Vec<String>,
    selected_model: String,
    provider_name: String,
}

#[tauri::command]
async fn start_openrouter_oauth(app: tauri::AppHandle) -> Result<OpenRouterAuthResult, String> {
    let verifier = make_pkce_verifier();
    let challenge = pkce_s256_challenge(&verifier);

    let (port, code) = tauri::async_runtime::spawn_blocking(move || -> Result<(u16, String), String> {
        use std::io::{Read, Write};
        use std::net::TcpListener;

        let listener = TcpListener::bind("127.0.0.1:3000")
            .or_else(|_| TcpListener::bind("127.0.0.1:43210"))
            .or_else(|_| TcpListener::bind("127.0.0.1:0"))
            .map_err(|e| format!("无法启动本地授权回调端口：{e}"))?;
        listener
            .set_nonblocking(true)
            .map_err(|e| format!("无法配置回调监听：{e}"))?;
        let port = listener.local_addr().map_err(|e| e.to_string())?.port();
        let callback_url = format!("http://127.0.0.1:{port}/");
        let auth_url = format!(
            "https://openrouter.ai/auth?callback_url={}&code_challenge={challenge}&code_challenge_method=S256",
            callback_url.replace(':', "%3A").replace('/', "%2F")
        );
        open_url_in_browser(&auth_url)?;

        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(180);
        while std::time::Instant::now() < deadline {
            match listener.accept() {
                Ok((mut stream, _)) => {
                    let _ = stream.set_read_timeout(Some(std::time::Duration::from_secs(3)));
                    let mut buf = [0u8; 4096];
                    let n = stream.read(&mut buf).unwrap_or(0);
                    let req = String::from_utf8_lossy(&buf[..n]);
                    let first_line = req.lines().next().unwrap_or("");
                    if let Some(code) = extract_oauth_code(first_line) {
                        let html = "<!doctype html><meta charset=\"utf-8\"><title>SingLingo 授权完成</title><body style=\"font-family:sans-serif;background:#0f172a;color:#f8fafc;display:flex;align-items:center;justify-content:center;height:100vh;margin:0\"><div style=\"padding:24px 28px;border-radius:14px;background:#1e293b;border:1px solid #818cf8;text-align:center\"><h2>✅ OpenRouter 授权成功</h2><p>SingLingo 已收到连接授权，你可以关闭这个网页回到桌面软件。</p></div></body>";
                        let resp = format!(
                            "HTTP/1.1 200 OK\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                            html.len(),
                            html
                        );
                        let _ = stream.write_all(resp.as_bytes());
                        let _ = stream.flush();
                        return Ok((port, code));
                    }
                    let empty = "HTTP/1.1 204 No Content\r\nConnection: close\r\n\r\n";
                    let _ = stream.write_all(empty.as_bytes());
                }
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                    std::thread::sleep(std::time::Duration::from_millis(120));
                }
                Err(e) => return Err(format!("接收授权回调失败：{e}")),
            }
        }
        Err("等待浏览器授权超时（3 分钟）。请完成 OpenRouter 登录并点击 Authorize 后重试。".into())
    })
    .await
    .map_err(|e| e.to_string())??;

    let _ = port;
    let exchanged = tauri::async_runtime::spawn_blocking(move || -> Result<OpenRouterAuthResult, String> {
        let resp = ureq::post("https://openrouter.ai/api/v1/auth/keys")
            .set("User-Agent", "SingLingo/1.0")
            .timeout(std::time::Duration::from_secs(15))
            .send_json(serde_json::json!({
                "code": code,
                "code_verifier": verifier,
                "code_challenge_method": "S256",
            }))
            .map_err(parse_ureq_error)?;
        let json = resp.into_json::<serde_json::Value>().map_err(|e| e.to_string())?;
        let api_key = json["key"]
            .as_str()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| "OpenRouter 未返回有效密钥，请重试。".to_string())?
            .to_string();
        let discovered = discover_api_sync(&api_key, Some("https://openrouter.ai/api/v1"))?;
        Ok(OpenRouterAuthResult {
            api_key,
            base_url: discovered.base_url,
            models: discovered.models,
            selected_model: discovered.selected_model,
            provider_name: "OpenRouter (一键授权)".into(),
        })
    })
    .await
    .map_err(|e| e.to_string())??;

    {
        let state = app.state::<Mutex<AppState>>();
        let mut st = state.lock().unwrap_or_else(|e| e.into_inner());
        let mut settings = st.settings.clone();
        settings.ai_mode = "api".into();
        settings.api_key = exchanged.api_key.clone();
        settings.api_base_url = exchanged.base_url.clone();
        settings.api_model = exchanged.selected_model.clone();
        settings.try_save(&st.media_dir)?;
        st.settings = settings;
    }
    {
        let ai = app.state::<Mutex<AiWorkerState>>();
        let mut aist = ai.lock().unwrap_or_else(|e| e.into_inner());
        aist.set_api_config(&exchanged.base_url, &exchanged.selected_model, &exchanged.api_key);
        aist.select("api");
    }
    let _ = app.emit("lyrics-profile-updated", ());
    Ok(exchanged)
}

#[tauri::command]
async fn discover_api_models(
    api_key: String,
    api_base_url: Option<String>,
) -> Result<ApiDiscoveryResult, String> {
    tauri::async_runtime::spawn_blocking(move || discover_api_sync(&api_key, api_base_url.as_deref()))
        .await
        .map_err(|e| e.to_string())?
}

#[tauri::command]
async fn test_api_connection(app: tauri::AppHandle) -> String {
    tauri::async_runtime::spawn_blocking(move || {
        let state = app.state::<Mutex<AppState>>();
        let (mut url, mut model, key) = {
            let st = state.lock().unwrap_or_else(|e| e.into_inner());
            (
                st.settings.api_base_url.clone(),
                st.settings.api_model.clone(),
                st.settings.api_key.clone(),
            )
        };
        if key.trim().is_empty() {
            return "请先填写 API Key。".to_string();
        }
        if url.trim().is_empty() || model.trim().is_empty() {
            match discover_api_sync(&key, (!url.trim().is_empty()).then_some(url.as_str())) {
                Ok(found) => {
                    if url.trim().is_empty() {
                        url = found.base_url.clone();
                    }
                    if model.trim().is_empty() {
                        model = found.selected_model.clone();
                    }
                    let mut st = state.lock().unwrap_or_else(|e| e.into_inner());
                    let mut saved = st.settings.clone();
                    saved.api_base_url = url.clone();
                    saved.api_model = model.clone();
                    let _ = saved.try_save(&st.media_dir);
                    st.settings = saved;
                }
                Err(msg) => return msg,
            }
        }
        let _ai_guard = InteractiveAiGuard::acquire();
        let ai = app.state::<Mutex<AiWorkerState>>();
        let mut aist = ai.lock().unwrap_or_else(|e| e.into_inner());
        aist.set_api_config(&url, &model, &key);
        aist.select("api");
        let resp = aist.call_json(&serde_json::json!({
            "cmd": "explain",
            "line": "Hello, world!",
            "level": "A2"
        }));
        if resp.as_ref().is_some_and(|r| r["ok"] == true) {
            format!("连接成功！已就绪模型：{model}")
        } else if let Some(err) = resp.as_ref().and_then(|r| r["error"].as_str()).filter(|s| !s.is_empty()) {
            format!("连接失败（{err}）。若显示 503 为服务商临时繁忙，稍后重试或切换模型即可。")
        } else {
            "连接失败：请检查 API Key、网络或中转站地址，以及本机 Python 环境。".to_string()
        }
    })
    .await
    .unwrap_or_else(|_| "测试超时".to_string())
}

fn has_plus_pack(base_dir: &Path) -> bool {
    base_dir
        .join("addons")
        .join("plus_pack")
        .join("plus_provider.py")
        .is_file()
}

#[tauri::command]
async fn install_plus_pack_bytes(
    app: tauri::AppHandle,
    zip_bytes: Vec<u8>,
) -> Result<String, String> {
    if zip_bytes.is_empty() {
        return Err("未收到扩展包文件内容。".into());
    }
    let base_dir = app
        .state::<Mutex<AppState>>()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .base_dir
        .clone();

    let (plus_ok, yt_note) = tauri::async_runtime::spawn_blocking(move || -> Result<(bool, String), String> {
        let temp_root = std::env::temp_dir().join(format!("singlingo_plus_import_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&temp_root);
        std::fs::create_dir_all(&temp_root).map_err(|e| e.to_string())?;
        let zip_path = temp_root.join("plus_pack.zip");
        let unpack_dir = temp_root.join("unpacked");
        std::fs::write(&zip_path, &zip_bytes).map_err(|e| e.to_string())?;

        let mut expand_cmd = Command::new("powershell");
        expand_cmd.args([
            "-NoProfile",
            "-ExecutionPolicy",
            "Bypass",
            "-Command",
            &format!(
                "Expand-Archive -LiteralPath '{}' -DestinationPath '{}' -Force",
                zip_path.to_string_lossy().replace('\'', "''"),
                unpack_dir.to_string_lossy().replace('\'', "''")
            ),
        ]);
        let expand_out = run_command_with_timeout(expand_cmd, std::time::Duration::from_secs(30), None)?;
        if !expand_out.status.success() {
            let err = String::from_utf8_lossy(&expand_out.stderr).trim().to_string();
            let _ = std::fs::remove_dir_all(&temp_root);
            return Err(format!("解压扩展包失败：{err}"));
        }

        let src_dir = if unpack_dir.join("plus_provider.py").is_file() || unpack_dir.join("oxford_5000.json").is_file() {
            unpack_dir.clone()
        } else if unpack_dir.join("plus_pack").join("plus_provider.py").is_file() {
            unpack_dir.join("plus_pack")
        } else if unpack_dir.join("addons").join("plus_pack").join("plus_provider.py").is_file() {
            unpack_dir.join("addons").join("plus_pack")
        } else {
            let _ = std::fs::remove_dir_all(&temp_root);
            return Err("压缩包内容无效：未找到 plus_provider.py。请确认导入的是 SingLingo-Plus-Pack.zip。".into());
        };

        let target_dir = base_dir.join("addons").join("plus_pack");
        std::fs::create_dir_all(&target_dir).map_err(|e| e.to_string())?;
        for entry in std::fs::read_dir(&src_dir).map_err(|e| e.to_string())? {
            let entry = entry.map_err(|e| e.to_string())?;
            let path = entry.path();
            if path.is_file() {
                if let Some(name) = path.file_name() {
                    std::fs::copy(&path, target_dir.join(name)).map_err(|e| e.to_string())?;
                }
            }
        }
        let _ = std::fs::remove_dir_all(&temp_root);

        let py = resolve_python(&base_dir);
        let mut yt_check = Command::new(&py);
        yt_check.args(["-c", "import yt_dlp"]);
        let has_ytdlp = run_command_with_timeout(yt_check, std::time::Duration::from_secs(6), None)
            .is_ok_and(|o| o.status.success());
        let yt_note = if has_ytdlp {
            String::new()
        } else {
            "（提示：若需使用在线下载音轨，请运行一次 pip install yt-dlp。）".to_string()
        };
        Ok((has_plus_pack(&base_dir), yt_note))
    })
    .await
    .map_err(|e| e.to_string())??;

    let snap = {
        let state = app.state::<Mutex<AppState>>();
        let mut st = state.lock().unwrap_or_else(|e| e.into_inner());
        let data_dir = st.base_dir.join("backend").join("data");
        st.dict = DictionaryStore::load(&data_dir);
        let current_id = st.current_song().map(|s| s.id.clone());
        st.songs = load_songs(&st.media_dir, &st.dict.oxford);
        st.current_idx = current_id.and_then(|id| st.songs.iter().position(|s| s.id == id));
        st.snapshot(is_lyrics_visible(&app))
    };
    let _ = app.emit("songs-updated", ());
    let _ = app.emit("lyrics-profile-updated", ());
    let _ = app.emit("state-changed", snap);
    if plus_ok {
        Ok(format!("✅ 扩展加强包已安装，已解锁在线搜歌、音源替换与扩展词典。{yt_note}"))
    } else {
        Ok("扩展包已写入，但部分组件未检测到。".into())
    }
}

#[tauri::command]
async fn get_env_status(app: tauri::AppHandle) -> serde_json::Value {
    tauri::async_runtime::spawn_blocking(move || {
        let base_dir = app
            .state::<Mutex<AppState>>()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .base_dir
            .clone();
        let plus_ok = has_plus_pack(&base_dir);
        let py = resolve_python(&base_dir);
        let mut py_ver_cmd = Command::new(&py);
        py_ver_cmd.arg("--version");
        let py_ok = run_command_with_timeout(py_ver_cmd, std::time::Duration::from_secs(8), None)
            .is_ok_and(|o| o.status.success());
        let spacy_ok = if py_ok {
            let backend_dir = base_dir.join("backend");
            let mut ana_cmd = Command::new(&py);
            ana_cmd
                .current_dir(&backend_dir)
                .args(["-c", "from analyzer import CEFRAnalyzer; CEFRAnalyzer()"]);
            run_command_with_timeout(ana_cmd, std::time::Duration::from_secs(6), None)
                .is_ok_and(|o| o.status.success())
        } else {
            false
        };
        serde_json::json!({
            "version": env!("CARGO_PKG_VERSION"),
            "python_ok": py_ok,
            "spacy_ok": spacy_ok,
            "plus_pack_installed": plus_ok,
        })
    })
    .await
    .unwrap_or_else(|_| serde_json::json!({ "version": env!("CARGO_PKG_VERSION"), "plus_pack_installed": false }))
}

fn parse_semver_tuple(v: &str) -> (u32, u32, u32) {
    let clean = v.trim().trim_start_matches(['v', 'V']);
    let mut parts = clean.split('.').map(|s| s.parse::<u32>().unwrap_or(0));
    (parts.next().unwrap_or(0), parts.next().unwrap_or(0), parts.next().unwrap_or(0))
}

#[tauri::command]
async fn check_app_update() -> serde_json::Value {
    tauri::async_runtime::spawn_blocking(|| {
        let current = env!("CARGO_PKG_VERSION");
        match ureq::get("https://api.github.com/repos/vinz-astudio/SingLingo/releases/latest")
            .set("User-Agent", "SingLingo-Updater")
            .timeout(std::time::Duration::from_secs(6))
            .call()
        {
            Ok(resp) => {
                if let Ok(json) = resp.into_json::<serde_json::Value>() {
                    let tag = json["tag_name"].as_str().unwrap_or("v1.0.0").to_string();
                    let url = json["html_url"]
                        .as_str()
                        .unwrap_or("https://vinz-astudio.github.io/SingLingo/")
                        .to_string();
                    let has_update = parse_semver_tuple(&tag) > parse_semver_tuple(current);
                    return serde_json::json!({
                        "ok": true,
                        "current": current,
                        "latest": tag,
                        "has_update": has_update,
                        "url": url
                    });
                }
            }
            Err(_) => {}
        }
        serde_json::json!({
            "ok": false,
            "current": current,
            "has_update": false,
            "url": "https://vinz-astudio.github.io/SingLingo/"
        })
    })
    .await
    .unwrap_or_else(|_| serde_json::json!({ "ok": false, "current": env!("CARGO_PKG_VERSION"), "has_update": false }))
}

#[tauri::command]
async fn download_and_run_update(app: tauri::AppHandle) -> Result<String, String> {
    let dest = std::env::temp_dir().join("SingLingo-Setup.exe");
    let dest_clone = dest.clone();
    tauri::async_runtime::spawn_blocking(move || -> Result<(), String> {
        let resp = ureq::get("https://github.com/vinz-astudio/SingLingo/releases/latest/download/SingLingo-Setup.exe")
            .set("User-Agent", "SingLingo-Updater")
            .timeout(std::time::Duration::from_secs(120))
            .call()
            .map_err(|e| format!("下载更新失败：{e}"))?;
        let mut reader = resp.into_reader();
        let mut file = std::fs::File::create(&dest_clone).map_err(|e| e.to_string())?;
        std::io::copy(&mut reader, &mut file).map_err(|e| e.to_string())?;
        Ok(())
    })
    .await
    .map_err(|e| e.to_string())??;
    Command::new(&dest).spawn().map_err(|e| format!("启动安装器失败：{e}"))?;
    app.exit(0);
    Ok("正在启动新版安装器…".to_string())
}

fn parse_lrc_lines(lrc_text: &str) -> Vec<(f64, String)> {
    let mut out = Vec::new();
    for raw in lrc_text.lines() {
        let mut rest = raw.trim();
        let mut stamps = Vec::new();
        while let Some(after_open) = rest.strip_prefix('[') {
            if let Some((tag, after_close)) = after_open.split_once(']') {
                if let Some((min_s, sec_s)) = tag.split_once(':') {
                    if let (Ok(m), Ok(s)) = (min_s.trim().parse::<f64>(), sec_s.trim().parse::<f64>()) {
                        stamps.push(m * 60.0 + s);
                        rest = after_close.trim();
                        continue;
                    }
                }
            }
            break;
        }
        if !stamps.is_empty() && !rest.is_empty() {
            let low = rest.to_lowercase();
            let is_meta = low.starts_with("作词")
                || low.starts_with("作曲")
                || low.starts_with("编曲")
                || low.starts_with("lyrics by")
                || low.starts_with("produced by");
            if !is_meta {
                for t in stamps {
                    out.push((t, rest.to_string()));
                }
            }
        }
    }
    out.sort_by(|a, b| a.0.total_cmp(&b.0));
    if out.is_empty() {
        let plain: Vec<_> = lrc_text
            .lines()
            .map(str::trim)
            .filter(|l| !l.is_empty())
            .enumerate()
            .map(|(i, l)| (i as f64 * 4.0, l.to_string()))
            .collect();
        if !plain.is_empty() {
            return plain;
        }
        out.push((0.0, "（本地音频，未附带同步歌词）".to_string()));
    }
    out
}

#[tauri::command]
async fn import_local_song_bytes(
    app: tauri::AppHandle,
    mp3_name: String,
    mp3_bytes: Vec<u8>,
    lrc_text: Option<String>,
    title: Option<String>,
    artist: Option<String>,
) -> Result<String, String> {
    tauri::async_runtime::spawn_blocking(move || {
        if mp3_bytes.is_empty() {
            return Err("音频文件为空".into());
        }
        let clean_name: String = mp3_name
            .chars()
            .map(|c| if c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-') { c } else { '_' })
            .collect();
        let low_clean = clean_name.to_lowercase();
        let file_name = if low_clean.ends_with(".mp3")
            || low_clean.ends_with(".wav")
            || low_clean.ends_with(".m4a")
        {
            clean_name
        } else {
            format!("{clean_name}.mp3")
        };
        let stem = Path::new(&mp3_name)
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or("Local Song")
            .replace('_', " ");
        let song_title = title.filter(|s| !s.trim().is_empty()).unwrap_or_else(|| stem.clone());
        let song_artist = artist.filter(|s| !s.trim().is_empty()).unwrap_or_else(|| "本地导入".to_string());
        let song_id = format!(
            "local_{}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_millis())
                .unwrap_or(1)
        );
        let parsed_lines = parse_lrc_lines(lrc_text.as_deref().unwrap_or(""));
        let lines_json: Vec<serde_json::Value> = parsed_lines
            .iter()
            .map(|(time, raw_text)| {
                let tokens: Vec<serde_json::Value> = raw_text
                    .split_whitespace()
                    .map(|tok| {
                        let trimmed = tok.trim_matches(|c: char| !c.is_ascii_alphabetic());
                        let lemma = if trimmed.is_empty() {
                            tok.to_lowercase()
                        } else {
                            trimmed.to_lowercase()
                        };
                        serde_json::json!({
                            "text": tok,
                            "lemma": lemma,
                            "type": if trimmed.is_empty() { "punct" } else { "word" }
                        })
                    })
                    .collect();
                serde_json::json!({
                    "time": time,
                    "raw_text": raw_text,
                    "tokens": tokens
                })
            })
            .collect();

        let state = app.state::<Mutex<AppState>>();
        let snap = {
            let mut st = state.lock().unwrap_or_else(|e| e.into_inner());
            let dest = st.media_dir.join(&file_name);
            std::fs::write(&dest, &mp3_bytes).map_err(|e| e.to_string())?;
            let lib_path = st.media_dir.join("library.json");
            let mut obj: serde_json::Map<String, serde_json::Value> = std::fs::read_to_string(&lib_path)
                .ok()
                .and_then(|s| serde_json::from_str(&s).ok())
                .unwrap_or_default();
            obj.insert(
                song_id.clone(),
                serde_json::json!({
                    "id": song_id,
                    "title": song_title,
                    "artist": song_artist,
                    "audio_url": file_name,
                    "analysis": { "lines": lines_json }
                }),
            );
            let next_json = serde_json::to_string_pretty(&obj).map_err(|e| e.to_string())?;
            std::fs::write(&lib_path, next_json).map_err(|e| e.to_string())?;

            st.songs = load_songs(&st.media_dir, &st.dict.oxford);
            let idx = st.songs.iter().position(|s| s.id == song_id).unwrap_or(0);
            st.load_song_inner(idx, true);
            st.snapshot(is_lyrics_visible(&app))
        };
        let _ = app.emit("songs-updated", ());
        let _ = app.emit("library-updated", ());
        let _ = app.emit("state-changed", snap);
        Ok(format!("已导入并播放《{}》", song_title))
    })
    .await
    .map_err(|e| e.to_string())?
}

#[derive(Clone, Serialize)]
struct LyricCandidate {
    album_name: String,
    duration: Option<f64>,
    first_line: String,
    synced_lyrics: String,
}

#[tauri::command]
async fn enqueue_next(state: State<'_, Mutex<AppState>>, song_idx: usize) -> Result<String, String> {
    let mut st = state.lock().unwrap_or_else(|e| e.into_inner());
    let title = st
        .songs
        .get(song_idx)
        .map(|s| s.title.clone())
        .ok_or_else(|| "找不到该歌曲".to_string())?;
    st.play_queue.retain(|&i| i != song_idx);
    st.play_queue.push_front(song_idx);
    Ok(format!("已加入下一首播放：《{}》", title))
}

#[tauri::command]
async fn list_lyric_candidates(
    state: State<'_, Mutex<AppState>>,
    song_idx: Option<usize>,
) -> Result<Vec<LyricCandidate>, String> {
    let (base_dir, artist, title) = {
        let st = state.lock().unwrap_or_else(|e| e.into_inner());
        let song = match song_idx {
            Some(i) => st.songs.get(i),
            None => st.current_song(),
        }
        .ok_or_else(|| "当前没有选中歌曲".to_string())?;
        (st.base_dir.clone(), song.artist.clone(), song.title.clone())
    };
    if !has_plus_pack(&base_dir) {
        return Err("当前为开源纯净版，未安装在线歌词扩展包。可在「曲库」直接导入本地 .lrc，或在「设置 → 扩展组件包」导入加强包。".into());
    }
    tauri::async_runtime::spawn_blocking(move || {
        let query = format!("{} {}", artist, title);
        let url = format!(
            "https://lrclib.net/api/search?q={}",
            query
                .bytes()
                .map(|b| match b {
                    b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' => (b as char).to_string(),
                    b' ' => "+".to_string(),
                    _ => format!("%{:02X}", b),
                })
                .collect::<String>()
        );
        let resp = ureq::get(&url)
            .set("User-Agent", "SingLingo/1.0")
            .timeout(std::time::Duration::from_secs(8))
            .call()
            .map_err(|e| format!("无法连接歌词服务：{e}"))?;
        let arr = resp
            .into_json::<Vec<serde_json::Value>>()
            .map_err(|e| format!("解析歌词候选失败：{e}"))?;
        let mut out = Vec::new();
        for item in arr {
            let synced = item["syncedLyrics"].as_str().unwrap_or("").trim().to_string();
            if synced.is_empty() {
                continue;
            }
            let first = parse_lrc_lines(&synced)
                .into_iter()
                .map(|(_, t)| t)
                .find(|t| !is_non_sung_lyric_line(t))
                .unwrap_or_default();
            out.push(LyricCandidate {
                album_name: item["albumName"].as_str().unwrap_or("单曲").to_string(),
                duration: item["duration"].as_f64(),
                first_line: first,
                synced_lyrics: synced,
            });
            if out.len() >= 6 {
                break;
            }
        }
        Ok(out)
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
async fn apply_lyric_candidate(
    app: tauri::AppHandle,
    song_idx: Option<usize>,
    synced_lyrics: String,
    duration: Option<f64>,
) -> Result<String, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let parsed_lines = parse_lrc_lines(&synced_lyrics);
        if parsed_lines.is_empty() {
            return Err("所选歌词没有有效时间轴".into());
        }
        let lines_json: Vec<serde_json::Value> = parsed_lines
            .iter()
            .map(|(time, raw_text)| {
                let tokens: Vec<serde_json::Value> = raw_text
                    .split_whitespace()
                    .map(|tok| {
                        let trimmed = tok.trim_matches(|c: char| !c.is_ascii_alphabetic());
                        let lemma = if trimmed.is_empty() {
                            tok.to_lowercase()
                        } else {
                            trimmed.to_lowercase()
                        };
                        serde_json::json!({
                            "text": tok,
                            "lemma": lemma,
                            "type": if trimmed.is_empty() { "punct" } else { "word" }
                        })
                    })
                    .collect();
                serde_json::json!({
                    "time": time,
                    "raw_text": raw_text,
                    "tokens": tokens
                })
            })
            .collect();

        let state = app.state::<Mutex<AppState>>();
        let (title, snap) = {
            let mut st = state.lock().unwrap_or_else(|e| e.into_inner());
            let target_idx = song_idx.or(st.current_idx).ok_or_else(|| "当前没有选中歌曲".to_string())?;
            let (song_id, title) = {
                let s = st.songs.get(target_idx).ok_or_else(|| "找不到该歌曲".to_string())?;
                (s.id.clone(), s.title.clone())
            };

            let lib_path = st.media_dir.join("library.json");
            let mut obj: serde_json::Map<String, serde_json::Value> = std::fs::read_to_string(&lib_path)
                .ok()
                .and_then(|s| serde_json::from_str(&s).ok())
                .unwrap_or_default();
            if let Some(entry) = obj.get_mut(&song_id).and_then(|v| v.as_object_mut()) {
                entry.insert("raw_lyrics".into(), serde_json::Value::String(synced_lyrics));
                if let Some(d) = duration {
                    entry.insert("duration".into(), serde_json::json!(d));
                }
                entry.insert("analysis".into(), serde_json::json!({ "lines": lines_json }));
            }
            let next_json = serde_json::to_string_pretty(&obj).map_err(|e| e.to_string())?;
            std::fs::write(&lib_path, next_json).map_err(|e| e.to_string())?;

            let mut settings = st.settings.clone();
            settings.lyric_offsets_ms.remove(&song_id);
            settings.try_save(&st.media_dir)?;
            st.settings = settings;

            let cur_pos = st.audio.position_ms();
            st.songs = load_songs(&st.media_dir, &st.dict.oxford);
            if let Some(new_idx) = st.songs.iter().position(|s| s.id == song_id) {
                if st.current_idx == Some(target_idx) {
                    st.current_idx = Some(new_idx);
                    if let Some(song) = st.current_song().filter(|s| s.has_timed_lyrics()) {
                        st.active_line_idx = line_at_position(&song.analysis.lines, cur_pos, 0);
                    }
                }
            }
            (title, st.snapshot(is_lyrics_visible(&app)))
        };
        let _ = app.emit("songs-updated", ());
        let _ = app.emit("library-updated", ());
        let _ = app.emit("state-changed", snap);
        Ok(format!("已切换《{}》的歌词时间轴版本", title))
    })
    .await
    .map_err(|e| e.to_string())?
}

fn spawn_global_media_keys(app: tauri::AppHandle) {
    std::thread::spawn(move || {
        use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
            RegisterHotKey, VK_MEDIA_NEXT_TRACK, VK_MEDIA_PLAY_PAUSE, VK_MEDIA_PREV_TRACK,
            VK_MEDIA_STOP,
        };
        use windows_sys::Win32::UI::WindowsAndMessaging::{GetMessageW, MSG, WM_HOTKEY};
        unsafe {
            let _ = RegisterHotKey(std::ptr::null_mut(), 1, 0, VK_MEDIA_PLAY_PAUSE as u32);
            let _ = RegisterHotKey(std::ptr::null_mut(), 2, 0, VK_MEDIA_NEXT_TRACK as u32);
            let _ = RegisterHotKey(std::ptr::null_mut(), 3, 0, VK_MEDIA_PREV_TRACK as u32);
            let _ = RegisterHotKey(std::ptr::null_mut(), 4, 0, VK_MEDIA_STOP as u32);
            let mut msg: MSG = std::mem::zeroed();
            while GetMessageW(&mut msg, std::ptr::null_mut(), 0, 0) > 0 {
                if msg.message == WM_HOTKEY {
                    let state = app.state::<Mutex<AppState>>();
                    let mut st = state.lock().unwrap_or_else(|e| e.into_inner());
                    match msg.wParam {
                        1 => {
                            if st.audio.is_playing {
                                st.audio.pause();
                            } else {
                                st.audio.resume();
                                st.record_current_play();
                            }
                        }
                        2 => st.next_song_inner(),
                        3 => st.prev_song_inner(),
                        4 => st.audio.pause(),
                        _ => {}
                    }
                    let snap = st.snapshot(is_lyrics_visible(&app));
                    drop(st);
                    let _ = app.emit("state-changed", snap);
                }
            }
        }
    });
}

fn resolve_base_dir() -> PathBuf {
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            let mut cur = dir;
            for _ in 0..6 {
                if cur.join("backend").join("ai_worker.py").is_file()
                    || cur.join("media").join("library.json").is_file() {
                    return cur.to_path_buf();
                }
                if let Some(p) = cur.parent() {
                    cur = p;
                }
            }
        }
    }
    std::env::current_dir().unwrap_or_else(|_| Path::new(".").to_path_buf())
}

#[cfg(test)]
mod singo_tests {
    use super::*;

    #[test]
    fn song_cli_distinguishes_results_reported_errors_and_invalid_output() {
        let output = b"diagnostic\r\n{\"ok\":true,\"matches\":[]}\r\nmore diagnostics\r\n";
        assert_eq!(decode_song_cli_response(output, true).unwrap()["matches"], serde_json::json!([]));
        let error = "{\"ok\":false,\"error\":\"本机的英语分析组件无法加载。\"}";
        assert_eq!(decode_song_cli_response(error.as_bytes(), false).unwrap_err(), "本机的英语分析组件无法加载。");
        assert!(decode_song_cli_response(output, false).is_err());
        assert!(decode_song_cli_response(b"", false).unwrap_err().contains("Python"));
    }

    #[test]
    fn the_shared_input_recognizes_explicit_search_without_an_import_target() {
        assert_eq!(singo::explicit_song_search("搜歌：Dancing Queen"), Some("Dancing Queen"));
        assert_eq!(singo::explicit_song_search("Search ABBA"), Some("ABBA"));
        assert_eq!(singo::explicit_song_search("这句歌词是什么意思？"), None);
        assert!(!valid_track_selection("ABBA"));
        assert!(valid_track_selection("ABBA - Dancing Queen"));
    }

    #[test]
    fn vocabulary_questions_address_the_current_song_not_generic_cefr() {
        assert!(singo::song_vocabulary_question("这首歌为什么算 B1？"));
        assert!(singo::song_vocabulary_question("为什么标出 remarkable？"));
        assert!(singo::song_vocabulary_question("歌词词汇分布"));
        assert!(!singo::song_vocabulary_question("B1 是什么意思？"));
        assert!(!singo::song_vocabulary_question("推荐几首 B1 歌曲"));
    }

    #[test]
    fn a_b1_followup_uses_the_previous_question() {
        let question = "你明白我说的 B1 歌曲的意思吗？";
        let followup = "额……所以是什么意思？";
        let history = [ChatTurn { question: question.into(), answer: "你在问 B1。".into(), queries: vec![] }];
        assert!(singo::study_note(question, &[]).unwrap().contains("CEFR"));
        assert!(singo::study_note("先别加，我只是想知道 B1 是什么。", &history).unwrap().contains("中级"));
        assert!(singo::study_note(followup, &[]).is_none());
        assert_eq!(singo::study_note(followup, &history), singo::study_note(question, &[]));
        assert!(singo::study_note("为什么 she goes，不能用 go？", &[]).unwrap().contains("Does she go"));
        assert!(singo::study_note("I have lived here for five years 和 I lived here for five years 有何不同？", &[])
            .unwrap().contains("一般过去时"));
        let grammar = [ChatTurn { question: "什么是第二条件句？".into(), answer: "if + 一般过去时".into(), queries: vec![] }];
        assert!(singo::study_note("能不能给我一个使用这个结构的新例子？", &grammar).unwrap().contains("would call"));
        assert_eq!(singo::dictionary_term("steady 是什么意思？"), Some("steady"));
    }

    #[test]
    fn playlist_requests_return_the_real_limit() {
        assert_eq!(singo::help_reply("都加进歌单吧"), Some(singo::PLAYLIST_LIMIT));
        assert_eq!(singo::help_reply("你在 SingLingo 里能帮我做什么？"), Some(singo::CAPABILITIES));
        assert!(singo::search_request("帮我找这句话的语法错误").is_none());
    }

    #[test]
    fn lyric_knowledge_handles_inflected_phrases() {
        assert!(phrase_notes("I'm picking up the pieces of a dream")[0].contains("重新振作"));
        assert!(phrase_notes("I heard that you're settled down")[0].contains("安定下来"));
        assert!(phrase_notes("The button is up ahead").is_empty());
    }

    #[test]
    fn grammar_reference_grounds_corrections_and_followups() {
        assert!(singo::grammar_reference("Is I look forward to see you right?", &[]).unwrap().contains("介词"));
        assert!(singo::grammar_reference("这里为什么是 stop to talk？", &[]).unwrap().contains("停止当前的动作"));
        let turn = ChatTurn {
            question: "Why say I wish I knew her?".into(), answer: "这是与现实不同的愿望".into(), queries: vec![],
        };
        assert!(singo::grammar_reference("用同一个结构说一个关于工作的例子。", &[turn]).unwrap().contains("现在事实"));
    }

    #[test]
    fn recommendations_match_the_level_and_search_buttons() {
        let settings = AppSettings { study_level: "B1".into(), study_style: "folk".into(), ..Default::default() };
        let result = recommend_for_chat(&[], &StudyLog::default(), &settings, "推荐两首 B1 慢速英文歌");
        assert_eq!(result.suggested_queries, ["Passenger - Let Her Go", "Adele - Someone Like You"]);
        assert!(result.reply.contains("跟读") || result.reply.contains("settle down"));
        assert!(!recommend_for_chat(&[], &StudyLog::default(), &settings, "推荐 B1 慢速摇滚歌").suggested_queries.is_empty());
    }

    #[test]
    fn search_uses_a_known_title_or_asks_for_more_information() {
        let known = prepare_search(&[], "一首英文歌，副歌有 Never mind, I'll find someone like you");
        assert_eq!(known.suggested_queries, ["Adele - Someone Like You"]);
        assert!(!known.songs_updated);
        let unknown = prepare_search(&[], "一首歌，歌词里有 a road across the paper sky");
        assert!(unknown.suggested_queries.is_empty());
        assert!(unknown.reply.contains("请提供歌名"));
    }

    #[test]
    fn model_actions_validate_arguments_and_candidate_selection() {
        let tracks = vec!["Adele - Someone Like You".into(), "Ed Sheeran - Perfect".into()];
        let action: Action = serde_json::from_str(r#"{"name":"add_songs","arguments":{"selection":[2,2]}}"#).unwrap();
        let Action::AddSongs { selection, all } = action else { panic!("expected add_songs") };
        assert_eq!(select_tracks(&tracks, &selection, all).unwrap(), [tracks[1].clone()]);
        assert_eq!(select_tracks(&tracks, &[], true), Some(tracks.clone()));
        assert!(select_tracks(&tracks, &[0], false).is_none());
        assert!(select_tracks(&tracks, &[1, 3], false).is_none());
        assert!(select_tracks(&[], &[], true).is_none());
        assert!(serde_json::from_str::<Action>(r#"{"name":"download","arguments":{}}"#).is_err());
        assert!(serde_json::from_str::<Action>(r#"{"name":"add_songs","arguments":{"selection":[-1]}}"#).is_err());
        assert!(serde_json::from_str::<Action>(r#"{"name":"recommend_songs","arguments":{"extra":1}}"#).is_err());
        let align: Action = serde_json::from_str(
            r#"{"name":"align_song_media","arguments":{"query":"Right Here Waiting","mode":"replace_lyrics"}}"#,
        )
        .unwrap();
        assert!(matches!(
            align,
            Action::AlignSongMedia {
                query: Some(q),
                mode: Some(m)
            } if q == "Right Here Waiting" && m == "replace_lyrics"
        ));
        assert_eq!(
            parse_deterministic_align_cmd("给 Right Here Waiting 换一个歌词版本"),
            Some(("replace_lyrics", Some("Right Here Waiting".to_string())))
        );
        assert_eq!(
            parse_deterministic_align_cmd("帮我听整首歌重新打歌词时间轴"),
            Some(("retime", None))
        );
    }

    #[test]
    fn chat_import_requires_the_matching_confirmation_and_runs_once() {
        let mut pending = singo::PendingImport::default();
        let stale = pending.stage(vec!["Artist - Prior".into()]);
        let tracks = vec!["Adele - Someone Like You".into(), "Ed Sheeran - Perfect".into()];
        let current = pending.stage(tracks.clone());
        assert!(pending.take(stale).is_none());
        assert_eq!(pending.take(current), Some(tracks));
        assert!(pending.take(current).is_none());
        let expired = pending.stage(vec!["Artist - Another".into()]);
        pending.clear();
        assert!(pending.take(expired).is_none());
    }

    #[test]
    fn recent_candidates_use_the_latest_saved_batch_and_expire_old_batches() {
        let mut turns = vec![ChatTurn {
            question: "给我推荐些歌".into(), answer: "已展示候选".into(),
            queries: vec!["Adele - Someone Like You".into()],
        }];
        let teaching = ChatTurn { question: "B1 是什么？".into(), answer: "CEFR 中级".into(), queries: vec![] };
        turns.extend(std::iter::repeat_n(teaching.clone(), 7));
        assert_eq!(recent_track_candidates(&turns), ["Adele - Someone Like You"]);
        turns.push(teaching);
        assert!(recent_track_candidates(&turns).is_empty());
        turns.push(ChatTurn {
            question: "再换一首".into(), answer: "已展示候选".into(),
            queries: vec!["Passenger - Let Her Go".into()],
        });
        assert_eq!(recent_track_candidates(&turns), ["Passenger - Let Her Go"]);
    }

    #[test]
    fn new_recommendations_skip_prior_candidates_and_existing_library() {
        let songs = [
            serde_json::from_str(r#"{"id":"known","title":"Perfect","artist":"Ed Sheeran"}"#).unwrap(),
            serde_json::from_str(r#"{"id":"known2","title":"Stand by Me","artist":"Ben E. King"}"#).unwrap(),
            serde_json::from_str(r#"{"id":"known3","title":"Hozier - Take Me To Church","artist":"Hozier"}"#).unwrap(),
        ];
        let history = [ChatTurn {
            question: "请推荐一首".into(),
            answer: "Someone Like You".into(),
            queries: vec!["Adele - Someone Like You".into(), "John Lennon - Imagine".into()],
        }];
        let options = Recommendation {
            level: Some("B1".into()), count: Some(2), fresh: true, slow: true, ..Default::default()
        };
        let result = recommend_from_catalog(&songs, &StudyLog::default(), &AppSettings::default(), &options, &history);
        assert_eq!(result.suggested_queries[0], "Passenger - Let Her Go");
        assert!(!result.suggested_queries.iter().any(|q| q.contains("Perfect") || q.contains("Stand by Me") || q.contains("Take Me")));
        // Even with fresh=false, songs already in the library (including "Artist - Title" format) are never recommended
        let non_fresh = recommend_from_catalog(&songs, &StudyLog::default(), &AppSettings::default(), &Recommendation { level: Some("C1".into()), fresh: false, ..Default::default() }, &[]);
        assert!(!non_fresh.suggested_queries.iter().any(|q| q.to_lowercase().contains("take me to church")));
    }

    #[test]
    fn library_reports_partial_results_without_claiming_downloads() {
        let song = serde_json::from_str(r#"{"id":"lyrics","title":"Perfect","artist":"Ed Sheeran"}"#).unwrap();
        let tracks = ["Ed Sheeran - Perfect".into(), "Passenger - Let Her Go".into()];
        let result = describe_library_tracks(&[song], Path::new("."), &tracks);
        assert!(result.reply.contains("Perfect：已入库。没有本地音频"));
        assert!(result.reply.contains("Let Her Go：曲库里没有这首歌"));
        assert!(!result.songs_updated);
    }

    #[test]
    fn learning_progress_reports_actual_play_and_lookup_counts() {
        let log = serde_json::from_str(r#"{"songs":{"played":{"plays":3,"last_played":1,"loops":0},"opened":{"plays":0,"last_played":0,"loops":2}}}"#).unwrap();
        let settings = AppSettings { study_level: "B2".into(), ..Default::default() };
        let result = study_progress(&settings, &log);
        assert!(result.reply.contains("学习目标：B2"));
        assert!(result.reply.contains("累计播放过 1 首歌，共 3 次"));
        assert!(result.reply.contains("累计查过 0 个不同单词"));
    }

    #[test]
    fn old_settings_keep_existing_preferences() {
        let settings: AppSettings = serde_json::from_str(r#"{"ai_mode":"off","quiz_enabled":false,"volume":21}"#).unwrap();
        assert_eq!(settings.ai_mode, "off");
        assert!(!settings.quiz_enabled);
        assert_eq!(settings.volume, 21);
        assert!(settings.study_level.is_empty());
        assert!(settings.study_style.is_empty());
        assert_eq!(settings.loop_mode, "list");
    }

    #[test]
    fn lyric_timing_uses_the_adjusted_boundary_and_keeps_the_last_line() {
        let lines: Vec<data::LyricLine> = serde_json::from_str(r#"[{"time":1.0},{"time":2.25},{"time":3.0}]"#).unwrap();
        assert_eq!(line_at_position(&lines, 2249, 0), 0);
        assert_eq!(line_at_position(&lines, 2250, 0), 1);
        assert_eq!(line_at_position(&lines, 2400, 250), 0);
        assert_eq!(line_at_position(&lines, 2000, -250), 1);
        assert_eq!(line_at_position(&lines, 20_000, 250), 2);
    }

    #[test]
    fn plain_lyrics_never_claim_approximate_intervals_are_timed() {
        let song: Song = serde_json::from_str(
            r#"{"id":"plain","title":"Song","artist":"Artist","raw_lyrics":"Welcome","analysis":{"lines":[{"time":4.0}]}}"#
        ).unwrap();
        assert!(!song.has_timed_lyrics());
    }

    #[test]
    fn ui_safety_invariants_hold_against_os_and_task_manager_freezes() {
        let src_dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
        let main_rs = std::fs::read_to_string(src_dir.join("main.rs")).unwrap();
        assert!(
            !main_rs.contains("fn is_lyrics_visible(app: &tauri::AppHandle) -> bool {\n    app.get_webview_window"),
            "is_lyrics_visible must remain lock-free AtomicBool and never dispatch to UI thread"
        );
        let conf_raw = std::fs::read_to_string(
            Path::new(env!("CARGO_MANIFEST_DIR")).join("tauri.conf.json"),
        )
        .unwrap();
        let conf: serde_json::Value = serde_json::from_str(&conf_raw).unwrap();
        let windows = conf["app"]["windows"].as_array().unwrap();
        for w in windows {
            if w["label"].as_str() == Some("lyric-dock") {
                assert_eq!(w["height"].as_u64(), Some(50));
                assert_eq!(w["resizable"].as_bool(), Some(false));
            }
            if matches!(w["label"].as_str(), Some("lyrics" | "splash")) {
                assert_eq!(
                    w["alwaysOnTop"].as_bool(),
                    Some(false),
                    "Large card / splash windows must not force alwaysOnTop over Task Manager"
                );
            }
        }
    }

    #[test]
    fn pkce_s256_matches_rfc7636_test_vector() {
        // RFC 7636 Appendix B canonical S256 test vector
        let verifier = "dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk";
        assert_eq!(
            pkce_s256_challenge(verifier),
            "E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM"
        );
    }

    #[test]
    fn openrouter_model_picker_prefers_free_chat_model_for_zero_balance_keys() {
        let models = vec![
            "openai/gpt-4o-mini".to_string(),
            "google/gemini-2.0-flash-exp:free".to_string(),
            "deepseek/deepseek-chat".to_string(),
        ];
        assert_eq!(pick_preferred_model(&models, true), "google/gemini-2.0-flash-exp:free");
        assert_eq!(pick_preferred_model(&models, false), "openai/gpt-4o-mini");
    }

    #[test]
    fn unsupported_feature_and_missing_audio_actions_give_deterministic_guidance() {
        let clean_dl = unsupported_feature_reply("下载在线音频", false);
        assert!(clean_dl.reply.contains("开源纯净版"));
        let unknown = unsupported_feature_reply("消除人声做伴奏", true);
        assert!(unknown.reply.contains("消除人声做伴奏"));
        assert!(unknown.reply.contains("不具备"));
        assert_eq!(parse_deterministic_align_cmd("补齐全部缺失音频"), Some(("repair_all", None)));
        assert_eq!(
            parse_deterministic_align_cmd("给 Chandelier 下载音频"),
            Some(("replace_audio", Some("Chandelier".to_string())))
        );
        let no_audio_plus = align_action_buttons("Chandelier", true, false);
        assert_eq!(no_audio_plus[0].cmd, "给 Chandelier 下载音频");
        assert!(align_action_buttons("Chandelier", false, false).is_empty());
    }
}

/// Independent Win32 watchdog thread (never touches `Mutex<AppState>`).
/// If SingLingo's UI thread ever stalls >10s, asynchronously demotes all SingLingo windows from
/// `HWND_TOPMOST` (`SWP_ASYNCWINDOWPOS`) and kills stuck helper subprocesses without unhooking the AppBar.
fn spawn_ui_watchdog(app: tauri::AppHandle) {
    let hwnds: Vec<isize> = ["bot", "lyric-dock", "dock-tip", "lyrics"]
        .into_iter()
        .filter_map(|label| {
            app.get_webview_window(label)
                .and_then(|w| w.hwnd().ok())
                .map(|h| h.0 as isize)
        })
        .collect();
    if hwnds.is_empty() {
        return;
    }
    std::thread::spawn(move || {
        use windows_sys::Win32::Foundation::HWND;
        use windows_sys::Win32::UI::WindowsAndMessaging::{
            SendMessageTimeoutW, SetWindowPos, HWND_NOTOPMOST, SMTO_ABORTIFHUNG,
            SWP_ASYNCWINDOWPOS, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, WM_NULL,
        };
        // Give WebView2 plenty of time to finish startup before probing.
        std::thread::sleep(std::time::Duration::from_secs(10));
        let mut demoted = false;
        loop {
            std::thread::sleep(std::time::Duration::from_secs(2));
            let probe_hwnd = hwnds[0] as HWND;
            let mut out: usize = 0;
            let responsive = unsafe {
                SendMessageTimeoutW(
                    probe_hwnd,
                    WM_NULL,
                    0,
                    0,
                    SMTO_ABORTIFHUNG,
                    10_000,
                    &mut out,
                ) != 0
            };
            if !responsive {
                if !demoted {
                    demoted = true;
                    for &h in &hwnds {
                        unsafe {
                            SetWindowPos(
                                h as HWND,
                                HWND_NOTOPMOST,
                                0,
                                0,
                                0,
                                0,
                                SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_ASYNCWINDOWPOS,
                            );
                        }
                    }
                    for slot in [&ACTIVE_CLI_PID, &ACTIVE_ALIGN_PID] {
                        let pid = slot.swap(0, Ordering::SeqCst);
                        if pid != 0 {
                            kill_process_tree(pid);
                        }
                    }
                }
            } else if demoted {
                demoted = false;
            }
        }
    });
}

fn main() {
    let base_dir = resolve_base_dir();
    let app_state = AppState::new(base_dir.clone());
    let mut ai_state = AiWorkerState::new(base_dir);
    ai_state.set_api_config(
        &app_state.settings.api_base_url,
        &app_state.settings.api_model,
        &app_state.settings.api_key,
    );

    tauri::Builder::default()
        .manage(Mutex::new(app_state))
        .manage(Mutex::new(ai_state))
        .setup(|app| {
            let i_bot = MenuItem::with_id(app, "toggle_bot", "显示 / 隐藏 Singo", true, None::<&str>)?;
            let i_lyr = MenuItem::with_id(app, "toggle_lyrics", "显示 / 隐藏 歌词窗", true, None::<&str>)?;
            let i_dock = MenuItem::with_id(app, "dock_lyrics", "停靠歌词条", true, None::<&str>)?;
            let i_chat = MenuItem::with_id(app, "toggle_chat", "打开 Singo 伴学", true, None::<&str>)?;
            let i_set = MenuItem::with_id(app, "open_settings", "设置 (AI / 小考)", true, None::<&str>)?;
            let i_play = MenuItem::with_id(app, "toggle_play", "播放 / 暂停", true, None::<&str>)?;
            let sep = PredefinedMenuItem::separator(app)?;
            let i_quit = MenuItem::with_id(app, "quit", "彻底退出 SingLingo", true, None::<&str>)?;

            let menu = MenuBuilder::new(app)
                .items(&[&i_bot, &i_lyr, &i_dock, &i_chat, &i_set, &i_play, &sep, &i_quit])
                .build()?;

            let mut tray_builder = TrayIconBuilder::new()
                .tooltip("SingLingo · Singo 英语歌词伴学")
                .menu(&menu)
                .show_menu_on_left_click(false);
            if let Some(icon) = app.default_window_icon() {
                tray_builder = tray_builder.icon(icon.clone());
            }
            let _tray = tray_builder
                .on_menu_event(|app, event| match event.id.as_ref() {
                    "toggle_bot" => {
                        window_preferences::toggle(app, "bot");
                    }
                    "toggle_lyrics" => {
                        window_preferences::toggle(app, "lyrics");
                    }
                    "dock_lyrics" => {
                        if let Err(error) = lyric_dock::set_mode(app, Some(lyric_dock::preferred_edge(app))) {
                            window_preferences::set_visible(app, "lyrics", true);
                            let _ = app.emit("open-settings", ());
                            let _ = app.emit("lyric-dock-error", error);
                        }
                    }
                    "toggle_chat" => {
                        window_preferences::set_visible(app, "lyrics", true);
                        let _ = app.emit("switch-card-tab", "chat");
                    }
                    "open_settings" => {
                        window_preferences::set_visible(app, "lyrics", true);
                        let _ = app.emit("open-settings", ());
                    }
                    "toggle_play" => {
                        if let Some(st_m) = app.try_state::<Mutex<AppState>>() {
                            let mut st = st_m.lock().unwrap_or_else(|e| e.into_inner());
                            st.paused_by_hover = false;
                            if st.audio.is_playing {
                                st.audio.pause();
                            } else if st.audio.length_ms > 0 {
                                st.audio.resume();
                                st.record_current_play();
                            } else if !st.songs.is_empty() {
                                st.load_song_inner(0, true);
                            }
                            let snap = st.snapshot(is_lyrics_visible(app));
                            let _ = app.emit("state-changed", snap);
                        }
                    }
                    "quit" => {
                        graceful_shutdown(app);
                    }
                    _ => {}
                })
                .on_tray_icon_event(|tray, event| {
                    if let TrayIconEvent::Click {
                        button: MouseButton::Left,
                        button_state: MouseButtonState::Up,
                        ..
                    } = event
                    {
                        window_preferences::toggle(tray.app_handle(), "bot");
                    }
                })
                .build(app)?;

            window_preferences::setup(app.handle());
            spawn_ui_watchdog(app.handle().clone());
            let app_ready = app.handle().clone();
            std::thread::spawn(move || {
                std::thread::sleep(std::time::Duration::from_millis(2400));
                let h = app_ready.clone();
                let _ = app_ready.run_on_main_thread(move || finish_splash_inner(&h));
            });
            spawn_global_media_keys(app.handle().clone());
            let app_upd = app.handle().clone();
            std::thread::spawn(move || {
                std::thread::sleep(std::time::Duration::from_secs(4));
                let current = env!("CARGO_PKG_VERSION");
                if let Ok(resp) = ureq::get("https://api.github.com/repos/vinz-astudio/SingLingo/releases/latest")
                    .set("User-Agent", "SingLingo-Updater")
                    .timeout(std::time::Duration::from_secs(6))
                    .call()
                {
                    if let Ok(json) = resp.into_json::<serde_json::Value>() {
                        let tag = json["tag_name"].as_str().unwrap_or("v1.0.0");
                        if parse_semver_tuple(tag) > parse_semver_tuple(current) {
                            let _ = app_upd.emit("app-update-available", serde_json::json!({
                                "current": current,
                                "latest": tag,
                            }));
                        }
                    }
                }
            });

            Ok(())
        })
        .on_window_event(|window, event| {
            if let tauri::WindowEvent::CloseRequested { api, .. } = event {
                api.prevent_close();
                if window.label() == lyric_dock::LABEL {
                    let _ = lyric_dock::set_mode(window.app_handle(), None);
                    window_preferences::set_visible(window.app_handle(), "lyrics", true);
                    let _ = window.app_handle().emit("switch-card-tab", "lyrics");
                } else {
                    window_preferences::set_visible(window.app_handle(), window.label(), false);
                }
            }
        })
        .invoke_handler(tauri::generate_handler![
            finish_splash,
            get_songs,
            get_song_lines,
            get_library_overview,
            retranslate_song,
            retranslate_all_songs,
            delete_song,
            enqueue_next,
            list_lyric_candidates,
            apply_lyric_candidate,
            get_state,
            get_lyric_dock_state,
            set_lyric_dock,
            move_lyric_dock_to_cursor,
            cycle_lyric_dock_screen,
            start_lyric_dock_drag,
            get_monitor_count,
            load_song,
            toggle_play,
            pause_for_hover,
            resume_from_hover,
            seek_ms,
            seek_line,
            adjust_lyric_timing,
            shift_lyric_offset,
            auto_sync_lyric_timing,
            prev_line,
            next_line,
            prev_song,
            next_song,
            set_volume,
            set_playback_speed,
            set_loop_mode,
            toggle_loop_sentence,
            lookup_word,
            lookup_word_ai,
            singo_capability,
            discover_api_models,
            test_api_connection,
            open_external_url,
            start_openrouter_oauth,
            get_env_status,
            install_plus_pack_bytes,
            check_app_update,
            download_and_run_update,
            import_local_song_bytes,
            get_vocab_list,
            toggle_vocab_mastered,
            delete_vocab_word,
            explain_current_lyric,
            explain_line_with_context,
            search_songs,
            import_song_candidate,
            bot_command,
            confirm_chat_import,
            toggle_lyrics_window,
            hide_current_window,
            open_chat_tab,
            open_settings_tab,
            show_dock_tip,
            hide_dock_tip,
            resize_dock_tip,
            set_dock_tip_hovered,
            get_settings,
            save_settings,
            save_placement_level,
            get_quiz_question,
            trigger_manual_quiz,
            play_quiz_snippet,
            complete_match_quiz,
            show_quiz_window,
            get_level_advice,
            answer_quiz,
            finish_quiz,
            onboard_recommend,
            quit_app,
        ])
        .build(tauri::generate_context!())
        .expect("error while building tauri application")
        .run(|_, event| {
            if matches!(event, tauri::RunEvent::Exit) {
                lyric_dock::release();
            }
        });
}
