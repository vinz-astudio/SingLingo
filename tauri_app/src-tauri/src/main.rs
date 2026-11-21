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

struct AiWorkerState {
    base_dir: PathBuf,
    provider: String,
    failed: bool,
    child: Option<(Child, ChildStdin, BufReader<ChildStdout>)>,
}

impl AiWorkerState {
    fn new(base_dir: PathBuf) -> Self {
        Self {
            base_dir,
            provider: String::new(),
            failed: false,
            child: None,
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
            let mut cmd = Command::new("python");
            cmd.arg(&script)
                .env("SINGO_PROVIDER", &self.provider)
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
    dict: DictionaryStore,
    log: StudyLog,
    settings: AppSettings,
    pending_quiz_resume: bool,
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
    lyrics_visible: bool,
}

#[derive(Clone, Serialize)]
struct BotReply {
    reply: String,
    action_song_idx: Option<usize>,
    songs_updated: bool,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    suggested_queries: Vec<String>,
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
            pending_import_id: None,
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
            pending_chat_import: singo::PendingImport::default(),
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
async fn explain_current_lyric(app: tauri::AppHandle) -> BotReply {
    tauri::async_runtime::spawn_blocking(move || {
        let (mode, line) = {
            let state = app.state::<Mutex<AppState>>();
            let mut st = state.lock().unwrap_or_else(|e| e.into_inner());
            st.pending_chat_import.clear();
            let line = st.current_idx.and_then(|i| st.songs.get(i))
                .and_then(|song| song.analysis.lines.get(st.active_line_idx))
                .map(|line| line.raw_text.clone());
            (st.settings.ai_mode.clone(), line)
        };
        let Some(line) = line.filter(|line| !line.trim().is_empty()) else {
            return BotReply::text("请先选一首有歌词的歌。");
        };
        let worker = app.state::<Mutex<AiWorkerState>>();
        let mut worker = worker.lock().unwrap_or_else(|e| e.into_inner());
        if !matches!(worker.capability(&mode), "guided" | "conversation") {
            return BotReply::text("当前 AI 无法处理歌词。可使用「本地讲解」或到设置检查。");
        }
        let req = serde_json::json!({ "cmd": "explain", "line": line });
        if let Some(response) = worker.call_json(&req).filter(|r| r["ok"] == true) {
            if let Some(reply) = response["reply"].as_str().filter(|s| !s.trim().is_empty()) {
                return BotReply::text(format!("{reply}\n\nAI 生成 · 可对照原句核实"));
            }
        }
        worker.failed = true;
        BotReply::text("AI 未能完成这句讲解。可使用「本地讲解」，也可以到设置重试。")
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
    let changed = matches!(ai_mode.as_str(), "off" | "advanced" | "api") && st.settings.ai_mode != ai_mode;
    if changed {
        st.settings.ai_mode = ai_mode;
        st.pending_chat_import.clear();
    }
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
    if changed {
        ai.lock().unwrap_or_else(|e| e.into_inner()).select(&saved.ai_mode);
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
    let songs = load_songs(&st.media_dir);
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
    let mut picks: Vec<_> = singo::PICKS.iter().filter(|song| {
        let label = track_text(song.artist, song.title);
        (level.is_empty() || song.level.eq_ignore_ascii_case(level))
            && (!options.slow || song.slow)
            && style.is_none_or(|style| song.style == style)
            && (!options.fresh || (!songs.iter().any(|local| {
                local.artist.eq_ignore_ascii_case(song.artist) && local.title.eq_ignore_ascii_case(song.title)
            }) && !history.iter().any(|turn| turn.queries.contains(&label))))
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

fn call_song_cli(base_dir: &Path, args: &[&str]) -> Result<serde_json::Value, String> {
    let script = base_dir.join("backend").join("cli_ingest.py");
    if !script.is_file() {
        return Err("找不到搜歌脚本。请将 SingLingo.exe 放在完整项目目录中。".into());
    }
    let output = Command::new("python")
        .arg(script).args(args).env("PYTHONIOENCODING", "utf-8")
        .creation_flags(0x08000000).output()
        .map_err(|_| "无法启动搜歌助手。请检查 Python 是否已安装。".to_owned())?;
    decode_song_cli_response(&output.stdout, output.status.success())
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
        return BotReply::text("请输入指令，例如：推荐 / 讲这句 / 常查词 / 搜 Adele");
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
            st.log.record_hover(&media_dir, &term, &term, &entry.zh_explain, &entry.phonetic, "");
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
            line, song.map_or("", |song| song.grammar_focus.as_str()),
        ))
    } else {
        Some(phrase_hints.join("\n"))
    };
    let song_title = song.map(|song| track_text(&song.artist, &song.title));
    let line_text = line.map(|line| line.raw_text.clone());
    let candidates = recent_track_candidates(history);
    let ai_mode = st.settings.ai_mode.clone();
    let level = st.settings.study_level.clone();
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
        "history": history,
        "candidates": candidates,
    });
    let response = worker.call_json(&req);
    if response.as_ref().is_none_or(|value| value["ok"] != true) {
        worker.failed = true;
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
            let i_chat = MenuItem::with_id(app, "toggle_chat", "打开 Singo 伴学", true, None::<&str>)?;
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
            singo_capability,
            explain_current_lyric,
            search_songs,
            import_song_candidate,
            bot_command,
            confirm_chat_import,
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
