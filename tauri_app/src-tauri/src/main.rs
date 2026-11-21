#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod audio;
mod data;
mod singo;

use audio::WinAudio;
use data::{
    analyze_hover_context, explain_line_fast, generate_quiz, load_songs, phrase_notes, recommend_song,
    AppSettings, ContextLookupResult, DictEntry, DictionaryStore, QuizQuestion, Song, StudyLog,
};
use serde::Serialize;
use singo::{track_text, ChatTurn};
use std::collections::HashMap;
use std::fs;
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

struct AiWorkerState {
    base_dir: PathBuf,
    cache_path: PathBuf,
    cache: HashMap<String, String>,
    child: Option<(Child, ChildStdin, BufReader<ChildStdout>)>,
}

impl AiWorkerState {
    fn new(base_dir: PathBuf) -> Self {
        let cache_path = base_dir.join("backend").join("data").join("ai_context_cache.json");
        let cache = fs::read_to_string(&cache_path)
            .ok()
            .and_then(|s| serde_json::from_str::<HashMap<String, String>>(&s).ok())
            .unwrap_or_default();
        Self {
            base_dir,
            cache_path,
            cache,
            child: None,
        }
    }

    fn call_json(&mut self, req: &serde_json::Value) -> Option<serde_json::Value> {
        if self.child.is_none() {
            let script = self.base_dir.join("backend").join("ai_worker.py");
            if !script.exists() {
                return None;
            }
            let mut cmd = Command::new("python");
            cmd.arg(&script)
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .stderr(Stdio::null())
                .creation_flags(0x08000000);
            if let Ok(mut ch) = cmd.spawn() {
                if let (Some(stdin), Some(stdout)) = (ch.stdin.take(), ch.stdout.take()) {
                    self.child = Some((ch, stdin, BufReader::new(stdout)));
                }
            }
        }
        let (_, stdin, reader) = self.child.as_mut()?;
        let line = format!("{}\n", req.to_string());
        if stdin.write_all(line.as_bytes()).is_err() || stdin.flush().is_err() {
            self.child = None;
            return None;
        }
        let mut resp = String::new();
        if reader.read_line(&mut resp).ok()? == 0 {
            self.child = None;
            return None;
        }
        serde_json::from_str::<serde_json::Value>(resp.trim()).ok()
    }

    fn save_cache(&self) {
        if let Ok(s) = serde_json::to_string_pretty(&self.cache) {
            let _ = fs::write(&self.cache_path, s);
        }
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
    dict: DictionaryStore,
    log: StudyLog,
    settings: AppSettings,
    pending_quiz_resume: bool,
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
    lyrics_visible: bool,
}

#[derive(Clone, Serialize)]
struct BotReply {
    reply: String,
    action_song_idx: Option<usize>,
    songs_updated: bool,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    suggested_queries: Vec<String>,
}

impl BotReply {
    fn text(reply: impl Into<String>) -> Self {
        Self {
            reply: reply.into(),
            action_song_idx: None,
            songs_updated: false,
            suggested_queries: Vec::new(),
        }
    }

    fn with_queries(reply: impl Into<String>, suggested_queries: Vec<String>) -> Self {
        Self { suggested_queries, ..Self::text(reply) }
    }
}

impl AppState {
    fn new(base_dir: PathBuf) -> Self {
        let media_dir = base_dir.join("media");
        let data_dir = base_dir.join("backend").join("data");
        let songs = load_songs(&media_dir);
        let dict = DictionaryStore::load(&data_dir);
        let log = StudyLog::load(&media_dir);
        let settings = AppSettings::load(&media_dir);
        let mut audio = WinAudio::new();
        audio.set_volume(settings.volume);
        let mut st = Self {
            base_dir,
            media_dir,
            audio,
            songs,
            current_idx: None,
            active_line_idx: 0,
            is_loop_sentence: false,
            loop_mode: "list".to_string(),
            paused_by_hover: false,
            current_play_recorded: false,
            dict,
            log,
            settings,
            pending_quiz_resume: false,
        };
        if !st.songs.is_empty() {
            st.load_song_inner(0, false);
        }
        st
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
        let pos_ms = self.audio.position_ms();
        let cur_sec = pos_ms as f64 / 1000.0;

        if let Some(idx) = self.current_idx {
            if let Some(song) = self.songs.get(idx) {
                let lines = &song.analysis.lines;
                if self.is_loop_sentence && self.active_line_idx < lines.len() {
                    let line = &lines[self.active_line_idx];
                    let end_t = lines
                        .get(self.active_line_idx + 1)
                        .map(|n| n.time)
                        .unwrap_or(line.time + 4.0);
                    if cur_sec >= end_t {
                        self.audio.seek_ms((line.time * 1000.0) as u64);
                        return None;
                    }
                }
                for (i, l) in lines.iter().enumerate() {
                    let end_t = lines.get(i + 1).map(|n| n.time).unwrap_or(l.time + 5.0);
                    if cur_sec >= l.time && cur_sec < end_t {
                        self.active_line_idx = i;
                        break;
                    }
                }
            }
        }

        if self.audio.is_stopped() {
            if self.settings.quiz_enabled {
                if let Some(q) = generate_quiz(&self.log, &self.dict) {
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

    fn next_song_inner(&mut self) {
        if self.songs.is_empty() {
            return;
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

    fn snapshot(&self, lyrics_visible: bool) -> PlaybackState {
        PlaybackState {
            song_idx: self.current_idx,
            active_line_idx: self.active_line_idx,
            pos_ms: self.audio.position_ms(),
            len_ms: self.audio.length_ms,
            is_playing: self.audio.is_playing,
            is_loop_sentence: self.is_loop_sentence,
            loop_mode: self.loop_mode.clone(),
            volume: self.audio.volume,
            lyrics_visible,
        }
    }
}

fn is_lyrics_visible(app: &tauri::AppHandle) -> bool {
    app.get_webview_window("lyrics")
        .and_then(|w| w.is_visible().ok())
        .unwrap_or(false)
}

#[tauri::command]
fn get_songs(state: State<'_, Mutex<AppState>>) -> Vec<Song> {
    state.lock().unwrap().songs.clone()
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

#[tauri::command]
fn load_song(
    app: tauri::AppHandle,
    state: State<'_, Mutex<AppState>>,
    idx: usize,
    auto_play: bool,
) -> PlaybackState {
    let mut st = state.lock().unwrap();
    st.load_song_inner(idx, auto_play);
    let snap = st.snapshot(is_lyrics_visible(&app));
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
    let mut st = state.lock().unwrap();
    if st.paused_by_hover {
        st.paused_by_hover = false;
        if !st.audio.is_playing {
            st.audio.resume();
        }
    }
}

#[tauri::command]
fn seek_ms(app: tauri::AppHandle, state: State<'_, Mutex<AppState>>, ms: u64) -> PlaybackState {
    let mut st = state.lock().unwrap();
    st.audio.seek_ms(ms);
    st.sync_playback();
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
    if let Some(i) = st.current_idx {
        if let Some(song) = st.songs.get(i) {
            if let Some(line) = song.analysis.lines.get(line_idx) {
                let ms = (line.time * 1000.0) as u64;
                st.active_line_idx = line_idx;
                st.audio.seek_ms(ms);
                if !st.audio.is_playing {
                    st.audio.resume();
                }
            }
        }
    }
    let snap = st.snapshot(is_lyrics_visible(&app));
    let _ = app.emit("state-changed", snap.clone());
    snap
}

#[tauri::command]
fn prev_line(app: tauri::AppHandle, state: State<'_, Mutex<AppState>>) -> PlaybackState {
    let mut st = state.lock().unwrap();
    let target = st.active_line_idx.saturating_sub(1);
    if let Some(i) = st.current_idx {
        if let Some(line) = st.songs.get(i).and_then(|s| s.analysis.lines.get(target)) {
            let ms = (line.time * 1000.0) as u64;
            st.active_line_idx = target;
            st.audio.seek_ms(ms);
        }
    }
    let snap = st.snapshot(is_lyrics_visible(&app));
    let _ = app.emit("state-changed", snap.clone());
    snap
}

#[tauri::command]
fn next_line(app: tauri::AppHandle, state: State<'_, Mutex<AppState>>) -> PlaybackState {
    let mut st = state.lock().unwrap();
    if let Some(i) = st.current_idx {
        if let Some(song) = st.songs.get(i) {
            if st.active_line_idx + 1 < song.analysis.lines.len() {
                let target = st.active_line_idx + 1;
                let ms = (song.analysis.lines[target].time * 1000.0) as u64;
                st.active_line_idx = target;
                st.audio.seek_ms(ms);
            }
        }
    }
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
    let m = match mode.as_str() {
        "shuffle" | "single" | "sentence" | "list" => mode,
        _ => "list".to_string(),
    };
    st.loop_mode = m.clone();
    st.is_loop_sentence = m == "sentence";
    let snap = st.snapshot(is_lyrics_visible(&app));
    let _ = app.emit("state-changed", snap.clone());
    snap
}

#[tauri::command]
fn toggle_loop_sentence(app: tauri::AppHandle, state: State<'_, Mutex<AppState>>) -> PlaybackState {
    let mut st = state.lock().unwrap_or_else(|e| e.into_inner());
    st.is_loop_sentence = !st.is_loop_sentence;
    st.loop_mode = if st.is_loop_sentence { "sentence".into() } else { "list".into() };
    let snap = st.snapshot(is_lyrics_visible(&app));
    let _ = app.emit("state-changed", snap.clone());
    snap
}

#[tauri::command]
fn lookup_word(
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
            st.log.record_hover(
                &media_dir,
                &word,
                &lemma,
                &entry.zh_explain,
                &entry.phonetic,
                &song_title,
            );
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
            st.log.record_hover(
                &media_dir,
                &word,
                &lemma,
                &e.zh_explain,
                &e.phonetic,
                &song_title,
            );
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
async fn lookup_word_ai(
    app: tauri::AppHandle,
    word: String,
    line_text: String,
) -> String {
    tauri::async_runtime::spawn_blocking(move || {
        let state = app.state::<Mutex<AppState>>();
        let ai = app.state::<Mutex<AiWorkerState>>();
        let (ai_mode, reference) = {
            let st = state.lock().unwrap_or_else(|e| e.into_inner());
            let normalized = word.trim().to_lowercase();
            let reference = st.dict.get_local(&normalized, &normalized)
                .or_else(|| st.dict.oxford.get(&normalized).cloned())
                .map(|entry| format!("{} {}", entry.zh_explain, entry.definition));
            (st.settings.ai_mode.clone(), reference)
        };
        if ai_mode != "always" || word.trim().is_empty() || line_text.trim().is_empty() {
            return String::new();
        }
        let key = format!("guided|{}|{}", word.trim().to_lowercase(), line_text.trim());
        {
            let st = ai.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(cached) = st.cache.get(&key) {
                return cached.clone();
            }
        }
        let req = serde_json::json!({
            "cmd": "hover",
            "word": word,
            "line": line_text,
            "reference": reference,
        });
        let mut st = ai.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(resp) = st.call_json(&req) {
            if let Some(ctx_txt) = resp.get("context").and_then(|v| v.as_str()) {
                let trimmed = ctx_txt.trim().to_string();
                if !trimmed.is_empty() {
                    st.cache.insert(key, trimmed.clone());
                    st.save_cache();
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
fn get_settings(state: State<'_, Mutex<AppState>>) -> AppSettings {
    state.lock().unwrap_or_else(|e| e.into_inner()).settings.clone()
}

#[tauri::command]
fn save_settings(
    state: State<'_, Mutex<AppState>>,
    ai: State<'_, Mutex<AiWorkerState>>,
    ai_mode: String,
    quiz_enabled: bool,
    study_level: Option<String>,
    study_style: Option<String>,
) -> AppSettings {
    let mut st = state.lock().unwrap_or_else(|e| e.into_inner());
    st.settings.ai_mode = ai_mode.clone();
    st.settings.quiz_enabled = quiz_enabled;
    if let Some(level) = study_level.filter(|level| matches!(level.as_str(), "" | "A2" | "B1" | "B2" | "C1")) {
        st.settings.study_level = level;
    }
    if let Some(style) = study_style.filter(|style| matches!(style.as_str(), "" | "pop" | "folk" | "rock" | "chill")) {
        st.settings.study_style = style;
    }
    st.settings.save(&st.media_dir);
    let saved = st.settings.clone();
    drop(st);
    if ai_mode == "off" {
        let mut aist = ai.lock().unwrap_or_else(|e| e.into_inner());
        if let Some((mut ch, _, _)) = aist.child.take() {
            let _ = ch.kill();
            let _ = ch.wait();
        }
    }
    saved
}

#[tauri::command]
fn get_quiz_question(state: State<'_, Mutex<AppState>>) -> Option<QuizQuestion> {
    let st = state.lock().unwrap_or_else(|e| e.into_inner());
    if !st.settings.quiz_enabled {
        return None;
    }
    generate_quiz(&st.log, &st.dict)
}

#[tauri::command]
fn finish_quiz(app: tauri::AppHandle, state: State<'_, Mutex<AppState>>, resume_play: bool) {
    let mut st = state.lock().unwrap_or_else(|e| e.into_inner());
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
    state: State<'_, Mutex<AppState>>,
    level: String,
    style: String,
) -> OnboardReply {
    let mut st = state.lock().unwrap_or_else(|error| error.into_inner());
    st.settings.study_level = match level.as_str() {
        "A2" => "A2", "B1" | "5.5" => "B1", "C1" | "7.5" => "C1", _ => "B2",
    }.into();
    st.settings.study_style = match style.as_str() {
        "folk" | "rock" | "chill" => style, _ => "pop".into(),
    };
    st.settings.save(&st.media_dir);
    let result = recommend_for_chat(&st.songs, &st.log, &st.settings, "推荐");
    OnboardReply { message: result.reply, suggested_queries: result.suggested_queries }
}

#[tauri::command]
fn quit_app(app: tauri::AppHandle, state: State<'_, Mutex<AppState>>) {
    state.lock().unwrap().audio.close();
    app.exit(0);
}

#[tauri::command]
fn toggle_lyrics_window(app: tauri::AppHandle) -> bool {
    if let Some(win) = app.get_webview_window("lyrics") {
        let vis = win.is_visible().unwrap_or(false);
        if vis {
            let _ = win.hide();
            return false;
        } else {
            let _ = win.show();
            let _ = win.set_focus();
            return true;
        }
    }
    false
}

#[tauri::command]
fn open_chat_tab(app: tauri::AppHandle) {
    if let Some(win) = app.get_webview_window("lyrics") {
        let _ = win.show();
        let _ = win.set_focus();
    }
    let _ = app.emit("switch-card-tab", "chat");
}

fn run_ingest_helper(
    app: &tauri::AppHandle,
    state: &State<'_, Mutex<AppState>>,
    query: &str,
) -> BotReply {
    if query.is_empty() || query.chars().count() > 160 || query.contains(['\n', '\r', '\0']) || query.starts_with('-') {
        return BotReply::text("请输入歌手或歌名，最多 160 个字符。");
    }
    let (base_dir, use_ai) = {
        let mut st = state.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(index) = st.songs.iter().position(|song| {
            let names = [track_text(&song.artist, &song.title), format!("{} {}", song.artist, song.title)];
            song.mp3_path(&st.media_dir).is_some() && names.iter().any(|name| name.eq_ignore_ascii_case(query))
        }) {
            let label = track_text(&st.songs[index].artist, &st.songs[index].title);
            st.load_song_inner(index, true);
            let message = if st.audio.is_playing {
                format!("正在播放曲库中的 {label}。")
            } else {
                format!("已选中曲库中的 {label}。音频未能播放。")
            };
            return BotReply { action_song_idx: Some(index), ..BotReply::text(message) };
        }
        (st.base_dir.clone(), st.settings.ai_mode != "off")
    };
    let script = base_dir.join("backend").join("cli_ingest.py");
    let mut cmd_proc = Command::new("python");
    cmd_proc.arg(&script).env("PYTHONIOENCODING", "utf-8");
    if !use_ai {
        cmd_proc.arg("--no-ai");
    }
    cmd_proc.arg(query).creation_flags(0x08000000);
    let output = cmd_proc.output();
    match output {
        Ok(out) => {
            let s = String::from_utf8_lossy(&out.stdout).to_string();
            let last = s.lines().last().unwrap_or("").trim();
            if let Ok(v) = serde_json::from_str::<serde_json::Value>(last) {
                if v.get("ok").and_then(|b| b.as_bool()) == Some(true) {
                    let title = v.get("title").and_then(|t| t.as_str()).unwrap_or("").to_string();
                    let artist = v.get("artist").and_then(|a| a.as_str()).unwrap_or("").to_string();
                    let id = v.get("song_id").and_then(|i| i.as_str()).unwrap_or("").to_string();
                    let mut st = state.lock().unwrap_or_else(|e| e.into_inner());
                    st.songs = load_songs(&st.media_dir);
                    let new_idx = st.songs.iter().position(|x| x.id == id);
                    if let Some(i) = new_idx {
                        st.load_song_inner(i, true);
                    }
                    let playing = new_idx.is_some() && st.audio.is_playing;
                    let snap = st.snapshot(is_lyrics_visible(app));
                    drop(st);
                    let _ = app.emit("songs-updated", ());
                    let _ = app.emit("state-changed", snap);
                    BotReply {
                        reply: if playing {
                            format!("✅ 已入库并开始播放：《{title}》— {artist}")
                        } else {
                            format!("已保存《{title}》— {artist} 的歌词和分析。本地音频不可用。")
                        },
                        action_song_idx: new_idx,
                        songs_updated: true,
                        suggested_queries: Vec::new(),
                    }
                } else {
                    let err = v.get("error").and_then(|e| e.as_str()).unwrap_or("入库失败");
                    BotReply::text(format!("❌ 搜歌失败：{}", err))
                }
            } else {
                BotReply::text(format!("❌ 搜歌脚本返回异常：{}", last))
            }
        }
        Err(e) => BotReply::text(format!("❌ 无法启动搜歌助手：{}", e)),
    }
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
        bot_command_sync(&app, &state, &ai, &cmd, &history[history.len().saturating_sub(4)..])
    })
    .await
    .unwrap_or(BotReply::text("❌ 后台处理异常，请重试。"))
}

fn recommend_for_chat(songs: &[Song], log: &StudyLog, settings: &AppSettings, query: &str) -> BotReply {
    let level = singo::level_in(query).unwrap_or(&settings.study_level);
    let style = [("摇滚", "rock"), ("民谣", "folk"), ("流行", "pop"), ("舒缓", "chill")]
        .into_iter().find(|(name, _)| query.contains(name)).map(|(_, style)| style);
    let slow = query.contains("慢") || query.contains("slow");
    let mut picks: Vec<_> = singo::PICKS.iter().filter(|song| {
        (level.is_empty() || song.level.eq_ignore_ascii_case(level))
            && (!slow || song.slow)
            && style.is_none_or(|style| song.style == style)
    }).collect();
    picks.sort_by_key(|song| {
        let plays = songs.iter().find(|local| {
            local.artist.eq_ignore_ascii_case(song.artist) && local.title.eq_ignore_ascii_case(song.title)
        }).and_then(|local| log.songs.get(&local.id)).map_or(0, |stat| stat.plays);
        (song.style != settings.study_style, plays)
    });
    if picks.is_empty() {
        return BotReply::text("现有推荐资料里没有同时符合这些条件的歌曲。可以换一个难度或曲风再问。");
    }
    let count = if query.contains("一首") || query.contains("1 首") { 1 } else { 2 };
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
    let low = query.to_lowercase().replace('’', "'");
    let clues = singo::words(&low);
    let mut matches = Vec::new();
    let is_clue = ["歌词", "副歌", "有一句"].iter().any(|word| low.contains(word));
    for song in songs {
        let title = song.title.to_lowercase();
        let artist = song.artist.to_lowercase();
        let lyric_match = is_clue && song.analysis.lines.iter().any(|line| {
            let lyric = line.raw_text.to_lowercase().replace('’', "'");
            let tokens = singo::words(&lyric);
            tokens.windows(4).any(|part| clues.windows(4).any(|clue| clue == part))
        });
        if (!title.is_empty() && low.contains(&title) && (!is_clue || low.contains(&artist))) || lyric_match {
            matches.push(track_text(&song.artist, &song.title));
        }
    }
    for song in singo::PICKS {
        let title = song.title.to_lowercase();
        let title_tokens = singo::words(&title);
        if !title_tokens.is_empty()
            && clues.windows(title_tokens.len()).any(|words| words == title_tokens)
            && (!is_clue || title_tokens.len() >= 3) {
            let label = track_text(song.artist, song.title);
            if !matches.iter().any(|item| item.eq_ignore_ascii_case(&label)) {
                matches.push(label);
            }
        }
    }
    if !matches.is_empty() {
        matches.truncate(3);
        return BotReply::with_queries("这些歌曲和请求中的线索相符。点击候选项确认搜索。", matches);
    }
    if is_clue || query.is_empty() || singo::words(query).is_empty() || query.chars().count() > 160 {
        return BotReply::text("没能从本地资料确认歌曲。请提供歌名、歌手，或输入「搜 歌名」。");
    }
    BotReply::with_queries("点击下方按钮，用你提供的关键词搜歌。", vec![query.to_string()])
}

fn search_track_name(songs: &[Song], query: &str) -> Option<String> {
    songs.iter().map(|song| (song.artist.as_str(), song.title.as_str()))
        .chain(singo::PICKS.iter().map(|song| (song.artist, song.title)))
        .find(|(artist, title)| {
            format!("{artist} {title}").eq_ignore_ascii_case(query)
                || format!("{title} {artist}").eq_ignore_ascii_case(query)
        })
        .map(|(artist, title)| track_text(artist, title))
}

fn bot_command_sync(
    app: &tauri::AppHandle,
    state: &State<'_, Mutex<AppState>>,
    ai: &State<'_, Mutex<AiWorkerState>>,
    cmd: &str,
    history: &[ChatTurn],
) -> BotReply {
    let trimmed = cmd.trim();
    if trimmed.is_empty() {
        return BotReply::text("请输入指令，例如：推荐 / 讲这句 / 常查词 / 搜 Adele");
    }

    if trimmed.chars().count() > 800 {
        return BotReply::text("请把问题缩短到 800 字符以内。");
    }

    let low_cmd = trimmed.to_lowercase();
    if let Some(query) = trimmed.strip_prefix("搜 ").or_else(|| {
        trimmed.get(..7).filter(|prefix| prefix.eq_ignore_ascii_case("search "))
            .and_then(|_| trimmed.get(7..))
    }) {
        let query = query.trim();
        let known = {
            let st = state.lock().unwrap_or_else(|error| error.into_inner());
            search_track_name(&st.songs, query)
        };
        return run_ingest_helper(app, state, known.as_deref().unwrap_or(query));
    }

    let mut st = state.lock().unwrap_or_else(|error| error.into_inner());
    if let Some(reply) = singo::help_reply(trimmed) {
        return BotReply::text(reply);
    }
    if trimmed == "学习进度" || trimmed.contains("我的学习进度") {
        let level = if st.settings.study_level.is_empty() { "未设置" } else { &st.settings.study_level };
        let plays: u64 = st.log.songs.values().map(|song| u64::from(song.plays)).sum();
        let lookups: u64 = st.log.words.values().map(|word| u64::from(word.count)).sum();
        return BotReply::text(format!(
            "学习目标：{level}\n查过 {} 个不同单词，共 {lookups} 次。\n播放过 {} 首歌，共 {plays} 次。\n输入「常查词」可复习高频生词。",
            st.log.words.len(), st.log.songs.len()
        ));
    }
    if matches!(low_cmd.as_str(), "搜" | "搜歌" | "search") {
        return BotReply::text("输入「搜 歌名」或「搜 歌手 - 歌名」。");
    }
    if let Some(query) = singo::search_request(trimmed) {
        return prepare_search(&st.songs, query);
    }
    let request = trimmed.strip_prefix("请").unwrap_or(trimmed).trim_start();
    let request = request.strip_prefix("帮我").unwrap_or(request).trim_start();
    if (request.starts_with("推荐") && (request.contains('歌') || singo::level_in(request).is_some()))
        || low_cmd.starts_with("recommend ") {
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
    if low_cmd == "关闭ai" || low_cmd == "关闭 ai" {
        st.settings.ai_mode = "off".into();
        st.settings.save(&st.media_dir);
        drop(st);
        if let Some((mut worker, _, _)) = ai.lock().unwrap_or_else(|e| e.into_inner()).child.take() {
            let _ = worker.kill();
            let _ = worker.wait();
        }
        return BotReply::text("✅ 已切换为「关闭 AI（低配兼容）」模式。");
    }
    if low_cmd == "开启ai" || low_cmd == "开启 ai" {
        st.settings.ai_mode = "essential".into();
        st.settings.save(&st.media_dir);
        return BotReply::text("✅ 已开启「按需轻量 AI」模式。");
    }
    if matches!(request, "单句循环" | "单曲循环" | "随机播放" | "列表循环") {
        let m = if request.contains("单句") { "sentence" } else if request.contains("单曲") { "single" } else if request.contains("随机") { "shuffle" } else { "list" };
        st.loop_mode = m.into();
        st.is_loop_sentence = m == "sentence";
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

    if let Some(term) = singo::dictionary_term(trimmed) {
        let term = term.trim().to_lowercase();
        if let Some(entry) = st.dict.get_local(&term, &term).or_else(|| st.dict.oxford.get(&term).cloned()) {
            let media_dir = st.media_dir.clone();
            st.log.record_hover(&media_dir, &term, &term, &entry.zh_explain, &entry.phonetic, "");
            return BotReply::text(format!("{} {} {}\n{}\n{}", entry.word, entry.phonetic, entry.cefr, entry.zh_explain, entry.definition).trim());
        }
        if trimmed.starts_with("查词 ") {
            return BotReply::text("本地词典没有查到该词。请试一下单词原形。");
        }
    }

    let wants_lyric = ["讲这句", "这句歌词", "当前歌词", "翻译这句", "这句怎么"]
        .iter().any(|term| trimmed.contains(term));
    let song = st.current_idx.and_then(|index| st.songs.get(index));
    let line = song.and_then(|song| song.analysis.lines.get(st.active_line_idx));
    let phrase_hints = phrase_notes(trimmed);
    if !wants_lyric && !phrase_hints.is_empty() {
        return BotReply::text(phrase_hints.join("\n"));
    }
    if wants_lyric && line.is_none() && phrase_hints.is_empty() && singo::words(trimmed).len() < 3 {
        return BotReply::text("当前没有歌词可讲。请选一首歌，或把歌词句子贴到对话里。");
    }
    let lyric_hint = if phrase_hints.is_empty() {
        line.filter(|_| wants_lyric).map(|line| explain_line_fast(
            line, song.map_or("", |song| song.grammar_focus.as_str()),
        ))
    } else {
        Some(phrase_hints.join("\n"))
    };
    let song_title = song.filter(|_| wants_lyric).map(|song| track_text(&song.artist, &song.title));
    let line_text = line.filter(|_| wants_lyric).map(|line| line.raw_text.clone());
    let ai_mode = st.settings.ai_mode.clone();
    let level = st.settings.study_level.clone();
    drop(st);

    if ai_mode == "off" {
        return BotReply::text(lyric_hint.unwrap_or_else(|| "当前已关闭 AI。可用「查词 单词」「推荐」「讲这句」或「搜 歌名」。".into()));
    }

    let req = serde_json::json!({
        "cmd": "chat",
        "query": trimmed,
        "song": song_title,
        "line": line_text,
        "reference": lyric_hint,
        "level": level,
        "history": history,
    });
    if let Some(resp) = ai.lock().unwrap_or_else(|e| e.into_inner()).call_json(&req) {
        if resp.get("ok").and_then(|v| v.as_bool()) == Some(true) {
            if let Some(reply) = resp.get("reply").and_then(|v| v.as_str()).filter(|v| !v.trim().is_empty()) {
                return BotReply::text(format!("{reply}\n\nAI 生成 · 可对照词典或歌词核实"));
            }
        }
    }

    BotReply::text(lyric_hint.unwrap_or_else(|| "本地 AI 暂不可用。请确认 Python 依赖和模型文件已安装。".into()))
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
    fn a_b1_followup_uses_the_previous_question() {
        let question = "你明白我说的 B1 歌曲的意思吗？";
        let followup = "额……所以是什么意思？";
        let history = [ChatTurn { question: question.into(), answer: "你在问 B1。".into() }];
        assert!(singo::study_note(question, &[]).unwrap().contains("CEFR"));
        assert!(singo::study_note(followup, &[]).is_none());
        assert_eq!(singo::study_note(followup, &history), singo::study_note(question, &[]));
        assert!(singo::study_note("为什么 she goes，不能用 go？", &[]).unwrap().contains("Does she go"));
        assert!(singo::study_note("I have lived here for five years 和 I lived here for five years 有何不同？", &[])
            .unwrap().contains("一般过去时"));
        let grammar = [ChatTurn { question: "什么是第二条件句？".into(), answer: "if + 一般过去时".into() }];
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
        assert_eq!(search_track_name(&[], "Adele Someone Like You").as_deref(), Some("Adele - Someone Like You"));
        assert!(!known.songs_updated);
        let unknown = prepare_search(&[], "一首歌，歌词里有 a road across the paper sky");
        assert!(unknown.suggested_queries.is_empty());
        assert!(unknown.reply.contains("请提供歌名"));
    }

    #[test]
    fn old_settings_keep_existing_preferences() {
        let settings: AppSettings = serde_json::from_str(r#"{"ai_mode":"off","quiz_enabled":false,"volume":21}"#).unwrap();
        assert_eq!(settings.ai_mode, "off");
        assert!(!settings.quiz_enabled);
        assert_eq!(settings.volume, 21);
        assert!(settings.study_level.is_empty());
        assert!(settings.study_style.is_empty());
    }
}

fn main() {
    let base_dir = resolve_base_dir();
    let app_state = AppState::new(base_dir.clone());
    let ai_state = AiWorkerState::new(base_dir);

    tauri::Builder::default()
        .manage(Mutex::new(app_state))
        .manage(Mutex::new(ai_state))
        .setup(|app| {
            let i_bot = MenuItem::with_id(app, "toggle_bot", "显示 / 隐藏 Singo", true, None::<&str>)?;
            let i_lyr = MenuItem::with_id(app, "toggle_lyrics", "显示 / 隐藏 歌词窗", true, None::<&str>)?;
            let i_chat = MenuItem::with_id(app, "toggle_chat", "打开 Singo 对话", true, None::<&str>)?;
            let i_set = MenuItem::with_id(app, "open_settings", "设置 (AI / 小考)", true, None::<&str>)?;
            let i_play = MenuItem::with_id(app, "toggle_play", "播放 / 暂停", true, None::<&str>)?;
            let sep = PredefinedMenuItem::separator(app)?;
            let i_quit = MenuItem::with_id(app, "quit", "彻底退出 SingLingo", true, None::<&str>)?;

            let menu = MenuBuilder::new(app)
                .items(&[&i_bot, &i_lyr, &i_chat, &i_set, &i_play, &sep, &i_quit])
                .build()?;

            let _tray = TrayIconBuilder::new()
                .icon(app.default_window_icon().unwrap().clone())
                .tooltip("SingLingo · Singo 英语歌词伴学")
                .menu(&menu)
                .show_menu_on_left_click(false)
                .on_menu_event(|app, event| match event.id.as_ref() {
                    "toggle_bot" => {
                        if let Some(w) = app.get_webview_window("bot") {
                            if w.is_visible().unwrap_or(false) {
                                let _ = w.hide();
                            } else {
                                let _ = w.show();
                                let _ = w.set_focus();
                            }
                        }
                    }
                    "toggle_lyrics" => {
                        if let Some(w) = app.get_webview_window("lyrics") {
                            if w.is_visible().unwrap_or(false) {
                                let _ = w.hide();
                            } else {
                                let _ = w.show();
                                let _ = w.set_focus();
                            }
                        }
                    }
                    "toggle_chat" => {
                        if let Some(w) = app.get_webview_window("lyrics") {
                            let _ = w.show();
                            let _ = w.set_focus();
                        }
                        let _ = app.emit("switch-card-tab", "chat");
                    }
                    "open_settings" => {
                        if let Some(w) = app.get_webview_window("lyrics") {
                            let _ = w.show();
                            let _ = w.set_focus();
                        }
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
                        if let Some(st_m) = app.try_state::<Mutex<AppState>>() {
                            st_m.lock().unwrap().audio.close();
                        }
                        app.exit(0);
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
                        let app = tray.app_handle();
                        if let Some(w) = app.get_webview_window("bot") {
                            if w.is_visible().unwrap_or(false) {
                                let _ = w.hide();
                            } else {
                                let _ = w.show();
                                let _ = w.set_focus();
                            }
                        }
                    }
                })
                .build(app)?;

            // Position Bot and Lyrics side-by-side without overlap on startup
            if let Some(bot_win) = app.get_webview_window("bot") {
                if let Ok(Some(mon)) = bot_win.current_monitor() {
                    let sf = mon.scale_factor();
                    let sw = (mon.size().width as f64 / sf) as i32;
                    let sh = (mon.size().height as f64 / sf) as i32;
                    let mp = mon.position();
                    let mx = (mp.x as f64 / sf) as i32;
                    let my = (mp.y as f64 / sf) as i32;

                    let bot_x = mx + (sw / 2) - 350;
                    let bot_y = my + (sh / 2) - 132;
                    let lyr_x = bot_x + 284;
                    let lyr_y = my + (sh / 2) - 235;

                    let _ = bot_win.set_position(tauri::Position::Logical(
                        tauri::LogicalPosition::new(bot_x as f64, bot_y as f64),
                    ));
                    if let Some(lyr_win) = app.get_webview_window("lyrics") {
                        let _ = lyr_win.set_position(tauri::Position::Logical(
                            tauri::LogicalPosition::new(lyr_x as f64, lyr_y as f64),
                        ));
                        let _ = lyr_win.show();
                    }
                }
                let _ = bot_win.show();
                let _ = bot_win.set_focus();
            }

            // Warm the model only when continuous AI mode is selected.
            let app_warm = app.handle().clone();
            std::thread::spawn(move || {
                std::thread::sleep(std::time::Duration::from_secs(2));
                let mode = app_warm
                    .state::<Mutex<AppState>>()
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .settings
                    .ai_mode
                    .clone();
                if mode == "always" {
                    let req = serde_json::json!({ "cmd": "ping" });
                    let _ = app_warm
                        .state::<Mutex<AiWorkerState>>()
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .call_json(&req);
                }
            });

            Ok(())
        })
        .on_window_event(|window, event| {
            if let tauri::WindowEvent::CloseRequested { api, .. } = event {
                api.prevent_close();
                let _ = window.hide();
            }
        })
        .invoke_handler(tauri::generate_handler![
            get_songs,
            get_state,
            load_song,
            toggle_play,
            pause_for_hover,
            resume_from_hover,
            seek_ms,
            seek_line,
            prev_line,
            next_line,
            next_song,
            set_volume,
            set_loop_mode,
            toggle_loop_sentence,
            lookup_word,
            lookup_word_ai,
            bot_command,
            toggle_lyrics_window,
            open_chat_tab,
            get_settings,
            save_settings,
            get_quiz_question,
            finish_quiz,
            onboard_recommend,
            quit_app,
        ])
        .run(tauri::generate_context!())
        .expect("error while running tauri application");
}
