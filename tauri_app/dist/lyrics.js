const { invoke } = window.__TAURI__.core;
const { getCurrentWindow } = window.__TAURI__.window;
const { listen } = window.__TAURI__.event;

const lyrWin = getCurrentWindow();
let songs = [];
let state = { song_idx: 0, active_line_idx: 0, pos_ms: 0, len_ms: 1, is_playing: false };
let lyricMode = "auto"; // "auto" | "line" | "article"
let manualScrollUntil = 0;
let scrubbing = false;
let lastRenderedSongIdx = -1;
let lastRenderedLineIdx = -1;

let activeTab = "lyrics"; // "lyrics" | "chat" | "settings"
let currentAiMode = "essential";

const tabLyrics = document.getElementById("tabLyrics");
const tabChat = document.getElementById("tabChat");
const tabSettings = document.getElementById("tabSettings");
const lyricsView = document.getElementById("lyricsView");
const chatView = document.getElementById("chatView");
const settingsView = document.getElementById("settingsView");
const chatMsgs = document.getElementById("chatMsgs");
const chatInput = document.getElementById("chatInput");
const btnMode = document.getElementById("btnMode");
const ieltsFilter = document.getElementById("ieltsFilter");
const songSelect = document.getElementById("songSelect");
const compactTitle = document.getElementById("compactTitle");
const grammarBanner = document.getElementById("grammarBanner");
const lineFocusBox = document.getElementById("lineFocusBox");
const singingBadge = document.getElementById("singingBadge");
const focusTokens = document.getElementById("focusTokens");
const nextPreview = document.getElementById("nextPreview");
const articleScroll = document.getElementById("articleScroll");
const curTime = document.getElementById("curTime");
const totTime = document.getElementById("totTime");
const scrubBar = document.getElementById("scrubBar");
const tooltip = document.getElementById("wordTooltip");
const btnSend = document.getElementById("btnSend");
const clearChat = document.getElementById("clearChat");
const chatStorageKey = "singlingo.chat.v1";
let chatBusy = false;
let chatHistory = [];
try {
  const saved = JSON.parse(localStorage.getItem(chatStorageKey) || "[]");
  if (Array.isArray(saved)) {
    chatHistory = saved.filter((turn) => typeof turn?.question === "string" && typeof turn.answer === "string").slice(-40);
  }
} catch {
  // The session can still use chat when storage is unavailable.
}

function setTab(tab) {
  activeTab = tab;
  tabLyrics.classList.toggle("active", tab === "lyrics");
  tabChat.classList.toggle("active", tab === "chat");
  tabSettings.classList.toggle("active", tab === "settings");
  lyricsView.style.display = tab === "lyrics" ? "flex" : "none";
  chatView.style.display = tab === "chat" ? "flex" : "none";
  settingsView.style.display = tab === "settings" ? "flex" : "none";
  updateChromeForHeight();
  if (tab === "chat") chatInput.focus();
  if (tab === "settings") loadSettingsIntoUi();
}

tabLyrics.addEventListener("click", () => setTab("lyrics"));
tabChat.addEventListener("click", () => setTab("chat"));
tabSettings.addEventListener("click", () => setTab("settings"));

function appendMsg(text, isUser, queries = []) {
  const div = document.createElement("div");
  div.className = `msg ${isUser ? "user" : "bot"}`;
  div.textContent = text;
  addSearchButtons(div, queries);
  chatMsgs.appendChild(div);
  chatMsgs.scrollTop = chatMsgs.scrollHeight;
  return div;
}

function addSearchButtons(message, queries) {
  if (!Array.isArray(queries) || !queries.length) return;
  const wrap = document.createElement("div");
  wrap.className = "chip-row";
  for (const query of queries) {
    if (typeof query !== "string") continue;
    const button = document.createElement("button");
    button.className = "chip";
    button.textContent = `搜 ${query}`;
    button.addEventListener("click", () => sendBotCmd(`搜 ${query}`));
    wrap.appendChild(button);
  }
  message.appendChild(wrap);
}

for (const turn of chatHistory) {
  appendMsg(turn.question, true);
  appendMsg(turn.answer, false, turn.queries);
}

clearChat.addEventListener("click", () => {
  if (!chatHistory.length || !window.confirm("清空本机对话记录？")) return;
  try {
    localStorage.removeItem(chatStorageKey);
  } catch {
    appendMsg("无法清空本机保存的对话。请重试。", false);
    return;
  }
  chatHistory = [];
  chatMsgs.replaceChildren();
  appendMsg("对话记录已清空。", false);
});

function submitChatInput() {
  if (chatBusy) return;
  const text = chatInput.value;
  chatInput.value = "";
  sendBotCmd(text);
}

async function sendBotCmd(cmd) {
  const text = cmd.trim();
  if (!text || chatBusy) return;
  chatBusy = true;
  btnSend.disabled = true;
  clearChat.disabled = true;
  appendMsg(text, true);
  const waitMsg = appendMsg("Singo 正在处理…", false);
  try {
    const history = chatHistory.slice(-4).map(({ question, answer }) => ({ question, answer }));
    const res = await invoke("bot_command", { cmd: text, history });
    waitMsg.textContent = res.reply;
    addSearchButtons(waitMsg, res.suggested_queries);
    chatHistory = [...chatHistory, { question: text, answer: res.reply, queries: res.suggested_queries }].slice(-40);
    try {
      localStorage.setItem(chatStorageKey, JSON.stringify(chatHistory));
    } catch {
      // Keep the conversation available in this session.
    }
  } catch (err) {
    waitMsg.textContent = "❌ 请求异常，请确认 Python 环境或设置。";
  } finally {
    chatBusy = false;
    btnSend.disabled = false;
    clearChat.disabled = false;
  }
}

document.querySelectorAll(".chip").forEach((c) => {
  c.addEventListener("click", () => sendBotCmd(c.dataset.cmd));
});
btnSend.addEventListener("click", submitChatInput);
chatInput.addEventListener("keydown", (e) => {
  if (e.key === "Enter" && !e.isComposing) submitChatInput();
});

const setQuizEnabled = document.getElementById("setQuizEnabled");
const studyLevel = document.getElementById("studyLevel");
const studyStyle = document.getElementById("studyStyle");
const quizBox = document.getElementById("quizBox");
const quizWord = document.getElementById("quizWord");
const quizMeta = document.getElementById("quizMeta");
const quizOptions = document.getElementById("quizOptions");
const quizFeedback = document.getElementById("quizFeedback");

let quizVisible = false;

async function loadSettingsIntoUi() {
  const s = await invoke("get_settings").catch(() => ({ ai_mode: "essential", quiz_enabled: true }));
  currentAiMode = s.ai_mode || "essential";
  setQuizEnabled.checked = s.quiz_enabled !== false;
  studyLevel.value = s.study_level || "";
  studyStyle.value = s.study_style || "";
  document.getElementById("obLevel").value = s.study_level || "B1";
  document.getElementById("obStyle").value = s.study_style || "pop";
  document.querySelectorAll('input[name="aiModeRadio"]').forEach((r) => {
    r.checked = r.value === currentAiMode;
    r.closest(".set-card")?.classList.toggle("selected", r.checked);
  });
}

async function persistSettings() {
  const checkedRadio = document.querySelector('input[name="aiModeRadio"]:checked');
  currentAiMode = checkedRadio ? checkedRadio.value : "essential";
  document.querySelectorAll(".set-card").forEach((c) => {
    c.classList.toggle("selected", c.dataset.mode === currentAiMode);
  });
  await invoke("save_settings", {
    aiMode: currentAiMode,
    quizEnabled: setQuizEnabled.checked,
    studyLevel: studyLevel.value,
    studyStyle: studyStyle.value,
  }).catch(() => {});
}

document.querySelectorAll('input[name="aiModeRadio"]').forEach((r) => {
  r.addEventListener("change", persistSettings);
});
setQuizEnabled.addEventListener("change", persistSettings);
studyLevel.addEventListener("change", persistSettings);
studyStyle.addEventListener("change", persistSettings);

function showQuiz(q) {
  if (!q || quizVisible) return;
  quizVisible = true;
  quizWord.textContent = q.word;
  quizMeta.textContent = `${q.phonetic ? q.phonetic + " · " : ""}${q.song ? "出自《" + q.song + "》" : ""}`;
  quizFeedback.textContent = "";
  quizOptions.innerHTML = "";
  let answered = false;
  q.options.forEach((optText, idx) => {
    const btn = document.createElement("button");
    btn.className = "quiz-opt";
    btn.textContent = optText;
    btn.addEventListener("click", () => {
      if (answered) return;
      answered = true;
      if (idx === q.correct_idx) {
        btn.classList.add("correct");
        quizFeedback.textContent = "✅ 记住了！";
      } else {
        btn.classList.add("wrong");
        quizOptions.children[q.correct_idx]?.classList.add("correct");
        quizFeedback.textContent = `💡 正确释义：${q.options[q.correct_idx]}`;
      }
      setTimeout(() => closeQuiz(true), 1200);
    });
    quizOptions.appendChild(btn);
  });
  quizBox.style.display = "flex";
  lyrWin.show().catch(() => {});
}

async function closeQuiz(resumePlay) {
  quizVisible = false;
  quizBox.style.display = "none";
  await invoke("finish_quiz", { resumePlay: !!resumePlay }).catch(() => {});
}

document.getElementById("btnQuizSkip").addEventListener("click", () => closeQuiz(true));
document.getElementById("btnDisableQuiz").addEventListener("click", async () => {
  setQuizEnabled.checked = false;
  await persistSettings();
  await closeQuiz(true);
});

listen("show-quiz", (e) => showQuiz(e.payload));

// Idle occasional quiz (every 8 minutes when app is open and not playing)
setInterval(async () => {
  if (!state.is_playing && !quizVisible && tooltip.style.display !== "block") {
    const q = await invoke("get_quiz_question").catch(() => null);
    if (q) showQuiz(q);
  }
}, 8 * 60 * 1000);

listen("open-settings", () => {
  setTab("settings");
});

listen("switch-card-tab", (e) => {
  setTab(e.payload === "chat" ? "chat" : "lyrics");
});

function fmtSec(ms) {
  const s = Math.max(0, Math.floor(ms / 1000));
  return `${String(Math.floor(s / 60)).padStart(2, "0")}:${String(s % 60).padStart(2, "0")}`;
}

function effectiveMode() {
  if (lyricMode !== "auto") return lyricMode;
  return window.innerHeight < 220 ? "line" : "article";
}

function updateChromeForHeight() {
  if (activeTab !== "lyrics") {
    btnMode.style.display = "none";
    ieltsFilter.style.display = "none";
    songSelect.style.display = "none";
    compactTitle.style.display = "block";
    return;
  }
  btnMode.style.display = "inline-block";
  const eff = effectiveMode();
  const short = window.innerHeight < 175;
  ieltsFilter.style.display = short ? "none" : "block";
  songSelect.style.display = short ? "none" : "block";
  compactTitle.style.display = short ? "block" : "none";
  grammarBanner.style.display = eff === "article" && !short ? "block" : "none";

  lineFocusBox.style.display = eff === "line" ? "flex" : "none";
  articleScroll.style.display = eff === "article" ? "flex" : "none";

  if (lyricMode === "auto") {
    btnMode.textContent = eff === "line" ? "✨ 自动·逐句" : "✨ 自动·文章";
  } else if (lyricMode === "line") {
    btnMode.textContent = "💬 逐句";
  } else {
    btnMode.textContent = "📄 文章";
  }
}

function populateSongSelect() {
  const filter = ieltsFilter.value;
  songSelect.innerHTML = "";
  songs.forEach((s, idx) => {
    const band = String(s.ielts_band || "");
    if (filter !== "ALL" && !band.includes(filter)) return;
    const opt = document.createElement("option");
    opt.value = idx;
    const lvl = band || s.analysis?.metrics?.difficulty_tier || "";
    opt.textContent = `${s.title} — ${s.artist} (${lvl})`;
    songSelect.appendChild(opt);
  });
  if (state.song_idx !== null) songSelect.value = state.song_idx;
}

// Hover-to-Pause + Bilingual Tooltip
let hoverTimer = null;
let pausedByHover = false;

function clearComboHighlight() {
  document.querySelectorAll(".tok.combo-hi").forEach((el) => el.classList.remove("combo-hi"));
}

function attachWordHover(el, tok, line, tokIdx, container) {
  el.addEventListener("mouseenter", (e) => {
    clearTimeout(hoverTimer);
    hoverTimer = setTimeout(async () => {
      const didPause = await invoke("pause_for_hover");
      if (didPause) pausedByHover = true;
      const song = songs[state.song_idx];
      const songTitle = song?.title || "";
      document.getElementById("tipWord").textContent = tok.text;
      document.getElementById("tipPhon").textContent = tok.phonetic || "";
      const tipPhrase = document.getElementById("tipPhrase");
      const tipContext = document.getElementById("tipContext");
      tipPhrase.style.display = "none";
      tipContext.style.display = "none";
      document.getElementById("tipZh").textContent = "正在分析词义与语境...";
      document.getElementById("tipEn").textContent = "";
      positionTooltip(e.clientX, e.clientY);
      tooltip.style.display = "block";

      const res = await invoke("lookup_word", {
        word: tok.text,
        lemma: tok.lemma || tok.text,
        songTitle,
        lineText: line.raw_text || "",
        lineTokens: line.tokens.map((t) => t.text),
        tokenIdx: tokIdx,
        tokKind: tok.kind || "word",
        grammarFocus: song?.grammar_focus || "",
      });
      if (res.phonetic) document.getElementById("tipPhon").textContent = res.phonetic;
      document.getElementById("tipZh").textContent = res.zh_explain || "暂无中文释义";
      document.getElementById("tipEn").textContent = res.definition || "";

      if (res.phrase_match) {
        tipPhrase.textContent = `🔗 词组搭配：${res.phrase_match}`;
        tipPhrase.style.display = "block";
        clearComboHighlight();
        (res.matched_indices || []).forEach((mi) => {
          const targetEl = container.querySelector(`[data-tok-idx="${mi}"]`);
          if (targetEl) targetEl.classList.add("combo-hi");
        });
      }
      if (res.context_note) {
        tipContext.textContent = res.context_note;
        tipContext.style.display = "block";
      }

      if (tok.kind !== "onomatopoeia" && line.raw_text) {
        if (currentAiMode === "always" && !res.phrase_match) {
          if (!res.context_note) {
            tipContext.textContent = "🤖 Singo 正在按当前歌词句意解析…";
            tipContext.style.display = "block";
          }
          const hoverToken = `${tok.text}|${line.raw_text}`;
          el.dataset.activeHover = hoverToken;
          invoke("lookup_word_ai", {
            word: tok.text,
            lineText: line.raw_text,
          }).then((aiNote) => {
            if (tooltip.style.display === "block" && el.dataset.activeHover === hoverToken && aiNote) {
              tipContext.textContent = `🤖 Singo 按当前歌词句意判断：${aiNote}`;
              tipContext.style.display = "block";
            }
          }).catch(() => {});
        } else if (!res.context_note) {
          tipContext.textContent =
            currentAiMode === "essential"
              ? "⚡ 按需轻量模式：当前为词典+短语速查（如需按整句 AI 解析，可在「⚙ 设置」切为「完整内置 AI」）"
              : "🪶 纯本地模式：未启用 AI 语境解析";
          tipContext.style.display = "block";
        }
      }
    }, 200);
  });

  el.addEventListener("mousemove", (e) => {
    if (tooltip.style.display === "block") positionTooltip(e.clientX, e.clientY);
  });

  el.addEventListener("mouseleave", async () => {
    clearTimeout(hoverTimer);
    delete el.dataset.activeHover;
    clearComboHighlight();
    tooltip.style.display = "none";
    if (pausedByHover) {
      pausedByHover = false;
      await invoke("resume_from_hover");
    }
  });
}

function positionTooltip(x, y) {
  const w = 240;
  const left = Math.min(window.innerWidth - w - 8, Math.max(8, x + 12));
  const top = y > window.innerHeight - 110 ? Math.max(8, y - 95) : y + 16;
  tooltip.style.left = `${left}px`;
  tooltip.style.top = `${top}px`;
}

function renderTokensInto(container, line, lineIdx) {
  container.innerHTML = "";
  line.tokens.forEach((tok, tokIdx) => {
    const span = document.createElement("span");
    span.dataset.tokIdx = tokIdx;
    if (tok.kind === "punct") {
      span.className = "punct";
      span.textContent = tok.text;
    } else {
      const hi = tok.cefr === "C1" || tok.cefr === "B2" || tok.cefr === "ADVANCED";
      const vocal = tok.kind === "onomatopoeia";
      span.className = `tok${hi ? " hi" : ""}${vocal ? " vocal" : ""}`;
      span.textContent = tok.text;
      attachWordHover(span, tok, line, tokIdx, container);
      span.addEventListener("click", (e) => {
        e.stopPropagation();
        invoke("seek_line", { lineIdx });
      });
    }
    container.appendChild(span);
  });
}

function renderSongLyrics(song) {
  articleScroll.innerHTML = "";
  if (!song) return;
  compactTitle.textContent = song.title;
  grammarBanner.textContent = song.grammar_focus ? `🎯 ${song.grammar_focus}` : "";
  song.analysis.lines.forEach((line, idx) => {
    const div = document.createElement("div");
    div.className = "lyric-line";
    div.dataset.idx = idx;
    renderTokensInto(div, line, idx);
    div.addEventListener("click", () => invoke("seek_line", { lineIdx: idx }));
    articleScroll.appendChild(div);
  });
}

function renderLineFocus(song) {
  if (!song) return;
  singingBadge.textContent = state.is_playing ? "🎙 Bot 正在唱" : "💬 逐句模式";
  const line = song.analysis.lines[state.active_line_idx];
  const next = song.analysis.lines[state.active_line_idx + 1];
  if (line) renderTokensInto(focusTokens, line, state.active_line_idx);
  nextPreview.textContent = next ? `Next: ${next.raw_text}` : "";
}

function applyState(s) {
  state = s;
  const song = s.song_idx !== null ? songs[s.song_idx] : null;
  if (s.song_idx !== lastRenderedSongIdx) {
    lastRenderedSongIdx = s.song_idx;
    lastRenderedLineIdx = -1;
    if (songSelect.value != s.song_idx) songSelect.value = s.song_idx;
    renderSongLyrics(song);
  }

  if (s.active_line_idx !== lastRenderedLineIdx || effectiveMode() === "line") {
    lastRenderedLineIdx = s.active_line_idx;
    renderLineFocus(song);
    const lines = articleScroll.querySelectorAll(".lyric-line");
    lines.forEach((el, i) => {
      const act = i === s.active_line_idx;
      el.classList.toggle("active", act);
      if (act && Date.now() >= manualScrollUntil && effectiveMode() === "article") {
        el.scrollIntoView({ behavior: "smooth", block: "center" });
      }
    });
  }

  curTime.textContent = fmtSec(s.pos_ms);
  totTime.textContent = fmtSec(s.len_ms);
  if (!scrubbing && s.len_ms > 0) {
    scrubBar.value = Math.round((s.pos_ms / s.len_ms) * 1000);
  }
  updateChromeForHeight();
}

btnMode.addEventListener("click", () => {
  lyricMode = lyricMode === "auto" ? "line" : lyricMode === "line" ? "article" : "auto";
  updateChromeForHeight();
  applyState(state);
});

ieltsFilter.addEventListener("change", populateSongSelect);
songSelect.addEventListener("change", async () => {
  const idx = Number(songSelect.value);
  applyState(await invoke("load_song", { idx, autoPlay: true }));
});

document.getElementById("btnHideLyrics").addEventListener("click", () => lyrWin.hide());

articleScroll.addEventListener("wheel", () => {
  manualScrollUntil = Date.now() + 3000;
});

scrubBar.addEventListener("mousedown", () => { scrubbing = true; });
scrubBar.addEventListener("input", () => {
  const ms = Math.round((Number(scrubBar.value) / 1000) * (state.len_ms || 1));
  curTime.textContent = fmtSec(ms);
});
scrubBar.addEventListener("change", async () => {
  scrubbing = false;
  const ms = Math.round((Number(scrubBar.value) / 1000) * (state.len_ms || 1));
  applyState(await invoke("seek_ms", { ms }));
});

document.getElementById("resizeGrip").addEventListener("mousedown", (e) => {
  if (e.button === 0) lyrWin.startResizeDragging("SouthEast");
});
document.getElementById("chatResizeGrip").addEventListener("mousedown", (e) => {
  if (e.button === 0) lyrWin.startResizeDragging("SouthEast");
});

// Generous grab area: dragging any non-interactive area of the card moves the window
document.getElementById("lyricsCard").addEventListener("mousedown", (e) => {
  if (e.button !== 0) return;
  if (e.target.closest("button, select, input, option, .tok, .lyric-line, .chip, #resizeGrip, #chatResizeGrip")) return;
  lyrWin.startDragging();
});

window.addEventListener("resize", () => {
  updateChromeForHeight();
  if (songs[state.song_idx]) renderLineFocus(songs[state.song_idx]);
});

listen("state-changed", (e) => applyState(e.payload));
listen("songs-updated", async () => {
  songs = await invoke("get_songs");
  populateSongSelect();
  lastRenderedSongIdx = -1;
  applyState(await invoke("get_state"));
});

const onboardBox = document.getElementById("onboardBox");
const btnObGo = document.getElementById("btnObGo");

btnObGo.addEventListener("click", async () => {
  const level = document.getElementById("obLevel").value;
  const style = document.getElementById("obStyle").value;
  btnObGo.disabled = true;
  try {
    const res = await invoke("onboard_recommend", { level, style });
    appendMsg(res.message, false, res.suggested_queries);
    onboardBox.style.display = "none";
  } catch {
    appendMsg("暂时无法推荐起步歌曲。请重试。", false);
  } finally {
    btnObGo.disabled = false;
  }
});

async function init() {
  await loadSettingsIntoUi();
  songs = await invoke("get_songs");
  populateSongSelect();
  applyState(await invoke("get_state"));
  if (songs.length === 0 && !studyLevel.value) {
    setTab("chat");
    onboardBox.style.display = "flex";
  }
  setInterval(async () => applyState(await invoke("get_state")), 120);
}

init();
