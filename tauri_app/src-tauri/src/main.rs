#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod audio;
mod data;
mod loudness;
mod lyric_dock;
mod singo;
mod window_preferences;

use audio::WinAudio;
use data::{
    analyze_hover_context, explain_line_fast, generate_quiz, ielts_advice, level_rank, load_songs,
    phrase_notes, practice_advice, recommend_song, valid_ielts, AppSettings, ContextLookupResult,
    DictEntry, DictionaryStore, QuizQuestion, Song, StudyLog,
};
use serde::Serialize;
use singo::{track_text, Action, ChatTurn, Recommendation};
use std::io::{BufRead, BufReader, Write};
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};
use std::sync::{mpsc, Mutex};
use tauri::{
    menu::{MenuBuilder, MenuItem, PredefinedMenuItem},
    tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent},
    Emitter, Manager, State,
};

fn resolve_python(base_dir: &Path) -> PathBuf {
    let bundled = base_dir.join("python").join("python.exe");
    if bundled.is_file() {
        bundled
    } else {
        PathBuf::from("python")
    }
}

struct AiWorkerState {
    base_dir: PathBuf,
    provider: String,
    api_base_url: String,
    api_model: String,
    api_key: String,
    failed: bool,
    child: Option<(Child, ChildStdin, BufReader<ChildStdout>)>,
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
            Some("conversation") if provider == "advanced" => "conversation",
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
                if let (Some(stdin), Some(stdout)) = (ch.stdin.take(), ch.stdout.take()) {
                    self.child = Some((ch, stdin, BufReader::new(stdout)));
                }
            }
        }
        let (_, stdin, reader) = self.child.as_mut()?;
        let line = format!("{}\n", req.to_string());
        if stdin.write_all(line.as_bytes()).is_err() || stdin.flush().is_err() {
            self.stop();
            return None;
        }
        let mut resp = String::new();
        if !matches!(reader.read_line(&mut resp), Ok(count) if count > 0) {
            self.stop();
            return None;
        }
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
        let mut audio = WinAudio::new(&media_dir);
        for song in &songs {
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
            self.active_quiz = generate_quiz(&self.log, &self.dict);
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

fn is_lyrics_visible(app: &tauri::AppHandle) -> bool {
    app.get_webview_window("lyrics")
        .and_then(|w| w.is_visible().ok())
        .unwrap_or(false)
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
fn get_songs(state: State<'_, Mutex<AppState>>) -> Vec<Song> {
    let st = state.lock().unwrap_or_else(|e| e.into_inner());
    let mut songs = st.songs.clone();
    for song in &mut songs {
        let analysis = &mut song.analysis;
        analysis.vocabulary.explanation = analysis.vocabulary_report(&st.settings.study_level, &st.log);
        for word in analysis.lines.iter_mut().flat_map(|line| &mut line.tokens) {
            word.vocabulary_focus = word.focus_for(&st.settings.study_level, analysis.vocabulary.level);
            word.vocabulary_review = word.needs_review(&st.log);
        }
    }
    songs
}

#[tauri::command]
fn get_state(app: tauri::AppHandle, state: State<'_, Mutex<AppState>>) -> PlaybackState {
    let mut st = state.lock().unwrap_or_else(|e| e.into_inner());
    let quiz = st.sync_playback();
    let snap = st.snapshot(is_lyrics_visible(&app));
    drop(st);
    if let Some(q) = quiz {
        let _ = app.emit("show-quiz", q);
    }
    snap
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
    volume: u32,
    lyric_offset_ms: i32,
}

#[tauri::command]
fn get_lyric_dock_state(state: State<'_, Mutex<AppState>>) -> Option<DockPlayback> {
    let mut st = state.lock().unwrap_or_else(|e| e.into_inner());
    let edge = st.settings.lyric_dock?;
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
    Some(DockPlayback {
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
        volume: st.audio.volume,
        lyric_offset_ms: st.current_song().map_or(0, |song| st.lyric_offset(song)),
    })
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

fn ai_mode_label(ai_mode: &str) -> &'static str {
    match ai_mode {
        "advanced" => "内置离线 AI",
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
            let ai = app.state::<Mutex<AiWorkerState>>();
            let mut aist = ai.lock().unwrap_or_else(|e| e.into_inner());
            aist.call_json(&req)
                .and_then(|r| r.get("reply").and_then(|v| v.as_str()).map(|s| s.trim().to_string()))
        };
        if let Some(reply) = reply_opt {
            if !reply.is_empty() {
                write_ai_cache(&base_dir, cache_key, reply);
                updated_any = true;
                if idx % 2 == 0 {
                    let _ = app.emit("library-updated", ());
                }
            }
        }
        let cooldown_ms = if ai_mode == "advanced" { 450 } else { 120 };
        std::thread::sleep(std::time::Duration::from_millis(cooldown_ms));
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

fn spawn_resume_incomplete_translations(app: tauri::AppHandle) {
    let (ai_mode, auto_resume, current_idx) = {
        let state = app.state::<Mutex<AppState>>();
        let st = state.lock().unwrap_or_else(|e| e.into_inner());
        (
            st.settings.ai_mode.clone(),
            st.settings.auto_translate_on_startup,
            st.current_idx,
        )
    };
    if ai_mode == "off" || !auto_resume {
        return;
    }
    let Some(idx) = current_idx else {
        return;
    };
    std::thread::spawn(move || {
        std::thread::sleep(std::time::Duration::from_millis(1200));
        precache_song_sync(&app, idx);
        let _ = app.emit("library-updated", ());
    });
}

#[tauri::command]
fn load_song(
    app: tauri::AppHandle,
    state: State<'_, Mutex<AppState>>,
    idx: usize,
    auto_play: bool,
) -> PlaybackState {
    let mut st = state.lock().unwrap_or_else(|e| e.into_inner());
    st.load_song_inner(idx, auto_play);
    let snap = st.snapshot(is_lyrics_visible(&app));
    drop(st);
    spawn_song_precache(app.clone(), idx);
    let _ = app.emit("state-changed", snap.clone());
    snap
}

#[tauri::command]
fn toggle_play(app: tauri::AppHandle, state: State<'_, Mutex<AppState>>) -> PlaybackState {
    let mut st = state.lock().unwrap();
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
    let snap = st.snapshot(is_lyrics_visible(&app));
    let _ = app.emit("state-changed", snap.clone());
    snap
}

#[tauri::command]
fn pause_for_hover(state: State<'_, Mutex<AppState>>) -> bool {
    let mut st = state.lock().unwrap();
    if st.audio.is_playing {
        st.audio.pause();
        st.paused_by_hover = true;
        return true;
    }
    false
}

#[tauri::command]
fn resume_from_hover(state: State<'_, Mutex<AppState>>) {
    if DOCK_TIP_HOVERED.load(std::sync::atomic::Ordering::SeqCst) {
        return;
    }
    let mut st = state.lock().unwrap();
    if st.paused_by_hover {
        st.paused_by_hover = false;
        if !st.audio.is_playing {
            st.audio.resume();
        }
    }
}

#[tauri::command]
fn seek_ms(app: tauri::AppHandle, state: State<'_, Mutex<AppState>>, ms: u64, auto_play: Option<bool>) -> PlaybackState {
    let mut st = state.lock().unwrap();
    if auto_play.unwrap_or(false) && !st.audio.is_playing {
        st.audio.seek_and_play(ms);
        st.record_current_play();
    } else {
        st.audio.seek_ms(ms);
    }
    if let Some(song) = st.current_song().filter(|song| song.has_timed_lyrics()) {
        st.active_line_idx = line_at_position(&song.analysis.lines, ms, st.lyric_offset(song));
    }
    let snap = st.snapshot(is_lyrics_visible(&app));
    let _ = app.emit("state-changed", snap.clone());
    snap
}

#[tauri::command]
fn seek_line(
    app: tauri::AppHandle,
    state: State<'_, Mutex<AppState>>,
    line_idx: usize,
) -> PlaybackState {
    let mut st = state.lock().unwrap();
    st.select_lyric_line(line_idx, true);
    let snap = st.snapshot(is_lyrics_visible(&app));
    let _ = app.emit("state-changed", snap.clone());
    snap
}

#[tauri::command]
fn prev_line(app: tauri::AppHandle, state: State<'_, Mutex<AppState>>) -> PlaybackState {
    let mut st = state.lock().unwrap();
    let target = st.active_line_idx.saturating_sub(1);
    st.select_lyric_line(target, false);
    let snap = st.snapshot(is_lyrics_visible(&app));
    let _ = app.emit("state-changed", snap.clone());
    snap
}

#[tauri::command]
fn next_line(app: tauri::AppHandle, state: State<'_, Mutex<AppState>>) -> PlaybackState {
    let mut st = state.lock().unwrap();
    let target = st.active_line_idx + 1;
    st.select_lyric_line(target, false);
    let snap = st.snapshot(is_lyrics_visible(&app));
    let _ = app.emit("state-changed", snap.clone());
    snap
}

fn detect_leading_silence_ms(mp3_path: &Path, noise_db: i32) -> Option<i32> {
    let af = format!("silencedetect=noise={noise_db}dB:d=0.35");
    let out = Command::new("ffmpeg")
        .args([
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
        ])
        .creation_flags(0x08000000)
        .output()
        .ok()?;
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

#[tauri::command]
async fn auto_sync_lyric_timing(app: tauri::AppHandle, song_id: Option<String>) -> Result<String, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let state = app.state::<Mutex<AppState>>();
        let (target_id, mp3_path, first_lyric_ms, last_lyric_ms, lrc_dur_ms, audio_dur_ms, title) = {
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
            (song.id.clone(), mp3, first_ms, last_ms, lrc_dur, audio_dur, song.title.clone())
        };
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
fn adjust_lyric_timing(
    app: tauri::AppHandle,
    state: State<'_, Mutex<AppState>>,
    song_id: String,
    step_ms: i32,
) -> Result<PlaybackState, String> {
    if !matches!(step_ms, -250 | 0 | 250) { return Err("Invalid timing step".into()); }
    let mut st = state.lock().unwrap_or_else(|error| error.into_inner());
    let song = st.current_song().filter(|song| song.id == song_id && song.has_timed_lyrics())
        .ok_or("Current song changed or has no timing")?;
    let offset = if step_ms == 0 { 0 } else { (st.lyric_offset(song) + step_ms).clamp(-30_000, 30_000) };
    let line = line_at_position(&song.analysis.lines, st.audio.position_ms(), offset);
    let mut settings = st.settings.clone();
    if offset == 0 {
        settings.lyric_offsets_ms.remove(&song_id);
    } else {
        settings.lyric_offsets_ms.insert(song_id, offset);
    }
    settings.try_save(&st.media_dir)?;
    st.settings = settings;
    st.active_line_idx = line;
    let snap = st.snapshot(is_lyrics_visible(&app));
    let _ = app.emit("state-changed", snap.clone());
    Ok(snap)
}

#[tauri::command]
fn prev_song(app: tauri::AppHandle, state: State<'_, Mutex<AppState>>) -> PlaybackState {
    let mut st = state.lock().unwrap();
    st.prev_song_inner();
    let snap = st.snapshot(is_lyrics_visible(&app));
    let _ = app.emit("state-changed", snap.clone());
    snap
}

#[tauri::command]
fn next_song(app: tauri::AppHandle, state: State<'_, Mutex<AppState>>) -> PlaybackState {
    let mut st = state.lock().unwrap();
    st.next_song_inner();
    let snap = st.snapshot(is_lyrics_visible(&app));
    let _ = app.emit("state-changed", snap.clone());
    snap
}

#[tauri::command]
fn set_playback_speed(
    app: tauri::AppHandle,
    state: State<'_, Mutex<AppState>>,
    speed: f32,
) -> PlaybackState {
    let mut st = state.lock().unwrap_or_else(|e| e.into_inner());
    let clamped = speed.clamp(0.5, 2.0);
    st.audio.set_speed(clamped);
    st.settings.playback_speed = clamped;
    st.settings.save(&st.media_dir);
    let snap = st.snapshot(is_lyrics_visible(&app));
    drop(st);
    let _ = app.emit("state-changed", snap.clone());
    snap
}

#[tauri::command]
fn set_volume(state: State<'_, Mutex<AppState>>, vol: u32) {
    let mut st = state.lock().unwrap_or_else(|e| e.into_inner());
    let v = vol.min(100);
    st.audio.set_volume(v);
    if st.settings.volume != v {
        st.settings.volume = v;
        st.settings.save(&st.media_dir);
    }
}

#[tauri::command]
fn set_loop_mode(app: tauri::AppHandle, state: State<'_, Mutex<AppState>>, mode: String) -> PlaybackState {
    let mut st = state.lock().unwrap_or_else(|e| e.into_inner());
    let mode = match mode.as_str() {
        "shuffle" | "single" | "sentence" | "list" => mode.as_str(),
        _ => "list",
    };
    st.change_loop_mode(mode);
    let snap = st.snapshot(is_lyrics_visible(&app));
    let _ = app.emit("state-changed", snap.clone());
    snap
}

#[tauri::command]
fn toggle_loop_sentence(app: tauri::AppHandle, state: State<'_, Mutex<AppState>>) -> PlaybackState {
    let mut st = state.lock().unwrap_or_else(|e| e.into_inner());
    let mode = if st.is_loop_sentence { "list" } else { "sentence" };
    st.change_loop_mode(mode);
    let snap = st.snapshot(is_lyrics_visible(&app));
    let _ = app.emit("state-changed", snap.clone());
    snap
}

#[tauri::command]
fn lookup_word(
    app: tauri::AppHandle,
    state: State<'_, Mutex<AppState>>,
    word: String,
    lemma: String,
    song_title: String,
    line_text: String,
    line_tokens: Vec<String>,
    token_idx: usize,
    tok_kind: String,
    grammar_focus: String,
) -> ContextLookupResult {
    let local_entry = {
        let mut st = state.lock().unwrap();
        let media_dir = st.media_dir.clone();
        if let Some(entry) = st.dict.get_local(&word, &lemma) {
            let changed = st.log.record_hover(
                &media_dir,
                &word,
                &lemma,
                &entry.zh_explain,
                &entry.phonetic,
                &song_title,
            );
            if changed { let _ = app.emit("lyrics-profile-updated", ()); }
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
            let st = state.lock().unwrap();
            st.dict.spawn_lookup(word.clone(), lemma.clone(), tx);
        }
        if let Ok((key, e)) = rx.recv() {
            let mut st = state.lock().unwrap();
            let media_dir = st.media_dir.clone();
            st.dict.insert_and_save(key, e.clone());
            let changed = st.log.record_hover(
                &media_dir,
                &word,
                &lemma,
                &e.zh_explain,
                &e.phonetic,
                &song_title,
            );
            if changed { let _ = app.emit("lyrics-profile-updated", ()); }
            e
        } else {
            DictEntry {
                zh_explain: "暂无释义".into(),
                ..Default::default()
            }
        }
    };

    analyze_hover_context(
        &word,
        &lemma,
        &entry,
        &line_text,
        &line_tokens,
        token_idx,
        &tok_kind,
        &grammar_focus,
    )
}

#[tauri::command]
async fn singo_capability(app: tauri::AppHandle, retry: bool) -> String {
    tauri::async_runtime::spawn_blocking(move || {
        let mode = app.state::<Mutex<AppState>>().lock().unwrap_or_else(|e| e.into_inner()).settings.ai_mode.clone();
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
fn get_settings(state: State<'_, Mutex<AppState>>) -> AppSettings {
    state.lock().unwrap_or_else(|e| e.into_inner()).settings.clone()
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
fn save_settings(
    app: tauri::AppHandle,
    state: State<'_, Mutex<AppState>>,
    ai: State<'_, Mutex<AiWorkerState>>,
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
    let mut st = state.lock().unwrap_or_else(|e| e.into_inner());
    let changed = matches!(ai_mode.as_str(), "off" | "advanced" | "api") && st.settings.ai_mode != ai_mode;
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
    if let Some(al) = auto_launch {
        if st.settings.auto_launch != al {
            st.settings.auto_launch = al;
            apply_windows_autostart(al);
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
    st.settings.save(&st.media_dir);
    let saved = st.settings.clone();
    drop(st);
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
    if level_changed { let _ = app.emit("lyrics-profile-updated", ()); }
    saved
}

#[tauri::command]
fn save_placement_level(
    app: tauri::AppHandle,
    state: State<'_, Mutex<AppState>>,
    level: String,
) -> Result<(), String> {
    if level_rank(&level).is_none() {
        return Err("Invalid placement level".into());
    }
    let mut st = state.lock().unwrap_or_else(|error| error.into_inner());
    let mut settings = st.settings.clone();
    settings.study_level = level.to_ascii_uppercase();
    settings.try_save(&st.media_dir)?;
    st.settings = settings;
    drop(st);
    let _ = app.emit("lyrics-profile-updated", ());
    Ok(())
}

#[tauri::command]
fn get_level_advice(state: State<'_, Mutex<AppState>>) -> serde_json::Value {
    let st = state.lock().unwrap_or_else(|e| e.into_inner());
    serde_json::json!({
        "ielts": ielts_advice(&st.settings.study_ielts),
        "practice": practice_advice(&st.settings.study_level, &st.log, &st.dict),
    })
}

#[tauri::command]
fn get_quiz_question(state: State<'_, Mutex<AppState>>) -> Option<QuizQuestion> {
    let mut st = state.lock().unwrap_or_else(|e| e.into_inner());
    if !st.settings.quiz_enabled || st.settings.lyric_dock.is_some() {
        return None;
    }
    st.quiz_question()
}

#[tauri::command]
fn show_quiz_window(app: tauri::AppHandle, state: State<'_, Mutex<AppState>>) -> bool {
    let st = state.lock().unwrap_or_else(|e| e.into_inner());
    let may_show = st.settings.lyric_dock.is_none() && st.active_quiz.is_some();
    drop(st);
    may_show && app.get_webview_window("lyrics").is_some_and(|window| window.show().is_ok())
}

#[tauri::command]
fn answer_quiz(app: tauri::AppHandle, state: State<'_, Mutex<AppState>>, choice: usize) {
    let mut st = state.lock().unwrap_or_else(|e| e.into_inner());
    let Some(q) = st.active_quiz.take() else { return };
    if choice < q.options.len() {
        let media = st.media_dir.clone();
        if st.log.record_quiz(&media, &q.lemma, choice == q.correct_idx) {
            let _ = app.emit("lyrics-profile-updated", ());
        }
    }
}

#[tauri::command]
fn finish_quiz(app: tauri::AppHandle, state: State<'_, Mutex<AppState>>, resume_play: bool) {
    let mut st = state.lock().unwrap_or_else(|e| e.into_inner());
    st.active_quiz = None;
    if st.pending_quiz_resume {
        st.pending_quiz_resume = false;
        if resume_play && !st.audio.is_playing {
            st.audio.play(None);
        }
        let snap = st.snapshot(is_lyrics_visible(&app));
        let _ = app.emit("state-changed", snap);
    }
}

#[derive(Clone, Serialize)]
struct OnboardReply {
    message: String,
    suggested_queries: Vec<String>,
}

#[tauri::command]
fn onboard_recommend(
    app: tauri::AppHandle,
    state: State<'_, Mutex<AppState>>,
    level: String,
    style: String,
) -> OnboardReply {
    let mut st = state.lock().unwrap_or_else(|error| error.into_inner());
    st.settings.study_level = if level_rank(&level).is_some() { level.to_ascii_uppercase() } else { String::new() };
    st.settings.study_style = match style.as_str() {
        "folk" | "rock" | "chill" => style, _ => "pop".into(),
    };
    st.settings.save(&st.media_dir);
    let request = if st.settings.study_level.is_empty() { "推荐 A2" } else { "推荐" };
    let result = recommend_for_chat(&st.songs, &st.log, &st.settings, request);
    let _ = app.emit("lyrics-profile-updated", ());
    OnboardReply { message: result.reply, suggested_queries: result.suggested_queries }
}

#[tauri::command]
fn quit_app(app: tauri::AppHandle, state: State<'_, Mutex<AppState>>) {
    lyric_dock::release();
    window_preferences::save_bounds(&app);
    state.lock().unwrap().audio.close();
    app.exit(0);
}

#[tauri::command]
fn toggle_lyrics_window(app: tauri::AppHandle) -> bool {
    window_preferences::toggle(&app, "lyrics")
}

#[tauri::command]
fn hide_current_window(app: tauri::AppHandle, window: tauri::Window) {
    window_preferences::set_visible(&app, window.label(), false);
}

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
                let _ = card.set_position(tauri::Position::Physical(
                    tauri::PhysicalPosition::new(tx, ty.max(8)),
                ));
            }
        }
        let _ = card.show();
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

fn read_ai_cache(base_dir: &Path, key: &str) -> Option<String> {
    let raw = std::fs::read_to_string(ai_cache_path(base_dir)).ok()?;
    let map: std::collections::HashMap<String, String> = serde_json::from_str(&raw).ok()?;
    map.get(key).cloned()
}

fn write_ai_cache(base_dir: &Path, key: String, val: String) {
    let p = ai_cache_path(base_dir);
    let mut map: std::collections::HashMap<String, String> = std::fs::read_to_string(&p)
        .ok()
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or_default();
    map.insert(key, val);
    if let Ok(json) = serde_json::to_string_pretty(&map) {
        let _ = std::fs::write(p, json);
    }
}

fn clear_song_ai_cache(base_dir: &Path, song_id: &str) {
    let p = ai_cache_path(base_dir);
    let Ok(raw) = std::fs::read_to_string(&p) else {
        return;
    };
    let Ok(mut map) = serde_json::from_str::<std::collections::HashMap<String, String>>(&raw) else {
        return;
    };
    let sent_prefix = format!("sent|{}|", song_id);
    let meta_key = format!("meta|{}|tag", song_id);
    map.retain(|k, _| !k.starts_with(&sent_prefix) && k != &meta_key);
    if let Ok(json) = serde_json::to_string_pretty(&map) {
        let _ = std::fs::write(p, json);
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
fn get_library_overview(state: State<'_, Mutex<AppState>>) -> Vec<SongLibraryItem> {
    let st = state.lock().unwrap_or_else(|e| e.into_inner());
    let cache_map: std::collections::HashMap<String, String> = std::fs::read_to_string(ai_cache_path(&st.base_dir))
        .ok()
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or_default();
    st.songs
        .iter()
        .enumerate()
        .map(|(idx, song)| {
            let prefix = format!("sent|{}|", song.id);
            let translated_count = cache_map.keys().filter(|k| k.starts_with(&prefix)).count();
            let line_count = song
                .analysis
                .lines
                .iter()
                .filter(|l| !l.raw_text.trim().is_empty())
                .count();
            let trans_tag = cache_map
                .get(&format!("meta|{}|tag", song.id))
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
                id: song.id.clone(),
                title: song.title.clone(),
                artist: song.artist.clone(),
                level: song.analysis.vocabulary.level.unwrap_or("综合").to_string(),
                line_count,
                translated_count,
                trans_tag,
            }
        })
        .collect()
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
        return "请先在「⚙ 设置」开启「本地 4B」或「API 歌词讲解」，再执行整句预译。".to_string();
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
        return "请先在「⚙ 设置」开启「本地 4B」或「API 歌词讲解」，再一键更新全部翻译。".to_string();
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

#[tauri::command]
fn delete_song(
    app: tauri::AppHandle,
    state: State<'_, Mutex<AppState>>,
    song_idx: usize,
) -> Result<String, String> {
    let mut st = state.lock().unwrap_or_else(|e| e.into_inner());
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
    let snap = st.snapshot(is_lyrics_visible(&app));
    drop(st);
    let _ = app.emit("songs-updated", ());
    let _ = app.emit("library-updated", ());
    let _ = app.emit("state-changed", snap);
    Ok(format!("已从曲库删除《{}》", target.title))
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
            let _ = tip.set_position(tauri::Position::Physical(tauri::PhysicalPosition::new(tx, ty.max(4))));
        }
    }
    DOCK_TIP_VISIBLE.store(true, std::sync::atomic::Ordering::SeqCst);
    let _ = app.emit("dock-tip-data", payload);
    if update_only != Some(true) {
        let _ = tip.show();
    }
}

#[tauri::command]
fn set_dock_tip_hovered(app: tauri::AppHandle, state: State<'_, Mutex<AppState>>, hovered: bool) {
    DOCK_TIP_HOVERED.store(hovered, std::sync::atomic::Ordering::SeqCst);
    if !hovered {
        DOCK_TIP_VISIBLE.store(false, std::sync::atomic::Ordering::SeqCst);
        if let Some(tip) = app.get_webview_window("dock-tip") {
            let _ = tip.hide();
        }
        let mut st = state.lock().unwrap_or_else(|e| e.into_inner());
        if st.paused_by_hover {
            st.paused_by_hover = false;
            st.audio.resume();
            let snap = st.snapshot(is_lyrics_visible(&app));
            drop(st);
            let _ = app.emit("state-changed", snap);
        }
        let _ = app.emit("dock-tip-closed", ());
    }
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
            let _ = tip.set_position(tauri::Position::Physical(tauri::PhysicalPosition::new(
                tpos.x,
                ty.max(4),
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
    let response = match call_song_cli(&base_dir, &["--no-ai", query]) {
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
    spawn_song_precache(app.clone(), index);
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

    if low.contains("profile") || norm.contains("学习档案") || norm.contains("我的水平") || norm.contains("英语水平") || norm.contains("了解我") {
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

    if norm.contains("造句") || norm == "练句" || norm == "考考我" {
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
        songs.iter().any(|local| {
            local.artist.eq_ignore_ascii_case(artist) && local.title.eq_ignore_ascii_case(title)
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
    // Broaden gracefully: relax style first, then relax level, never dead-end unless catalog is exhausted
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
    if picks.is_empty() && !options.fresh {
        picks = singo::PICKS.iter().filter(|song| {
            (level.is_empty() || song.level.eq_ignore_ascii_case(level))
                && (!options.slow || song.slow)
                && style.is_none_or(|style| song.style == style)
                && !in_history(song.artist, song.title)
        }).collect();
    }
    picks.sort_by_key(|song| {
        let plays = songs.iter().find(|local| {
            local.artist.eq_ignore_ascii_case(song.artist) && local.title.eq_ignore_ascii_case(song.title)
        }).and_then(|local| log.songs.get(&local.id)).map_or(0, |stat| stat.plays);
        (in_library(song.artist, song.title), song.style != settings.study_style, plays)
    });
    if picks.is_empty() {
        return BotReply::text("现有推荐资料里没有同时符合这些条件的歌曲。可以换一个难度或曲风再问。");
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
        .creation_flags(0x08000000)
        .spawn()
        .map_err(|_| "无法启动搜歌助手。请检查 Python 是否已安装。".to_owned())?;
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

fn apply_chat_action(
    state: &State<'_, Mutex<AppState>>,
    action: Action,
    history: &[ChatTurn],
    candidates: &[String],
) -> BotReply {
    let mut st = state.lock().unwrap_or_else(|e| e.into_inner());
    if st.settings.ai_mode != "advanced" {
        return BotReply::text("对话模式已切换。请在当前模式继续。");
    }
    match action {
        Action::RecommendSongs(options) => recommend_from_catalog(&st.songs, &st.log, &st.settings, &options, history),
        Action::FindSong { query } => {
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
    if let Some(reply) = singo::help_reply(trimmed) {
        return BotReply::text(reply);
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
    if let Some(note) = singo::study_note(trimmed, history) {
        return BotReply::text(note);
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
    let candidates = recent_track_candidates(history);
    let ai_mode = st.settings.ai_mode.clone();
    let level = st.settings.study_level.clone();
    let profile = build_user_profile_summary(&st.settings, &st.log, &st.songs);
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

    let mut worker = ai.lock().unwrap_or_else(|e| e.into_inner());
    if worker.capability(&ai_mode) != "conversation" {
        return BotReply::text(fallback.unwrap_or_else(|| "当前可用搜歌、查词和伴学按钮。对话能力见「设置」。".into()));
    }

    let req = serde_json::json!({
        "cmd": "chat",
        "tool_protocol": 1,
        "query": trimmed,
        "song": song_title,
        "line": line_text,
        "reference": reference,
        "grammar_reference": grammar_hint,
        "level": level,
        "profile": profile,
        "history": history,
        "candidates": candidates,
    });
    let response = worker.call_json(&req);
    if response.as_ref().is_none_or(|value| value["ok"] != true) {
        worker.stop();
    }
    drop(worker);
    if let Some(resp) = response {
        if resp.get("ok").and_then(|v| v.as_bool()) == Some(true) {
            if state.lock().unwrap_or_else(|e| e.into_inner()).settings.ai_mode != "advanced" {
                return BotReply::text("对话模式已切换。请在当前模式继续。");
            }
            if let Some(action) = resp.get("action").cloned() {
                let Ok(action) = serde_json::from_value(action) else {
                    return BotReply::text("我没能识别这次操作的参数。请说明要处理的歌曲或条件。");
                };
                return apply_chat_action(state, action, history, &candidates);
            }
            if let Some(reply) = resp.get("reply").and_then(|v| v.as_str()).filter(|v| !v.trim().is_empty()) {
                if resp["app_reply"] == true {
                    return BotReply::text(reply);
                }
                let footer = if resp["tools_enabled"] == false || !candidates.is_empty() {
                    "AI 生成 · 此回复未执行曲库操作"
                } else {
                    "AI 生成 · 可对照词典或歌词核实"
                };
                return BotReply::text(format!("{reply}\n\n{footer}"));
            }
        }
    }

    BotReply::text(fallback.unwrap_or_else(|| "本地 AI 暂不可用。请确认 Python 依赖和模型文件已安装。".into()))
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
fn get_vocab_list(state: State<'_, Mutex<AppState>>) -> Vec<VocabItem> {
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
    items
}

#[tauri::command]
fn toggle_vocab_mastered(state: State<'_, Mutex<AppState>>, lemma: String) -> bool {
    let mut st = state.lock().unwrap_or_else(|e| e.into_inner());
    let media_dir = st.media_dir.clone();
    if let Some(w) = st.log.words.get_mut(&lemma) {
        w.mastered = !w.mastered;
        let m = w.mastered;
        st.log.save(&media_dir);
        return m;
    }
    false
}

#[tauri::command]
fn delete_vocab_word(state: State<'_, Mutex<AppState>>, lemma: String) -> bool {
    let mut st = state.lock().unwrap_or_else(|e| e.into_inner());
    let media_dir = st.media_dir.clone();
    let removed = st.log.words.remove(&lemma).is_some();
    if removed {
        st.log.save(&media_dir);
    }
    removed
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

fn pick_preferred_model(models: &[String]) -> String {
    let preferred = [
        "gpt-4o-mini",
        "gpt-4.1-mini",
        "deepseek-chat",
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

fn probe_models_at(root: &str, api_key: &str) -> Option<Vec<String>> {
    let url = format!("{}/models", root.trim_end_matches('/'));
    let resp = ureq::get(&url)
        .set("Authorization", &format!("Bearer {}", api_key.trim()))
        .set("User-Agent", "SingLingo/1.0")
        .timeout(std::time::Duration::from_secs(5))
        .call()
        .ok()?;
    let json = resp.into_json::<serde_json::Value>().ok()?;
    let data = json.get("data").and_then(|v| v.as_array())?;
    let mut models: Vec<String> = data
        .iter()
        .filter_map(|item| item.get("id").and_then(|v| v.as_str()).map(|s| s.trim().to_string()))
        .filter(|s| !s.is_empty())
        .collect();
    models.sort();
    models.dedup();
    if models.is_empty() {
        None
    } else {
        Some(models)
    }
}

fn discover_api_sync(api_key: &str, api_base_url: Option<&str>) -> Result<ApiDiscoveryResult, String> {
    let key = api_key.trim();
    if key.is_empty() {
        return Err("请先填入 API Key。".to_string());
    }
    let custom = api_base_url.map(normalize_api_root).unwrap_or_default();
    let candidates: Vec<(&str, String)> = if !custom.is_empty() {
        vec![("自定义接口", custom)]
    } else if key.starts_with("sk-or-v1-") {
        vec![("OpenRouter", "https://openrouter.ai/api/v1".into())]
    } else if key.starts_with("AIza") {
        vec![("Google Gemini", "https://generativelanguage.googleapis.com/v1beta/openai".into())]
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
    for (name, root) in candidates {
        if let Some(models) = probe_models_at(&root, key) {
            let selected_model = pick_preferred_model(&models);
            return Ok(ApiDiscoveryResult {
                base_url: format!("{}/chat/completions", root.trim_end_matches('/')),
                models,
                selected_model,
                provider_name: name.to_string(),
            });
        }
    }
    Err("未能自动匹配该 Key 的服务商或拉取模型列表；如果是中转站，请在下方补充 API 地址。".to_string())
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
        } else {
            "连接失败：请检查 API Key、网络或中转站地址，以及本机 Python 环境。".to_string()
        }
    })
    .await
    .unwrap_or_else(|_| "测试超时".to_string())
}

#[tauri::command]
fn is_offline_ai_ready(state: State<'_, Mutex<AppState>>) -> bool {
    let base_dir = state.lock().unwrap_or_else(|e| e.into_inner()).base_dir.clone();
    let dir = base_dir.join("backend").join("models").join("qwen3-4b-instruct-q4");
    let has_gguf = std::fs::read_dir(&dir)
        .ok()
        .is_some_and(|entries| {
            entries.flatten().any(|e| {
                e.path().extension().and_then(|s| s.to_str()).is_some_and(|ext| ext.eq_ignore_ascii_case("gguf"))
            })
        });
    has_gguf && (dir.join("llama-server.exe").is_file() || dir.join("llama-cli.exe").is_file())
}

#[tauri::command]
async fn install_offline_ai_model(app: tauri::AppHandle) -> Result<String, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let base_dir = app
            .state::<Mutex<AppState>>()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .base_dir
            .clone();
        let ps1 = base_dir.join("install_deps.ps1");
        let ok = if ps1.is_file() {
            Command::new("powershell")
                .args([
                    "-NoProfile",
                    "-ExecutionPolicy",
                    "Bypass",
                    "-File",
                    &ps1.to_string_lossy(),
                    "-InstDir",
                    &base_dir.to_string_lossy(),
                    "-Mode",
                    "ai4b",
                ])
                .creation_flags(0x08000000)
                .status()
                .is_ok_and(|s| s.success())
        } else {
            let py = resolve_python(&base_dir);
            let pip_ok = Command::new(&py)
                .args(["-m", "pip", "install", "transformers>=4.51"])
                .creation_flags(0x08000000)
                .status()
                .is_ok_and(|s| s.success());
            let script = base_dir.join("backend").join("setup_singo_model.py");
            pip_ok
                && Command::new(&py)
                    .arg(script)
                    .creation_flags(0x08000000)
                    .status()
                    .is_ok_and(|s| s.success())
        };
        if !ok {
            return Err("离线 AI 模型下载或安装失败，请检查网络连接后重试。".to_string());
        }
        let ai = app.state::<Mutex<AiWorkerState>>();
        let mut aist = ai.lock().unwrap_or_else(|e| e.into_inner());
        aist.stop();
        aist.failed = false;
        aist.select("advanced");
        drop(aist);
        let _ = app.emit("ai-model-installed", ());
        Ok("离线 AI 模型已下载并配置完成，现已启用！".to_string())
    })
    .await
    .map_err(|e| e.to_string())?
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
        let py = resolve_python(&base_dir);
        let py_ok = Command::new(&py)
            .arg("--version")
            .creation_flags(0x08000000)
            .output()
            .is_ok_and(|o| o.status.success());
        let spacy_ok = if py_ok {
            Command::new(&py)
                .args(["-c", "import spacy; spacy.load('en_core_web_sm')"])
                .creation_flags(0x08000000)
                .output()
                .is_ok_and(|o| o.status.success())
        } else {
            false
        };
        let model_ok = base_dir
            .join("backend")
            .join("models")
            .join("qwen3-4b-instruct-q4")
            .is_dir();
        serde_json::json!({
            "version": env!("CARGO_PKG_VERSION"),
            "python_ok": py_ok,
            "spacy_ok": spacy_ok,
            "model_4b_ok": model_ok,
        })
    })
    .await
    .unwrap_or_else(|_| serde_json::json!({ "version": env!("CARGO_PKG_VERSION") }))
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
fn import_local_song_bytes(
    app: tauri::AppHandle,
    state: State<'_, Mutex<AppState>>,
    mp3_name: String,
    mp3_bytes: Vec<u8>,
    lrc_text: Option<String>,
    title: Option<String>,
    artist: Option<String>,
) -> Result<String, String> {
    if mp3_bytes.is_empty() {
        return Err("音频文件为空".into());
    }
    let clean_name: String = mp3_name
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-') { c } else { '_' })
        .collect();
    let file_name = if clean_name.to_lowercase().ends_with(".mp3") {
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

    let mut st = state.lock().unwrap_or_else(|e| e.into_inner());
    let dest = st.media_dir.join(&file_name);
    std::fs::write(&dest, &mp3_bytes).map_err(|e| e.to_string())?;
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
    let snap = st.snapshot(is_lyrics_visible(&app));
    drop(st);
    spawn_song_precache(app.clone(), idx);
    let _ = app.emit("songs-updated", ());
    let _ = app.emit("library-updated", ());
    let _ = app.emit("state-changed", snap);
    Ok(format!("已导入并播放《{}》", song_title))
}

#[derive(Clone, Serialize)]
struct LyricCandidate {
    album_name: String,
    duration: Option<f64>,
    first_line: String,
    synced_lyrics: String,
}

#[tauri::command]
fn enqueue_next(state: State<'_, Mutex<AppState>>, song_idx: usize) -> Result<String, String> {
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
    let (artist, title) = {
        let st = state.lock().unwrap_or_else(|e| e.into_inner());
        let song = match song_idx {
            Some(i) => st.songs.get(i),
            None => st.current_song(),
        }
        .ok_or_else(|| "当前没有选中歌曲".to_string())?;
        (song.artist.clone(), song.title.clone())
    };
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
fn apply_lyric_candidate(
    app: tauri::AppHandle,
    state: State<'_, Mutex<AppState>>,
    song_idx: Option<usize>,
    synced_lyrics: String,
    duration: Option<f64>,
) -> Result<String, String> {
    let mut st = state.lock().unwrap_or_else(|e| e.into_inner());
    let target_idx = song_idx.or(st.current_idx).ok_or_else(|| "当前没有选中歌曲".to_string())?;
    let (song_id, title) = {
        let s = st.songs.get(target_idx).ok_or_else(|| "找不到该歌曲".to_string())?;
        (s.id.clone(), s.title.clone())
    };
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
    let snap = st.snapshot(is_lyrics_visible(&app));
    drop(st);
    let _ = app.emit("songs-updated", ());
    let _ = app.emit("library-updated", ());
    let _ = app.emit("state-changed", snap);
    Ok(format!("已切换《{}》的歌词时间轴版本", title))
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
        assert!(recommend_for_chat(&[], &StudyLog::default(), &settings, "推荐 B1 慢速摇滚歌").suggested_queries.is_empty());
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
        assert_eq!(result.suggested_queries, ["Passenger - Let Her Go"]);
        assert!(result.reply.contains("只有 1 首"));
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

            let _tray = TrayIconBuilder::new()
                .icon(app.default_window_icon().unwrap().clone())
                .tooltip("SingLingo · Singo 英语歌词伴学")
                .menu(&menu)
                .show_menu_on_left_click(false)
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
                            let mut st = st_m.lock().unwrap();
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
                        lyric_dock::release();
                        window_preferences::save_bounds(app);
                        let cli_pid = ACTIVE_CLI_PID.swap(0, std::sync::atomic::Ordering::SeqCst);
                        if cli_pid != 0 {
                            kill_process_tree(cli_pid);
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
            let app_ready = app.handle().clone();
            std::thread::spawn(move || {
                std::thread::sleep(std::time::Duration::from_millis(2400));
                finish_splash_inner(&app_ready);
            });
            spawn_resume_incomplete_translations(app.handle().clone());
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
                    let _ = set_lyric_dock(window.app_handle().clone(), None);
                } else {
                    window_preferences::set_visible(window.app_handle(), window.label(), false);
                }
            }
        })
        .invoke_handler(tauri::generate_handler![
            finish_splash,
            get_songs,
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
            load_song,
            toggle_play,
            pause_for_hover,
            resume_from_hover,
            seek_ms,
            seek_line,
            adjust_lyric_timing,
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
            is_offline_ai_ready,
            install_offline_ai_model,
            discover_api_models,
            test_api_connection,
            get_env_status,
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
