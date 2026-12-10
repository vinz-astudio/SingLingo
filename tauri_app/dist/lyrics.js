const { invoke } = window.__TAURI__.core;
const { getCurrentWindow } = window.__TAURI__.window;
const { listen } = window.__TAURI__.event;

const lyrWin = getCurrentWindow();
const lyricPreferencesKey = "singlingo.lyrics.preferences.v1";
let lyricPreferences = {};
try {
  lyricPreferences = JSON.parse(localStorage.getItem(lyricPreferencesKey) || "{}") || {};
} catch {}

function saveLyricPreferences() {
  try {
    localStorage.setItem(lyricPreferencesKey, JSON.stringify({
      mode: lyricMode,
      level: levelFilter.value,
      tool: studyTool.value,
    }));
  } catch {}
}

let songs = [];
let state = { song_idx: 0, active_line_idx: 0, pos_ms: 0, len_ms: 1, is_playing: false };
let lyricMode = ["auto", "line", "article"].includes(lyricPreferences.mode) ? lyricPreferences.mode : "auto";
let manualScrollUntil = 0;
let scrubbing = false;
let lastRenderedSongIdx = -1;
let lastRenderedLineIdx = -1;

let activeTab = "lyrics"; // "lyrics" | "chat" | "library" | "settings"
let currentAiMode = "off";
let aiCapability = "off";

const tabLyrics = document.getElementById("tabLyrics");
const tabChat = document.getElementById("tabChat");
const tabLibrary = document.getElementById("tabLibrary");
const tabVocab = document.getElementById("tabVocab");
const tabSettings = document.getElementById("tabSettings");
const lyricsView = document.getElementById("lyricsView");
const chatView = document.getElementById("chatView");
const libraryView = document.getElementById("libraryView");
const vocabView = document.getElementById("vocabView");
const vocabList = document.getElementById("vocabList");
const vocabHint = document.getElementById("vocabHint");
const btnExportVocab = document.getElementById("btnExportVocab");
const btnStartQuizNow = document.getElementById("btnStartQuizNow");
const plusPackStatus = document.getElementById("plusPackStatus");
const btnImportPlusPack = document.getElementById("btnImportPlusPack");
const plusPackInput = document.getElementById("plusPackInput");
const btnImportLocal = document.getElementById("btnImportLocal");
const localImportInput = document.getElementById("localImportInput");
const btnCardSpeed = document.getElementById("btnCardSpeed");
const libraryList = document.getElementById("libraryList");
const libHint = document.getElementById("libHint");
const btnRetranslateAll = document.getElementById("btnRetranslateAll");
const chkAutoTranslate = document.getElementById("chkAutoTranslate");
const settingsView = document.getElementById("settingsView");
const chatMsgs = document.getElementById("chatMsgs");
const chatInput = document.getElementById("chatInput");
const btnMode = document.getElementById("btnMode");
const levelFilter = document.getElementById("levelFilter");
levelFilter.value = ["A1", "A2", "B1", "B2", "C1", "C2"].includes(lyricPreferences.level) ? lyricPreferences.level : "ALL";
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
const conversationInput = document.getElementById("conversationInput");
const studyToolForm = document.getElementById("studyToolForm");
const lyricExplain = document.getElementById("lyricExplain");
const chatLyricExplain = document.getElementById("chatLyricExplain");
const lyricVocabulary = document.getElementById("lyricVocabulary");
const lyricDetail = document.getElementById("lyricDetail");
const lyricDetailTitle = document.getElementById("lyricDetailTitle");
const lyricDetailText = document.getElementById("lyricDetailText");
const lyricTimingHint = document.getElementById("lyricTimingHint");
const lyricTimingStatus = document.getElementById("lyricTimingStatus");
const lyricTimingAuto = document.getElementById("lyricTimingAuto");
const timingActions = [
  [document.getElementById("lyricTimingEarlier"), -250],
  [document.getElementById("lyricTimingLater"), 250],
  [document.getElementById("lyricTimingReset"), 0],
];
const dockError = document.getElementById("dockLyricsError");
function showDockError(error) {
  dockError.textContent = typeof error === "string" ? error : "暂时无法停靠歌词条。";
  dockError.hidden = false;
}
for (const [id, edge] of [["dockLyricsTop", "top"], ["dockLyricsBottom", "bottom"]]) {
  document.getElementById(id).addEventListener("click", () => {
    dockError.hidden = true;
    return invoke("set_lyric_dock", { edge }).catch(showDockError);
  });
}
listen("lyric-dock-error", ({ payload }) => showDockError(payload));
let lyricDetailRevision = 0;
let lyricDetailBusy = false;
const aiStatus = document.getElementById("aiStatus");
const retryAi = document.getElementById("retryAi");
const studyTool = document.getElementById("studyTool");
const studyToolInput = document.getElementById("studyToolInput");
const btnStudyTool = document.getElementById("btnStudyTool");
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
  tabLibrary.classList.toggle("active", tab === "library");
  if (tabVocab) tabVocab.classList.toggle("active", tab === "vocab");
  tabSettings.classList.toggle("active", tab === "settings");
  lyricsView.style.display = tab === "lyrics" ? "flex" : "none";
  chatView.style.display = tab === "chat" ? "flex" : "none";
  libraryView.style.display = tab === "library" ? "flex" : "none";
  if (vocabView) vocabView.style.display = tab === "vocab" ? "flex" : "none";
  settingsView.style.display = tab === "settings" ? "flex" : "none";
  updateChromeForHeight();
  if (tab === "chat") {
    (aiCapability === "conversation" ? chatInput : studyToolInput).focus();
    refreshAiStatus();
  }
  if (tab === "library") loadLibraryOverview();
  if (tab === "vocab") loadVocabList();
  if (tab === "settings") loadSettingsIntoUi();
}

tabLyrics.addEventListener("click", () => setTab("lyrics"));
tabChat.addEventListener("click", () => setTab("chat"));
tabLibrary.addEventListener("click", () => setTab("library"));
if (tabVocab) tabVocab.addEventListener("click", () => setTab("vocab"));
tabSettings.addEventListener("click", () => setTab("settings"));

async function handleLocalFiles(files) {
  const arr = Array.from(files || []);
  const mp3 = arr.find((f) => /\.(mp3|wav|m4a)$/i.test(f.name));
  if (!mp3) {
    if (libHint) libHint.textContent = "请选择至少一个 .mp3 / .wav / .m4a 音频文件（可同时附带 .lrc 歌词）。";
    return;
  }
  const lrc = arr.find((f) => f.name.toLowerCase().endsWith(".lrc"));
  try {
    if (libHint) libHint.textContent = `正在导入《${mp3.name}》…`;
    const mp3Bytes = Array.from(new Uint8Array(await mp3.arrayBuffer()));
    const lrcText = lrc ? await lrc.text() : null;
    const msg = await invoke("import_local_song_bytes", {
      mp3Name: mp3.name,
      mp3Bytes,
      lrcText,
    });
    if (libHint) libHint.textContent = msg;
    loadLibraryOverview();
  } catch (e) {
    if (libHint) libHint.textContent = `导入失败：${e}`;
  }
}
if (btnImportLocal && localImportInput) {
  btnImportLocal.addEventListener("click", () => localImportInput.click());
  localImportInput.addEventListener("change", () => {
    handleLocalFiles(localImportInput.files);
    localImportInput.value = "";
  });
}
if (libraryView) {
  libraryView.addEventListener("dragover", (e) => { e.preventDefault(); });
  libraryView.addEventListener("drop", (e) => {
    e.preventDefault();
    if (e.dataTransfer?.files?.length) handleLocalFiles(e.dataTransfer.files);
  });
}

let cachedVocabItems = [];
async function loadVocabList() {
  if (!vocabList) return;
  cachedVocabItems = await invoke("get_vocab_list").catch(() => []);
  vocabList.innerHTML = "";
  if (!cachedVocabItems.length) {
    vocabList.innerHTML = `<div class="lib-empty">暂无查词记录。悬停歌词中的英文单词即可自动收入生词本。</div>`;
    return;
  }
  cachedVocabItems.forEach((v) => {
    const row = document.createElement("div");
    row.className = "lib-item";
    const info = document.createElement("div");
    info.className = "lib-info";
    const title = document.createElement("div");
    title.className = "lib-song-title";
    title.textContent = `${v.word}${v.phonetic ? " " + v.phonetic : ""}${v.mastered ? "（已掌握）" : ""}`;
    const meta = document.createElement("div");
    meta.className = "lib-meta";
    meta.textContent = `${v.zh || "暂无释义"} · 查词 ${v.count} 次${v.song ? " · 出自《" + v.song + "》" : ""}`;
    info.append(title, meta);

    const actions = document.createElement("div");
    actions.className = "lib-actions";
    const mBtn = document.createElement("button");
    mBtn.type = "button";
    mBtn.className = `lib-btn${v.mastered ? "" : " primary"}`;
    mBtn.textContent = v.mastered ? "取消掌握" : "标记掌握";
    mBtn.addEventListener("click", async () => {
      await invoke("toggle_vocab_mastered", { lemma: v.lemma }).catch(() => {});
      loadVocabList();
    });
    const dBtn = document.createElement("button");
    dBtn.type = "button";
    dBtn.className = "lib-btn danger";
    dBtn.textContent = "移除";
    dBtn.addEventListener("click", async () => {
      await invoke("delete_vocab_word", { lemma: v.lemma }).catch(() => {});
      loadVocabList();
    });
    actions.append(mBtn, dBtn);
    row.append(info, actions);
    vocabList.appendChild(row);
  });
}
if (btnExportVocab) {
  btnExportVocab.addEventListener("click", () => {
    if (!cachedVocabItems.length) {
      if (vocabHint) vocabHint.textContent = "生词本为空，暂无可导出的单词。";
      return;
    }
    const esc = (s) => `"${String(s || "").replace(/"/g, '""')}"`;
    const rows = ["word,phonetic,meaning,song,lookups,mastered"];
    cachedVocabItems.forEach((v) => {
      rows.push([esc(v.word), esc(v.phonetic), esc(v.zh), esc(v.song), v.count, v.mastered ? "1" : "0"].join(","));
    });
    const blob = new Blob(["\uFEFF" + rows.join("\r\n")], { type: "text/csv;charset=utf-8;" });
    const a = document.createElement("a");
    a.href = URL.createObjectURL(blob);
    a.download = "SingLingo-Vocab.csv";
    a.click();
    if (vocabHint) vocabHint.textContent = `已导出 ${cachedVocabItems.length} 个生词到 SingLingo-Vocab.csv（可直接导入 Anki）。`;
  });
}

async function loadLibraryOverview() {
  if (!libraryList) return;
  const items = await invoke("get_library_overview").catch(() => []);
  libraryList.innerHTML = "";
  if (!items || items.length === 0) {
    libraryList.innerHTML = `<div class="lib-empty">曲库暂无歌曲，可在「伴学 / 对话」中搜歌入库。</div>`;
    return;
  }
  items.forEach((item) => {
    const row = document.createElement("div");
    row.className = "lib-item";
    const info = document.createElement("div");
    info.className = "lib-info";
    const title = document.createElement("div");
    title.className = "lib-song-title";
    title.textContent = `${item.title} — ${item.artist || "未知歌手"}`;
    const meta = document.createElement("div");
    meta.className = "lib-meta";
    meta.textContent = `${item.level || "综合"} · 已预译 ${item.translated_count}/${item.line_count} 句 · ${item.trans_tag}`;
    info.append(title, meta);

    const actions = document.createElement("div");
    actions.className = "lib-actions";

    const playBtn = document.createElement("button");
    playBtn.type = "button";
    playBtn.className = "lib-btn";
    playBtn.innerHTML = `<svg class="ui-ico" width="11" height="11" viewBox="0 0 24 24" fill="currentColor" stroke="none"><polygon points="6 4 20 12 6 20 6 4"></polygon></svg><span>播放</span>`;
    playBtn.addEventListener("click", async () => {
      await invoke("load_song", { idx: item.idx }).catch(() => {});
      setTab("lyrics");
    });

    const retransBtn = document.createElement("button");
    retransBtn.type = "button";
    retransBtn.className = "lib-btn primary";
    retransBtn.innerHTML = `<svg class="ui-ico" width="11" height="11" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2.1" stroke-linecap="round" stroke-linejoin="round"><polyline points="23 4 23 10 17 10"></polyline><path d="M20.49 15a9 9 0 1 1-2.12-9.36L23 10"></path></svg><span>更新翻译</span>`;
    retransBtn.title = "使用当前设置的 AI 模型从头到尾更新整首翻译并保存复用";
    retransBtn.addEventListener("click", async () => {
      const msg = await invoke("retranslate_song", { songIdx: item.idx, force: true }).catch(() => "触发失败");
      if (libHint) libHint.textContent = msg;
      loadLibraryOverview();
    });

    const delBtn = document.createElement("button");
    delBtn.type = "button";
    delBtn.className = "lib-btn danger";
    delBtn.innerHTML = `<svg class="ui-ico" width="11" height="11" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2.1" stroke-linecap="round" stroke-linejoin="round"><polyline points="3 6 5 6 21 6"></polyline><path d="M19 6l-1 14a2 2 0 0 1-2 2H8a2 2 0 0 1-2-2L5 6"></path></svg><span>删除</span>`;
    delBtn.addEventListener("click", async () => {
      const msg = await invoke("delete_song", { songIdx: item.idx }).catch((e) => String(e));
      if (libHint) libHint.textContent = msg;
      loadLibraryOverview();
    });

    const nextBtn = document.createElement("button");
    nextBtn.type = "button";
    nextBtn.className = "lib-btn";
    nextBtn.textContent = "下一首";
    nextBtn.title = "排入下一首优先播放";
    nextBtn.addEventListener("click", async () => {
      const msg = await invoke("enqueue_next", { songIdx: item.idx }).catch((e) => String(e));
      if (libHint) libHint.textContent = msg;
    });

    actions.append(playBtn, nextBtn, retransBtn, delBtn);
    row.append(info, actions);
    libraryList.appendChild(row);
  });
}

if (btnRetranslateAll) {
  btnRetranslateAll.addEventListener("click", async () => {
    const msg = await invoke("retranslate_all_songs", { force: true }).catch(() => "触发失败");
    if (libHint) libHint.textContent = msg;
    loadLibraryOverview();
  });
}

function appendMsg(text, isUser, queries = [], actions = []) {
  const message = document.createElement("div");
  message.className = `msg ${isUser ? "user" : "bot"}`;
  const body = document.createElement("div");
  body.className = "msg-body";
  body.textContent = text;
  message.appendChild(body);
  addReplyActions(message, queries, undefined, actions);
  chatMsgs.appendChild(message);
  chatMsgs.scrollTop = chatMsgs.scrollHeight;
  return { message, body };
}

function addReplyActions(message, queries, importId, actions) {
  const wrap = document.createElement("div");
  wrap.className = "chip-row reply-actions";
  for (const act of Array.isArray(actions) ? actions : []) {
    if (!act || !act.label || !act.cmd) continue;
    const button = document.createElement("button");
    button.className = "chip";
    button.textContent = act.label;
    button.addEventListener("click", () => {
      if (act.cmd === "__open_settings__") {
        setTab("settings");
      } else if (act.cmd === "__explain_line__") {
        explainHighlightedLyric();
      } else {
        sendBotCmd(act.cmd, "conversation");
      }
    });
    wrap.appendChild(button);
  }
  for (const query of Array.isArray(queries) ? queries : []) {
    if (typeof query !== "string" || !query.trim()) continue;
    const button = document.createElement("button");
    button.className = "chip";
    const kind = query.includes(" - ") ? "import" : "search";
    button.textContent = `${kind === "import" ? "入库" : "搜歌"} ${query}`;
    button.addEventListener("click", () => sendBotCmd(query, kind));
    wrap.appendChild(button);
  }
  if (typeof importId === "number") {
    const button = document.createElement("button");
    button.className = "chip";
    button.dataset.chatConfirm = "";
    button.textContent = "确认入库";
    button.addEventListener("click", () => {
      if (chatBusy || !chatMsgs.contains(button)) return;
      button.disabled = true;
      sendBotCmd("确认入库", undefined, importId);
    });
    wrap.appendChild(button);
  }
  if (wrap.childElementCount) message.appendChild(wrap);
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
  if (chatBusy || aiCapability !== "conversation") return;
  const text = chatInput.value;
  chatInput.value = "";
  if (["讲这句", "翻译这句", "解析这句"].includes(text.trim().replace(/[。！？?!]+$/, ""))) {
    explainHighlightedLyric();
  } else {
    sendBotCmd(text, "conversation");
  }
}

function explainHighlightedLyric() {
  const target = highlightedLyric();
  if (!target) {
    appendMsg("当前没有歌词可讲。请先选一首有歌词的歌。", false);
    return;
  }
  return sendBotCmd("讲解当前句", "lyric", undefined, target.args);
}

function highlightedLyric() {
  const song = songs[state.song_idx];
  const lineIdx = state.active_line_idx;
  const line = song?.analysis?.lines?.[lineIdx]?.raw_text?.trim();
  if (!line) return null;
  const aiMode = ["guided", "conversation"].includes(aiCapability) ? currentAiMode : null;
  return { line, args: { songId: song.id, lineIdx, aiMode } };
}

async function explainInline(allowApi) {
  const target = highlightedLyric();
  if (!target || lyricDetailBusy) return;
  if (!allowApi && target.args.aiMode === "api") target.args.aiMode = null;
  const revision = ++lyricDetailRevision;
  lyricDetailBusy = true;
  lyricDetail.hidden = false;
  lyricDetail.dataset.kind = "explanation";
  lyricDetailTitle.textContent = "当前句讲解";
  lyricDetailText.textContent = `原句：${target.line}\n\n正在讲解…`;
  lyricDetailText.scrollTop = 0;
  updateLyricHelpActions();
  try {
    const result = await invoke("explain_current_lyric", target.args);
    if (revision === lyricDetailRevision) lyricDetailText.textContent = result.reply;
  } catch {
    if (revision === lyricDetailRevision) {
      lyricDetailText.textContent = `原句：${target.line}\n\n讲解未完成，请再点一次重试。`;
    }
  } finally {
    lyricDetailBusy = false;
    updateLyricHelpActions();
    if (target.args.aiMode) refreshAiStatus();
  }
}

async function sendBotCmd(cmd, kind, importId, lyricTarget) {
  const text = cmd.trim();
  if (!text || chatBusy) return;
  chatBusy = true;
  btnSend.disabled = true;
  btnStudyTool.disabled = true;
  updateLyricHelpActions();
  clearChat.disabled = true;
  appendMsg(text, true);
  const { message, body } = appendMsg("Singo 正在处理…", false);
  try {
    const history = chatHistory.slice(-8).map(({ question, answer, queries }) => ({
      question, answer, queries: Array.isArray(queries) ? queries.filter((query) => typeof query === "string") : [],
    }));
    let res;
    if (importId !== undefined) {
      res = await invoke("confirm_chat_import", { importId });
    } else if (kind === "search") {
      res = await invoke("search_songs", { query: text });
    } else if (kind === "import") {
      res = await invoke("import_song_candidate", { query: text });
    } else if (kind === "lyric") {
      res = await invoke("explain_current_lyric", lyricTarget);
    } else {
      res = await invoke("bot_command", { cmd: kind === "lookup" ? `查词 ${text}` : text, history });
    }
    body.textContent = res.reply;
    addReplyActions(message, res.suggested_queries, res.pending_import_id, res.suggested_actions);
    chatMsgs.scrollTop = chatMsgs.scrollHeight;
    chatHistory = [...chatHistory, { question: text, answer: res.reply, queries: res.suggested_queries, actions: res.suggested_actions }].slice(-40);
    try {
      localStorage.setItem(chatStorageKey, JSON.stringify(chatHistory));
    } catch {
      // Keep the conversation available in this session.
    }
  } catch (err) {
    body.textContent = "请求未完成，请重试。";
  } finally {
    if (kind === "conversation" || kind === "lyric") await refreshAiStatus();
    chatBusy = false;
    btnSend.disabled = false;
    btnStudyTool.disabled = false;
    clearChat.disabled = false;
    updateLyricHelpActions();
  }
}

document.querySelectorAll(".chip[data-cmd]").forEach((c) => {
  c.addEventListener("click", () => sendBotCmd(c.dataset.cmd));
});
lyricExplain.addEventListener("click", () => explainInline(true));
chatLyricExplain.addEventListener("click", explainHighlightedLyric);
document.getElementById("closeLyricDetail").addEventListener("click", closeLyricDetail);
lyricVocabulary.addEventListener("click", () => {
  const song = songs[state.song_idx];
  if (!song) return;
  ++lyricDetailRevision;
  lyricDetail.hidden = false;
  lyricDetail.dataset.kind = "vocabulary";
  lyricDetailTitle.textContent = `《${song.title}》的词汇依据`;
  lyricDetailText.textContent = song.analysis.vocabulary?.explanation || "这首歌暂无词汇统计。";
  lyricDetailText.scrollTop = 0;
});

function closeLyricDetail() {
  ++lyricDetailRevision;
  lyricDetail.hidden = true;
}
function updateStudyToolLabel() {
  studyToolInput.placeholder = studyTool.value === "search" ? "歌名或歌手" : "英文单词或短语";
  studyToolInput.setAttribute("aria-label", studyToolInput.placeholder);
}
studyTool.value = lyricPreferences.tool === "lookup" ? "lookup" : "search";
updateStudyToolLabel();
studyTool.addEventListener("change", () => {
  updateStudyToolLabel();
  saveLyricPreferences();
});
studyToolForm.addEventListener("submit", (event) => {
  event.preventDefault();
  if (chatBusy || studyToolForm.hidden || !studyToolInput.value.trim()) return;
  const text = studyToolInput.value;
  studyToolInput.value = "";
  sendBotCmd(text, studyTool.value);
});
btnSend.addEventListener("click", submitChatInput);
chatInput.addEventListener("keydown", (e) => {
  if (e.key === "Enter" && !e.isComposing) submitChatInput();
});

const setQuizEnabled = document.getElementById("setQuizEnabled");
const studyLevel = document.getElementById("studyLevel");
const studyIelts = document.getElementById("studyIelts");
const studyStyle = document.getElementById("studyStyle");
const userProfileInput = document.getElementById("userProfileInput");
const saveProfileBtn = document.getElementById("saveProfileBtn");
const profileSaveHint = document.getElementById("profileSaveHint");
const btnCardFontDec = document.getElementById("btnCardFontDec");
const btnCardFontInc = document.getElementById("btnCardFontInc");
const dockFontSlider = document.getElementById("dockFontSlider");
const dockFontVal = document.getElementById("dockFontVal");
const cardFontSlider = document.getElementById("cardFontSlider");
const cardFontVal = document.getElementById("cardFontVal");
const tipFontSlider = document.getElementById("tipFontSlider");
const tipFontVal = document.getElementById("tipFontVal");
const btnTipFontDec = document.getElementById("btnTipFontDec");
const btnTipFontInc = document.getElementById("btnTipFontInc");
const apiBaseUrl = document.getElementById("apiBaseUrl");
const apiModel = document.getElementById("apiModel");
const apiKey = document.getElementById("apiKey");
const btnTestApi = document.getElementById("btnTestApi");
const apiTestHint = document.getElementById("apiTestHint");
const chkAutoLaunch = document.getElementById("chkAutoLaunch");
const envStatusText = document.getElementById("envStatusText");
const btnCheckEnv = document.getElementById("btnCheckEnv");
const btnCheckUpdate = document.getElementById("btnCheckUpdate");
const btnInstallUpdate = document.getElementById("btnInstallUpdate");

let currentDockFontSize = 14;
let currentCardFontSize = 14;
let currentTipFontSize = 13;
function applyFontSizesToUi(dockSz, cardSz, tipSz) {
  if (dockSz != null) {
    currentDockFontSize = Math.max(11, Math.min(22, Number(dockSz) || 14));
    if (dockFontSlider) dockFontSlider.value = String(currentDockFontSize);
    if (dockFontVal) dockFontVal.textContent = `${currentDockFontSize} px`;
  }
  if (cardSz != null) {
    currentCardFontSize = Math.max(11, Math.min(22, Number(cardSz) || 14));
    document.documentElement.style.setProperty("--card-font-size", `${currentCardFontSize}px`);
    if (cardFontSlider) cardFontSlider.value = String(currentCardFontSize);
    if (cardFontVal) cardFontVal.textContent = `${currentCardFontSize} px`;
  }
  if (tipSz != null) {
    currentTipFontSize = Math.max(11, Math.min(22, Number(tipSz) || 13));
    document.documentElement.style.setProperty("--tip-font-size", `${currentTipFontSize}px`);
    if (tipFontSlider) tipFontSlider.value = String(currentTipFontSize);
    if (tipFontVal) tipFontVal.textContent = `${currentTipFontSize} px`;
  }
}
const quizBox = document.getElementById("quizBox");
const quizModeBadge = document.getElementById("quizModeBadge");
const quizWord = document.getElementById("quizWord");
const quizMeta = document.getElementById("quizMeta");
const btnQuizAudio = document.getElementById("btnQuizAudio");
const quizOptions = document.getElementById("quizOptions");
const quizFeedback = document.getElementById("quizFeedback");
const btnQuizNext = document.getElementById("btnQuizNext");

let quizVisible = false;

function showAiStatus(capability) {
  const activeInput = document.activeElement;
  aiCapability = capability;
  conversationInput.hidden = capability !== "conversation";
  studyToolForm.hidden = capability === "conversation";
  if (capability === "conversation" && activeInput === studyToolInput) chatInput.focus();
  if (capability !== "conversation" && activeInput === chatInput) studyToolInput.focus();
  const lyricLabel = capability === "guided" && currentAiMode === "api" ? "用 API 讲解当前句"
    : capability === "conversation" ? "讲解当前句" : "当前句笔记";
  lyricExplain.textContent = chatLyricExplain.textContent = lyricLabel;
  tabChat.textContent = capability === "conversation" ? "对话" : "伴学";
  if (capability !== "conversation") {
    chatInput.value = "";
    chatMsgs.querySelectorAll("[data-chat-confirm]").forEach((button) => { button.disabled = true; });
  }
  retryAi.hidden = !["missing", "failed"].includes(capability);
  aiStatus.textContent = {
    off: "轻量伴学已启用。",
    checking: "正在检查所选模式…",
    guided: "已读取 API 配置，首次讲解时连接。",
    conversation: "在线大模型 API 已就绪，可用英语对话、深度精讲与曲库请求。",
    missing: currentAiMode === "api" ? "API 未配置。设置服务地址、模型和密钥后重启。" : "模型或运行环境缺失，当前使用轻量伴学。",
    failed: "上次 AI 调用失败，当前使用轻量伴学。",
  }[capability] || "当前使用轻量伴学。";
}

async function refreshAiStatus(retry = false) {
  const mode = currentAiMode;
  const status = await invoke("singo_capability", { retry }).catch(() => "failed");
  if (mode === currentAiMode) showAiStatus(status);
}

retryAi.addEventListener("click", () => {
  showAiStatus("checking");
  refreshAiStatus(true);
});

async function loadSettingsIntoUi() {
  await settingsWrites.catch(() => {});
  const s = await invoke("get_settings").catch(() => ({ ai_mode: "off", quiz_enabled: true }));
  currentAiMode = s.ai_mode || "off";
  setQuizEnabled.checked = s.quiz_enabled !== false;
  studyLevel.value = s.study_level || "";
  studyIelts.value = s.study_ielts || "";
  studyStyle.value = s.study_style || "";
  if (userProfileInput) userProfileInput.value = s.user_profile || "";
  if (chkAutoTranslate) chkAutoTranslate.checked = s.auto_translate_on_startup !== false;
  if (apiBaseUrl) apiBaseUrl.value = s.api_base_url || "";
  if (apiModel) apiModel.value = s.api_model || "";
  if (apiKey) apiKey.value = s.api_key || "";
  if (chkAutoLaunch) chkAutoLaunch.checked = !!s.auto_launch;
  applyFontSizesToUi(s.dock_font_size || 14, s.card_font_size || 14, s.tip_font_size || 13);
  document.getElementById("obLevel").value = s.study_level || "";
  document.getElementById("obStyle").value = s.study_style || "pop";
  document.querySelectorAll('input[name="aiModeRadio"]').forEach((r) => {
    r.checked = r.value === currentAiMode;
    r.closest(".set-card")?.classList.toggle("selected", r.checked);
  });
  await Promise.all([refreshAiStatus(), refreshLevelAdvice(), refreshEnvStatusSummary()]);
}

async function refreshEnvStatusSummary() {
  const st = await invoke("get_env_status").catch(() => null);
  if (!st) return;
  if (plusPackStatus) {
    plusPackStatus.textContent = st.plus_pack_installed
      ? "✅ 已安装 Plus 加强包：已解锁在线搜歌下载、音源/歌词替换与扩展词典。"
      : "📦 当前为开源纯净版（100% 本地导歌 + 全部 AI 伴学）。如有内部加强包 .zip 可在右侧一键导入。";
  }
  if (envStatusText) {
    envStatusText.textContent = `当前版本 v${st.version} · Python: ${st.python_ok ? "已就绪" : "未检测到"} · 英文分词包: ${st.spacy_ok ? "已就绪" : "未安装"} · Plus 扩展包: ${st.plus_pack_installed ? "已安装" : "未安装"}`;
  }
}

let settingsWrites = Promise.resolve();
let adviceRevision = 0;
const levelAdviceRows = ["ielts", "practice"].map((name) => ({
  name,
  row: document.getElementById(name + "Advice"),
  text: document.getElementById(name + "AdviceText"),
  button: document.getElementById("apply" + name[0].toUpperCase() + name.slice(1) + "Advice"),
}));

async function refreshLevelAdvice() {
  const revision = ++adviceRevision;
  const suggestions = await invoke("get_level_advice").catch(() => ({}));
  if (revision !== adviceRevision) return;
  for (const { name, row, text, button } of levelAdviceRows) {
    const advice = suggestions[name];
    row.hidden = !advice;
    text.textContent = advice?.reason || "";
    button.dataset.level = advice?.level || "";
    button.disabled = !advice || studyLevel.value === advice.level;
  }
}

levelAdviceRows.forEach(({ button }) => button.addEventListener("click", () => {
  if (!button.dataset.level) return;
  studyLevel.value = button.dataset.level;
  return persistSettings();
}));

async function persistSettings(forcedAiMode = null) {
  const checkedRadio = document.querySelector('input[name="aiModeRadio"]:checked');
  const selected = forcedAiMode || (checkedRadio ? checkedRadio.value : "off");
  if (selected !== currentAiMode) showAiStatus("checking");
  currentAiMode = selected;
  document.querySelectorAll('input[name="aiModeRadio"]').forEach((r) => {
    r.checked = r.value === currentAiMode;
  });
  document.querySelectorAll(".set-card").forEach((c) => {
    c.classList.toggle("selected", c.dataset.mode === currentAiMode);
  });
  try {
    const values = {
      aiMode: selected,
      quizEnabled: setQuizEnabled.checked,
      studyLevel: studyLevel.value,
      studyStyle: studyStyle.value,
      studyIelts: studyIelts.validity.valid ? studyIelts.value : undefined,
      userProfile: userProfileInput ? userProfileInput.value : undefined,
      autoTranslateOnStartup: chkAutoTranslate ? chkAutoTranslate.checked : undefined,
      dockFontSize: currentDockFontSize,
      cardFontSize: currentCardFontSize,
      tipFontSize: currentTipFontSize,
      apiBaseUrl: apiBaseUrl ? apiBaseUrl.value : undefined,
      apiModel: apiModel ? apiModel.value : undefined,
      apiKey: apiKey ? apiKey.value : undefined,
      autoLaunch: chkAutoLaunch ? chkAutoLaunch.checked : undefined,
    };
    const write = settingsWrites.catch(() => {}).then(() => invoke("save_settings", values));
    settingsWrites = write;
    await write;
    if (selected === currentAiMode) await Promise.all([refreshAiStatus(), refreshLevelAdvice()]);
  } catch {
    await loadSettingsIntoUi();
  }
}

document.querySelectorAll('input[name="aiModeRadio"]').forEach((r) => {
  r.addEventListener("change", persistSettings);
});
if (lyricTimingAuto) {
  lyricTimingAuto.addEventListener("click", async () => {
    const song = songs[state.song_idx];
    if (!song || !state.lyrics_timed) return;
    lyricTimingStatus.textContent = "正在分析音频前奏并自动校准…";
    try {
      const msg = await invoke("auto_sync_lyric_timing", { songId: song.id });
      lyricTimingStatus.textContent = msg;
    } catch (e) {
      lyricTimingStatus.textContent = String(e || "自动校准失败");
    }
  });
}
setQuizEnabled.addEventListener("change", persistSettings);
studyLevel.addEventListener("change", persistSettings);

const placementDialog = document.getElementById("placementDialog");
const placementProgress = document.getElementById("placementProgress");
const placementOptions = document.getElementById("placementOptions");
const placementSummary = document.getElementById("placementSummary");
const acceptPlacement = document.getElementById("acceptPlacement");
const closePlacement = document.getElementById("closePlacement");
const retryPlacement = document.getElementById("retryPlacement");
const placementSaveStatus = document.getElementById("placementSaveStatus");
let placement;
let placementSaving = false;

function renderPlacement() {
  const { question } = placement;
  document.getElementById("placementExercise").hidden = !question;
  document.getElementById("placementOutcome").hidden = Boolean(question);
  if (question) {
    placementProgress.textContent = `第 ${placement.answers.length + 1} / ${placementLength} 题`;
    document.getElementById("placementPassage").textContent = question.passage;
    document.getElementById("placementPrompt").textContent = question.prompt;
    placementOptions.replaceChildren(...question.options.map((choice) => {
      const button = document.createElement("button");
      button.type = "button";
      button.className = "chip";
      button.textContent = choice.label;
      button.addEventListener("click", () => answerPlacement(choice));
      return button;
    }));
    placementProgress.focus();
    return;
  }
  const { level, near, attempted, correct } = placement.result();
  const skipped = placementLength - attempted;
  const score = `答对 ${correct} 题${skipped ? `，${skipped} 题选了「不确定」` : ""}。`;
  const recommendation = level
    ? `建议从 ${level} 开始${near ? `，接近 ${near}` : ""}。确认后写入学习档案，之后可在设置中调整。`
    : "这次还不足以推荐起点。你可以再测一次，或自行选择学习级别。";
  placementSummary.textContent = score + recommendation;
  acceptPlacement.hidden = !level;
  acceptPlacement.textContent = level ? `采用 ${level}` : "";
  placementSummary.focus();
}

function answerPlacement(choice) {
  placement.answer(choice);
  renderPlacement();
}

function startPlacement() {
  placement = new PlacementCheck();
  placementSaveStatus.textContent = "";
  if (!placementDialog.open) placementDialog.showModal();
  renderPlacement();
}

document.getElementById("startPlacement").addEventListener("click", startPlacement);
document.getElementById("startOnboardPlacement").addEventListener("click", startPlacement);
document.getElementById("skipPlacementQuestion").addEventListener("click", () => answerPlacement(null));
retryPlacement.addEventListener("click", startPlacement);
closePlacement.addEventListener("click", () => placementDialog.close());
placementDialog.addEventListener("cancel", (event) => {
  if (placementSaving) event.preventDefault();
});
acceptPlacement.addEventListener("click", async () => {
  const level = placement.result()?.level;
  if (!level || placementSaving) return;
  placementSaving = acceptPlacement.disabled = closePlacement.disabled = retryPlacement.disabled = true;
  placementSaveStatus.textContent = "正在保存学习级别…";
  const write = settingsWrites.catch(() => {}).then(() => invoke("save_placement_level", { level }));
  settingsWrites = write;
  try {
    await write;
    studyLevel.value = level;
    document.getElementById("obLevel").value = level;
    placementDialog.close();
    void refreshLevelAdvice();
  } catch {
    placementSaveStatus.textContent = "未能保存学习级别。可以再次点击采用。";
  } finally {
    placementSaving = acceptPlacement.disabled = closePlacement.disabled = retryPlacement.disabled = false;
    if (placementDialog.open) acceptPlacement.focus();
  }
});

studyIelts.addEventListener("change", () => {
  if (studyIelts.reportValidity()) return persistSettings();
});
studyStyle.addEventListener("change", persistSettings);
if (userProfileInput) {
  userProfileInput.addEventListener("change", async () => {
    await persistSettings();
    if (profileSaveHint) profileSaveHint.textContent = "已保存至 AI 记忆";
  });
}
if (saveProfileBtn) {
  saveProfileBtn.addEventListener("click", async () => {
    await persistSettings();
    if (profileSaveHint) profileSaveHint.textContent = "已保存至 AI 记忆";
  });
}
if (chkAutoTranslate) {
  chkAutoTranslate.addEventListener("change", async () => {
    await persistSettings();
    if (chkAutoTranslate.checked) {
      const msg = await invoke("retranslate_all_songs", { force: false }).catch(() => "");
      if (libHint && msg) libHint.textContent = msg;
    }
  });
}
if (btnCardFontDec) {
  btnCardFontDec.addEventListener("click", () => {
    applyFontSizesToUi(null, currentCardFontSize - 1);
    return persistSettings();
  });
}
if (btnCardFontInc) {
  btnCardFontInc.addEventListener("click", () => {
    applyFontSizesToUi(null, currentCardFontSize + 1);
    return persistSettings();
  });
}
if (dockFontSlider) {
  dockFontSlider.addEventListener("input", () => applyFontSizesToUi(dockFontSlider.value, null));
  dockFontSlider.addEventListener("change", persistSettings);
}
if (cardFontSlider) {
  cardFontSlider.addEventListener("input", () => applyFontSizesToUi(null, cardFontSlider.value, null));
  cardFontSlider.addEventListener("change", persistSettings);
}
if (tipFontSlider) {
  tipFontSlider.addEventListener("input", () => applyFontSizesToUi(null, null, tipFontSlider.value));
  tipFontSlider.addEventListener("change", persistSettings);
}
if (btnTipFontDec) {
  btnTipFontDec.addEventListener("click", (e) => {
    e.stopPropagation();
    applyFontSizesToUi(null, null, currentTipFontSize - 1);
    return persistSettings();
  });
}
if (btnTipFontInc) {
  btnTipFontInc.addEventListener("click", (e) => {
    e.stopPropagation();
    applyFontSizesToUi(null, null, currentTipFontSize + 1);
    return persistSettings();
  });
}
listen("font-size-updated", (e) => {
  if (e?.payload) applyFontSizesToUi(e.payload.dock_font_size, e.payload.card_font_size, e.payload.tip_font_size);
});
const btnFetchModels = document.getElementById("btnFetchModels");
const apiModelSelect = document.getElementById("apiModelSelect");
const btnOpenRouterAuth = document.getElementById("btnOpenRouterAuth");
const btnGeminiKeyGuide = document.getElementById("btnGeminiKeyGuide");
const apiQuickGuide = document.getElementById("apiQuickGuide");
let awaitingGeminiClipboardUntil = 0;

function applyApiDiscoveryUi(res) {
  if (apiBaseUrl && res?.base_url) apiBaseUrl.value = res.base_url;
  if (apiModelSelect && Array.isArray(res?.models) && res.models.length > 0) {
    apiModelSelect.innerHTML = "";
    res.models.forEach((m) => {
      const opt = document.createElement("option");
      opt.value = m;
      opt.textContent = m;
      apiModelSelect.appendChild(opt);
    });
    const customOpt = document.createElement("option");
    customOpt.value = "__custom__";
    customOpt.textContent = "手动输入模型名…";
    apiModelSelect.appendChild(customOpt);

    const chosen = (apiModel?.value?.trim() && res.models.includes(apiModel.value.trim()))
      ? apiModel.value.trim()
      : res.selected_model;
    apiModelSelect.value = chosen;
    apiModelSelect.hidden = false;
    if (apiModel) {
      apiModel.value = chosen;
      apiModel.hidden = true;
    }
  } else if (apiModel && res?.selected_model) {
    apiModel.value = res.selected_model;
  }
}

function showQuickGuide(text) {
  if (!apiQuickGuide) return;
  apiQuickGuide.textContent = text;
  apiQuickGuide.hidden = !text;
}

function looksLikeApiKey(raw) {
  const k = String(raw || "").trim();
  return /^(AIza[0-9A-Za-z_-]{20,}|AQ\.[0-9A-Za-z_.-]{16,}|sk-[0-9A-Za-z_-]{16,}|gsk_[0-9A-Za-z_-]{16,})$/.test(k);
}

async function tryAutoFillClipboardKey() {
  if (Date.now() > awaitingGeminiClipboardUntil) return false;
  if (typeof navigator === "undefined" || !navigator.clipboard?.readText) return false;
  try {
    const clip = (await navigator.clipboard.readText()).trim();
    if (!looksLikeApiKey(clip) || (apiKey && apiKey.value.trim() === clip)) return false;
    awaitingGeminiClipboardUntil = 0;
    if (apiKey) apiKey.value = clip;
    if (apiBaseUrl) apiBaseUrl.value = "";
    if (apiModel) apiModel.value = "";
    const apiRadio = document.querySelector?.('input[name="aiModeRadio"][value="api"]');
    if (apiRadio) apiRadio.checked = true;
    showQuickGuide("✅ 已自动读取剪贴板中的 API Key，正在拉取模型列表…");
    const ok = await runApiModelDiscovery();
    if (ok) {
      showQuickGuide("✅ Gemini / API 已自动配置完成，可直接切到「对话」开始使用！");
    }
    return ok;
  } catch {
    return false;
  }
}

if (btnOpenRouterAuth) {
  btnOpenRouterAuth.addEventListener("click", async () => {
    btnOpenRouterAuth.disabled = true;
    showQuickGuide("⏳ 正在打开浏览器跳转到 OpenRouter 授权页：\n登录并在网页点击「Authorize」后，SingLingo 会自动完成连接（无需复制粘贴 Key）。");
    if (apiTestHint) apiTestHint.textContent = "等待浏览器完成 OpenRouter 授权…";
    try {
      const res = await invoke("start_openrouter_oauth");
      if (apiKey && res.api_key) apiKey.value = res.api_key;
      if (apiModel) apiModel.value = res.selected_model || "";
      applyApiDiscoveryUi(res);
      const apiRadio = document.querySelector?.('input[name="aiModeRadio"][value="api"]');
      if (apiRadio) apiRadio.checked = true;
      await persistSettings("api");
      showQuickGuide(`✅ 已一键连接 OpenRouter（当前模型：${res.selected_model}）。\n提示：免费模型池每日约 50 次额度；若需批量整首预译或 AI 听音对齐，可点右侧「免费领 Gemini Key」。`);
      if (apiTestHint) apiTestHint.textContent = `已连接 OpenRouter · 当前模型：${res.selected_model}`;
    } catch (e) {
      const msg = String(e || "OpenRouter 授权未完成");
      showQuickGuide(`⚠️ ${msg}`);
      if (apiTestHint) apiTestHint.textContent = msg;
    } finally {
      btnOpenRouterAuth.disabled = false;
    }
  });
}

if (btnGeminiKeyGuide) {
  btnGeminiKeyGuide.addEventListener("click", async () => {
    awaitingGeminiClipboardUntil = Date.now() + 180_000;
    showQuickGuide(
      "已打开 Google AI Studio：\n1. 登录 Google 账号后点击「Create API key」\n2. 复制生成的 AIza... 密钥\n3. 回到 SingLingo 窗口（会自动读取剪贴板完成配置，或直接 Ctrl+V 粘贴到下方输入框）",
    );
    await invoke("open_external_url", { url: "https://aistudio.google.com/app/apikey" }).catch(() => {});
    apiKey?.focus?.();
  });
}
window.addEventListener("focus", () => {
  if (Date.now() <= awaitingGeminiClipboardUntil) {
    void tryAutoFillClipboardKey();
  }
});

async function runApiModelDiscovery() {
  const key = apiKey?.value?.trim();
  if (!key) {
    if (apiTestHint) apiTestHint.textContent = "请先粘贴 API Key。";
    return false;
  }
  if (apiTestHint) apiTestHint.textContent = "正在自动识别服务商并拉取模型列表…";
  try {
    const res = await invoke("discover_api_models", {
      apiKey: key,
      apiBaseUrl: apiBaseUrl?.value?.trim() || null,
    });
    applyApiDiscoveryUi(res);
    const apiRadio = document.querySelector?.('input[name="aiModeRadio"][value="api"]');
    if (apiRadio) apiRadio.checked = true;
    await persistSettings("api");
    if (apiTestHint) {
      apiTestHint.textContent = `已识别 ${res.provider_name}，拉取到 ${res.models.length} 个模型（当前：${res.selected_model}）`;
    }
    return true;
  } catch (e) {
    if (apiTestHint) apiTestHint.textContent = String(e || "未能自动拉取模型，请检查 Key 或补充中转站地址。");
    return false;
  }
}

if (apiModelSelect) {
  apiModelSelect.addEventListener("change", () => {
    if (apiModelSelect.value === "__custom__") {
      apiModelSelect.hidden = true;
      if (apiModel) {
        apiModel.hidden = false;
        apiModel.focus();
      }
    } else if (apiModel) {
      apiModel.value = apiModelSelect.value;
      persistSettings();
    }
  });
}
if (chkAutoLaunch) chkAutoLaunch.addEventListener("change", persistSettings);
if (apiKey) {
  apiKey.addEventListener("change", async () => {
    await persistSettings();
    if (apiKey.value.trim() && (!apiBaseUrl?.value?.trim() || !apiModel?.value?.trim())) {
      await runApiModelDiscovery();
    }
  });
}
[apiBaseUrl, apiModel].forEach((el) => {
  if (el) el.addEventListener("change", persistSettings);
});
if (btnFetchModels) btnFetchModels.addEventListener("click", runApiModelDiscovery);
if (btnTestApi) {
  btnTestApi.addEventListener("click", async () => {
    await persistSettings();
    if (apiKey?.value?.trim() && (!apiBaseUrl?.value?.trim() || !apiModel?.value?.trim())) {
      await runApiModelDiscovery();
    }
    if (apiTestHint) apiTestHint.textContent = "正在测试 API 连接…";
    const msg = await invoke("test_api_connection").catch(() => "连接测试失败");
    if (apiTestHint) apiTestHint.textContent = msg;
  });
}
if (btnCheckEnv) {
  btnCheckEnv.addEventListener("click", async () => {
    if (envStatusText) envStatusText.textContent = "正在检测组件状态…";
    await refreshEnvStatusSummary();
  });
}
if (btnImportPlusPack && plusPackInput) {
  btnImportPlusPack.addEventListener("click", () => plusPackInput.click());
  plusPackInput.addEventListener("change", async () => {
    const file = plusPackInput.files?.[0];
    plusPackInput.value = "";
    if (!file) return;
    if (plusPackStatus) plusPackStatus.textContent = `正在导入 ${file.name}…`;
    try {
      const zipBytes = Array.from(new Uint8Array(await file.arrayBuffer()));
      const msg = await invoke("install_plus_pack_bytes", { zipBytes });
      if (plusPackStatus) plusPackStatus.textContent = msg;
      await refreshEnvStatusSummary();
    } catch (e) {
      if (plusPackStatus) plusPackStatus.textContent = `导入失败：${e}`;
    }
  });
}
if (btnCheckUpdate) {
  btnCheckUpdate.addEventListener("click", async () => {
    if (envStatusText) envStatusText.textContent = "正在检查 GitHub 最新版本…";
    const res = await invoke("check_app_update").catch(() => null);
    if (envStatusText && res) {
      if (res.ok && res.has_update) {
        envStatusText.textContent = `发现新版 ${res.latest}（当前 v${res.current}），点击「立即下载更新」可自动覆盖安装。`;
        if (btnInstallUpdate) btnInstallUpdate.hidden = false;
      } else if (res.ok) {
        envStatusText.textContent = `当前 v${res.current} 已是最新版本（${res.latest}）。`;
      } else {
        envStatusText.textContent = `当前 v${res.current} · 检查更新失败，请稍后重试。`;
      }
    }
  });
}
if (btnInstallUpdate) {
  btnInstallUpdate.addEventListener("click", async () => {
    btnInstallUpdate.disabled = true;
    if (envStatusText) envStatusText.textContent = "正在下载新版安装包，完成后将自动启动更新…";
    try {
      await invoke("download_and_run_update");
    } catch (e) {
      if (envStatusText) envStatusText.textContent = String(e || "更新下载失败，请稍后重试。");
      btnInstallUpdate.disabled = false;
    }
  });
}
listen("app-update-available", (e) => {
  const { current, latest } = e.payload || {};
  if (envStatusText && latest) {
    envStatusText.textContent = `发现新版 ${latest}（当前 v${current || "1.0.0"}），可在「设置」点击「立即下载更新」。`;
  }
  if (btnInstallUpdate) btnInstallUpdate.hidden = false;
  appendMsg(`发现 SingLingo 新版本 ${latest}（当前 v${current || "1.0.0"}），请前往「设置 → 检查更新」一键升级。`, false);
});
if (btnCardSpeed) {
  btnCardSpeed.addEventListener("click", () => {
    const speeds = [0.75, 0.85, 1.0, 1.25];
    const cur = Number(state?.playback_speed || 1.0);
    const idx = speeds.findIndex((s) => Math.abs(s - cur) < 0.04);
    const next = speeds[(idx + 1) % speeds.length];
    invoke("set_playback_speed", { speed: next }).catch(() => {});
  });
}
window.addEventListener("keydown", (e) => {
  if (e.target && ["INPUT", "TEXTAREA", "SELECT"].includes(e.target.tagName)) return;
  if (e.code === "Space" || e.key === "MediaPlayPause") { e.preventDefault(); invoke("toggle_play").catch(() => {}); }
  else if (e.code === "ArrowLeft") { e.preventDefault(); invoke("prev_line").catch(() => {}); }
  else if (e.code === "ArrowRight") { e.preventDefault(); invoke("next_line").catch(() => {}); }
  else if (e.key === "MediaTrackPrevious") { e.preventDefault(); invoke("prev_song").catch(() => {}); }
  else if (e.key === "MediaTrackNext") { e.preventDefault(); invoke("next_song").catch(() => {}); }
});

let quizAudioHandler = null;
function setClass(el, name, active) {
  if (!el?.classList) return;
  if (active) el.classList.add?.(name);
  else el.classList.remove?.(name);
}

function renderClozePrompt(sentence, fillWord = null) {
  quizWord.replaceChildren?.();
  if (!quizWord.children) quizWord.innerHTML = "";
  setClass(quizWord, "quiz-cloze-line", true);
  const marker = "______";
  const parts = String(sentence || "").split(marker);
  parts.forEach((part, idx) => {
    if (part && typeof document.createTextNode === "function") {
      quizWord.appendChild(document.createTextNode(part));
    } else if (part) {
      const spanTxt = document.createElement("span");
      spanTxt.textContent = part;
      quizWord.appendChild(spanTxt);
    }
    if (idx < parts.length - 1) {
      const blank = document.createElement("span");
      blank.className = "quiz-blank";
      blank.textContent = fillWord || marker;
      quizWord.appendChild(blank);
    }
  });
}

function renderMatchQuiz(q) {
  const pairs = Array.isArray(q.pairs) ? q.pairs : [];
  if (quizModeBadge) quizModeBadge.textContent = "⚡ 三词配对";
  setClass(quizWord, "quiz-cloze-line", true);
  quizWord.textContent = "点击左侧英文与右侧中文释义配对";
  quizMeta.textContent = "全部配对消除即可过关";
  if (btnQuizAudio) btnQuizAudio.hidden = true;

  const grid = document.createElement("div");
  grid.className = "quiz-match-grid";
  const leftCol = document.createElement("div");
  leftCol.className = "match-col";
  const rightCol = document.createElement("div");
  rightCol.className = "match-col";

  const rightOrder = pairs.map((p, i) => ({ zh: p.zh, lemma: p.lemma, i }));
  for (let i = rightOrder.length - 1; i > 0; i--) {
    const j = Math.floor(Math.random() * (i + 1));
    [rightOrder[i], rightOrder[j]] = [rightOrder[j], rightOrder[i]];
  }
  if (rightOrder.length >= 2 && rightOrder.every((r, idx) => r.i === idx)) {
    [rightOrder[0], rightOrder[1]] = [rightOrder[1], rightOrder[0]];
  }

  let pickedLeft = null;
  let pickedRight = null;
  let matchedCount = 0;
  let busyMismatch = false;
  const mistakes = new Set();

  function tryResolvePair() {
    if (!pickedLeft || !pickedRight || busyMismatch) return;
    const l = pickedLeft;
    const r = pickedRight;
    if (l.lemma === r.lemma) {
      setClass(l.btn, "selected", false);
      setClass(r.btn, "selected", false);
      setClass(l.btn, "matched", true);
      setClass(r.btn, "matched", true);
      l.btn.disabled = true;
      r.btn.disabled = true;
      pickedLeft = null;
      pickedRight = null;
      matchedCount += 1;
      quizFeedback.textContent = matchedCount >= pairs.length
        ? "🎉 全部配对成功！"
        : `✅ 配对成功 (${matchedCount}/${pairs.length})`;
      if (matchedCount >= pairs.length) {
        const results = pairs.map((p) => [p.lemma, !mistakes.has(p.lemma)]);
        const recorded = invoke("complete_match_quiz", { results }).catch(() => {});
        setTimeout(async () => {
          await recorded;
          await closeQuiz(true);
          if (activeTab === "settings") refreshLevelAdvice();
          if (activeTab === "vocab") loadVocabList();
        }, 1100);
      }
    } else {
      mistakes.add(l.lemma);
      mistakes.add(r.lemma);
      busyMismatch = true;
      setClass(l.btn, "wrong", true);
      setClass(r.btn, "wrong", true);
      quizFeedback.textContent = "再试一次：这个词义和它不匹配";
      setTimeout(() => {
        setClass(l.btn, "selected", false);
        setClass(r.btn, "selected", false);
        setClass(l.btn, "wrong", false);
        setClass(r.btn, "wrong", false);
        pickedLeft = null;
        pickedRight = null;
        busyMismatch = false;
      }, 450);
    }
  }

  pairs.forEach((p) => {
    const btn = document.createElement("button");
    btn.type = "button";
    btn.className = "match-card";
    btn.textContent = p.word;
    btn.addEventListener("click", () => {
      if (btn.disabled || busyMismatch) return;
      if (pickedLeft?.btn) setClass(pickedLeft.btn, "selected", false);
      pickedLeft = { btn, lemma: p.lemma };
      setClass(btn, "selected", true);
      tryResolvePair();
    });
    leftCol.appendChild(btn);
  });

  rightOrder.forEach((item) => {
    const btn = document.createElement("button");
    btn.type = "button";
    btn.className = "match-card";
    btn.textContent = item.zh;
    btn.addEventListener("click", () => {
      if (btn.disabled || busyMismatch) return;
      if (pickedRight?.btn) setClass(pickedRight.btn, "selected", false);
      pickedRight = { btn, lemma: item.lemma };
      setClass(btn, "selected", true);
      tryResolvePair();
    });
    rightCol.appendChild(btn);
  });

  grid.appendChild(leftCol);
  grid.appendChild(rightCol);
  quizOptions.appendChild(grid);
}

function showQuiz(q, forceReplace = false) {
  if (!q || (quizVisible && !forceReplace)) return;
  quizVisible = true;
  quizFeedback.textContent = "";
  quizOptions.innerHTML = "";
  quizAudioHandler = null;
  const kind = q.kind || "meaning";

  if (kind === "match" && Array.isArray(q.pairs) && q.pairs.length >= 2) {
    renderMatchQuiz(q);
  } else if (kind === "cloze" && q.cloze_sentence) {
    if (quizModeBadge) quizModeBadge.textContent = "🎧 原唱填词";
    renderClozePrompt(q.cloze_sentence);
    const hint = q.cloze_translation ? `提示词义：${q.cloze_translation}` : "";
    const songNote = q.song ? `出自《${q.song}》` : "";
    quizMeta.textContent = [hint, songNote].filter(Boolean).join(" · ");
    if (btnQuizAudio) {
      const hasSnippet = q.snippet_song_idx !== null && q.snippet_song_idx !== undefined;
      btnQuizAudio.hidden = !hasSnippet;
      if (hasSnippet) {
        quizAudioHandler = () => {
          invoke("play_quiz_snippet", {
            songIdx: q.snippet_song_idx,
            startMs: q.snippet_start_ms || 0,
            endMs: q.snippet_end_ms || 5000,
          }).catch(() => {});
        };
        if (!state?.is_playing) quizAudioHandler();
      }
    }
    let answered = false;
    q.options.forEach((optText, idx) => {
      const btn = document.createElement("button");
      btn.type = "button";
      btn.className = "quiz-opt";
      btn.textContent = optText;
      btn.addEventListener("click", () => {
        if (answered) return;
        answered = true;
        const recorded = invoke("answer_quiz", { choice: idx }).catch(() => {});
        renderClozePrompt(q.cloze_sentence, q.options[q.correct_idx]);
        if (idx === q.correct_idx) {
          setClass(btn, "correct", true);
          quizFeedback.textContent = `✅ 填对了！${q.cloze_translation || ""}`;
        } else {
          setClass(btn, "wrong", true);
          setClass(quizOptions.children[q.correct_idx], "correct", true);
          quizFeedback.textContent = `💡 正确歌词：${q.options[q.correct_idx]}`;
        }
        setTimeout(async () => {
          await recorded;
          await closeQuiz(true);
          if (activeTab === "settings") refreshLevelAdvice();
          if (activeTab === "vocab") loadVocabList();
        }, 1250);
      });
      quizOptions.appendChild(btn);
    });
  } else {
    if (quizModeBadge) quizModeBadge.textContent = "📝 词义快选";
    setClass(quizWord, "quiz-cloze-line", false);
    if (btnQuizAudio) btnQuizAudio.hidden = true;
    quizWord.textContent = q.word;
    quizMeta.textContent = `${q.phonetic ? q.phonetic + " · " : ""}${q.song ? "出自《" + q.song + "》" : ""}`;
    let answered = false;
    q.options.forEach((optText, idx) => {
      const btn = document.createElement("button");
      btn.type = "button";
      btn.className = "quiz-opt";
      btn.textContent = optText;
      btn.addEventListener("click", () => {
        if (answered) return;
        answered = true;
        const recorded = invoke("answer_quiz", { choice: idx }).catch(() => {});
        if (idx === q.correct_idx) {
          setClass(btn, "correct", true);
          quizFeedback.textContent = "✅ 记住了！";
        } else {
          setClass(btn, "wrong", true);
          setClass(quizOptions.children[q.correct_idx], "correct", true);
          quizFeedback.textContent = `💡 正确释义：${q.options[q.correct_idx]}`;
        }
        setTimeout(async () => {
          await recorded;
          await closeQuiz(true);
          if (activeTab === "settings") refreshLevelAdvice();
          if (activeTab === "vocab") loadVocabList();
        }, 1200);
      });
      quizOptions.appendChild(btn);
    });
  }

  quizBox.style.display = "flex";
  invoke("show_quiz_window").then((shown) => {
    if (!shown) {
      quizVisible = false;
      quizBox.style.display = "none";
    }
  }).catch(() => {});
}

if (btnQuizAudio) {
  btnQuizAudio.addEventListener("click", () => {
    if (quizAudioHandler) quizAudioHandler();
  });
}
if (btnQuizNext) {
  btnQuizNext.addEventListener("click", async () => {
    const q = await invoke("trigger_manual_quiz").catch(() => null);
    if (q) showQuiz(q, true);
  });
}
if (btnStartQuizNow) {
  btnStartQuizNow.addEventListener("click", async () => {
    const q = await invoke("trigger_manual_quiz").catch(() => null);
    if (q) {
      showQuiz(q, true);
    } else if (vocabHint) {
      vocabHint.textContent = "请先在歌词中悬停查过 1 个以上带中文释义的生词，再开启小考。";
    }
  });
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
listen("lyric-dock-mode", ({ payload }) => {
  if (payload) {
    quizVisible = false;
    quizBox.style.display = "none";
  }
});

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

listen("toggle-settings-from-btn", () => {
  if (activeTab === "settings") {
    invoke("hide_current_window").catch(() => {});
  } else {
    setTab("settings");
  }
});

listen("switch-card-tab", (e) => {
  setTab(e.payload === "chat" ? "chat" : "lyrics");
});

listen("toggle-chat-from-bot", () => {
  if (activeTab === "chat") {
    invoke("hide_current_window").catch(() => {});
  } else {
    setTab("chat");
  }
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
    levelFilter.style.display = "none";
    songSelect.style.display = "none";
    compactTitle.style.display = "block";
    return;
  }
  btnMode.style.display = "inline-block";
  const eff = effectiveMode();
  const short = window.innerHeight < 175;
  levelFilter.style.display = short ? "none" : "block";
  songSelect.style.display = short ? "none" : "block";
  compactTitle.style.display = short ? "block" : "none";
  grammarBanner.style.display = eff === "article" && !short ? "block" : "none";

  lineFocusBox.style.display = eff === "line" ? "flex" : "none";
  articleScroll.style.display = eff === "article" ? "flex" : "none";

  if (lyricMode === "auto") {
    btnMode.textContent = eff === "line" ? "自动·逐句" : "自动·文章";
  } else if (lyricMode === "line") {
    btnMode.textContent = "逐句";
  } else {
    btnMode.textContent = "文章";
  }
}

function populateSongSelect() {
  const filter = levelFilter.value;
  songSelect.innerHTML = "";
  songs.forEach((s, idx) => {
    const level = s.analysis?.vocabulary?.level;
    if (filter !== "ALL" && level !== filter) return;
    const opt = document.createElement("option");
    opt.value = idx;
    opt.textContent = `${s.title} — ${s.artist}（${level ? `词汇参考 ${level}` : "词汇暂未估级"}）`;
    songSelect.appendChild(opt);
  });
  if (state.song_idx !== null) songSelect.value = state.song_idx;
}

// Hover-to-Pause + Bilingual Tooltip
let hoverTimer = null;
let hideTipTimer = null;
let tooltipHovered = false;
let pausedByHover = false;
let cardHoverSeq = 0;
const btnTipSpeak = document.getElementById("btnTipSpeak");
const tipSpeakStatus = document.getElementById("tipSpeakStatus");
const speech = window.speechSynthesis;
speech?.getVoices();
let currentWordSpeech = null;

btnTipSpeak.addEventListener("click", () => {
  const word = btnTipSpeak.dataset.word;
  if (!word || btnTipSpeak.hidden || tooltip.style.display !== "block") return;

  const voices = speech?.getVoices().filter((voice) => voice.localService && /^en(?:-|$)/i.test(voice.lang)) || [];
  const voice = voices.find((voice) => voice.lang.toLowerCase() === "en-us") || voices[0];
  if (!voice || !window.SpeechSynthesisUtterance) {
    tipSpeakStatus.textContent = "找不到可用的本地英语语音。";
    return;
  }

  const utterance = new window.SpeechSynthesisUtterance(word);
  utterance.voice = voice;
  utterance.lang = voice.lang;
  currentWordSpeech = utterance;
  tipSpeakStatus.textContent = "";
  utterance.onerror = () => {
    if (currentWordSpeech === utterance && btnTipSpeak.dataset.word === word && !btnTipSpeak.hidden) {
      tipSpeakStatus.textContent = "发音失败，请重试。";
    }
  };
  speech.cancel();
  speech.speak(utterance);
});

function scheduleHideTooltip() {
  clearTimeout(hideTipTimer);
  hideTipTimer = setTimeout(async () => {
    if (tooltipHovered) return;
    clearComboHighlight();
    tooltip.style.display = "none";
    if (pausedByHover) {
      pausedByHover = false;
      await invoke("resume_from_hover").catch(() => {});
    }
  }, 220);
}
if (tooltip) {
  tooltip.addEventListener("mouseenter", () => {
    tooltipHovered = true;
    clearTimeout(hideTipTimer);
  });
  tooltip.addEventListener("mouseleave", () => {
    tooltipHovered = false;
    scheduleHideTooltip();
  });
}

function clearComboHighlight() {
  document.querySelectorAll(".tok.combo-hi").forEach((el) => el.classList.remove("combo-hi"));
}

function attachWordHover(el, tok, line, tokIdx, container) {
  el.addEventListener("mouseenter", (e) => {
    clearTimeout(hoverTimer);
    clearTimeout(hideTipTimer);
    const mySeq = ++cardHoverSeq;
    hoverTimer = setTimeout(async () => {
      if (mySeq !== cardHoverSeq) return;
      const didPause = await invoke("pause_for_hover");
      if (mySeq !== cardHoverSeq) return;
      if (didPause) pausedByHover = true;
      const song = songs[state.song_idx];
      const songTitle = song?.title || "";
      document.getElementById("tipWord").textContent = tok.text;
      btnTipSpeak.dataset.word = tok.text;
      btnTipSpeak.hidden = false;
      tipSpeakStatus.textContent = "";
      document.getElementById("tipPhon").textContent = tok.phonetic || "";
      const notes = [tok.cefr === "UNLISTED" ? "词表未分级" : /^[ABC][12]$/.test(tok.cefr) ? tok.cefr : "",
        tok.vocabulary_focus ? "高于标注所用级别" : "", tok.vocabulary_review ? "待复习" : ""];
      document.getElementById("tipLevel").textContent = notes.filter(Boolean).join(" · ");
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
        tokKind: tok.type || "word",
        grammarFocus: song?.grammar_focus || "",
      });
      if (res.phonetic) document.getElementById("tipPhon").textContent = res.phonetic;
      document.getElementById("tipZh").textContent = res.zh_explain || "暂无中文释义";
      document.getElementById("tipEn").textContent = res.definition || "";

      if (res.phrase_match) {
        tipPhrase.textContent = `词组搭配：${res.phrase_match}`;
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
      } else if (currentAiMode !== "off") {
        tipContext.textContent = "Singo 正在结合本句语境解析…";
        tipContext.style.display = "block";
      }

      if (currentAiMode !== "off" && tok.type !== "onomatopoeia" && line.raw_text) {
        const hoverToken = `${tok.text}|${line.raw_text}`;
        el.dataset.activeHover = hoverToken;
        invoke("lookup_word_ai", {
          word: tok.text,
          lineText: line.raw_text,
        })
          .then((aiNote) => {
            if (aiNote && tooltip.style.display === "block" && el.dataset.activeHover === hoverToken) {
              tipContext.textContent = `Singo 按本句语境判断：${aiNote}`;
              tipContext.style.display = "block";
            }
          })
          .catch(() => {});
      }
    }, 200);
  });

  el.addEventListener("mousemove", (e) => {
    if (tooltip.style.display === "block") positionTooltip(e.clientX, e.clientY);
  });

  el.addEventListener("mouseleave", () => {
    clearTimeout(hoverTimer);
    delete el.dataset.activeHover;
    scheduleHideTooltip();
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
    if (tok.type === "punct") {
      span.className = "punct";
      span.textContent = tok.text;
    } else {
      const vocal = tok.type === "onomatopoeia";
      span.className = `tok${tok.vocabulary_focus ? " hi" : ""}${tok.vocabulary_review ? " review" : ""}${vocal ? " vocal" : ""}`;
      span.textContent = tok.text;
      attachWordHover(span, tok, line, tokIdx, container);
      span.addEventListener("click", (e) => {
        e.stopPropagation();
        return selectLyricLine(lineIdx);
      });
    }
    container.appendChild(span);
  });
  const tBtn = document.createElement("button");
  tBtn.type = "button";
  tBtn.className = "line-trans-btn";
  tBtn.textContent = "译";
  tBtn.title = "悬停结合上下句翻译与理解本句";
  tBtn.addEventListener("mouseenter", (e) => {
    clearTimeout(hoverTimer);
    clearTimeout(hideTipTimer);
    const mySeq = ++cardHoverSeq;
    hoverTimer = setTimeout(async () => {
      if (mySeq !== cardHoverSeq) return;
      const didPause = await invoke("pause_for_hover").catch(() => false);
      if (mySeq !== cardHoverSeq) return;
      if (didPause) pausedByHover = true;
      const tipPhrase = document.getElementById("tipPhrase");
      const tipContext = document.getElementById("tipContext");
      document.getElementById("tipWord").textContent = "整句对照理解";
      btnTipSpeak.hidden = true;
      tipSpeakStatus.textContent = "";
      document.getElementById("tipPhon").textContent = songs[state.song_idx]?.title || "";
      document.getElementById("tipLevel").textContent = "";
      tipPhrase.style.display = "none";
      document.getElementById("tipZh").textContent = line.raw_text || "";
      document.getElementById("tipEn").textContent = "";
      tipContext.textContent = "Singo 正在结合上下句解析…";
      tipContext.style.display = "block";
      positionTooltip(e.clientX, e.clientY);
      tooltip.style.display = "block";
      const token = `line|${lineIdx}`;
      tBtn.dataset.activeHover = token;
      const msg = await invoke("explain_line_with_context", { lineIdx }).catch(() => "暂无解析");
      if (tooltip.style.display === "block" && tBtn.dataset.activeHover === token) {
        tipContext.textContent = msg;
      }
    }, 200);
  });
  tBtn.addEventListener("mousemove", (e) => {
    if (tooltip.style.display === "block") positionTooltip(e.clientX, e.clientY);
  });
  tBtn.addEventListener("mouseleave", () => {
    clearTimeout(hoverTimer);
    delete tBtn.dataset.activeHover;
    scheduleHideTooltip();
  });
  tBtn.addEventListener("click", (e) => e.stopPropagation());
  container.appendChild(tBtn);
}

function renderSongLyrics(song) {
  articleScroll.innerHTML = "";
  if (!song) return;
  compactTitle.textContent = song.title;
  grammarBanner.textContent = song.grammar_focus ? `语法重点：${song.grammar_focus}` : "";
  song.analysis.lines.forEach((line, idx) => {
    const div = document.createElement("div");
    div.className = "lyric-line";
    div.dataset.idx = idx;
    renderTokensInto(div, line, idx);
    div.addEventListener("click", () => selectLyricLine(idx));
    articleScroll.appendChild(div);
  });
}

function selectLyricLine(lineIdx) {
  if (lineIdx === state.active_line_idx) return explainInline(false);
  return invoke("seek_line", { lineIdx });
}

function renderLineFocus(song) {
  const line = song?.analysis.lines[state.active_line_idx];
  const next = song?.analysis.lines[state.active_line_idx + 1];
  if (line) renderTokensInto(focusTokens, line, state.active_line_idx);
  else focusTokens.textContent = "";
  nextPreview.textContent = next ? `Next: ${next.raw_text}` : "";
}

function updateLyricHelpActions() {
  const line = songs[state.song_idx]?.analysis?.lines?.[state.active_line_idx]?.raw_text;
  const available = Boolean(line?.trim());
  lyricExplain.disabled = !available || lyricDetailBusy;
  chatLyricExplain.disabled = !available || chatBusy;
  lyricExplain.title = chatLyricExplain.title = available ? "讲解当前播放或选中的歌词" : "请先选一首有歌词的歌";
  lyricVocabulary.disabled = !songs[state.song_idx];
}

function updateLyricTimingControls(s, song) {
  const canAdjust = Boolean(song && s.lyrics_timed && s.len_ms > 0);
  const offset = s.lyric_offset_ms || 0;
  let label = song && !s.lyrics_timed
    ? "这首歌没有同步时间轴，可以手动浏览歌词。"
    : "播放有时间轴的歌曲后，可以校准换句时间。";
  if (canAdjust) {
    label = offset === 0
      ? "正在使用原始歌词时间。歌词提前换句时，可以点「延后」。"
      : `这首歌的歌词已${offset > 0 ? "延后" : "提前"} ${(Math.abs(offset) / 1000).toFixed(2)} 秒。`;
    if (s.lyric_duration_difference_s) {
      label += ` 音频和歌词来源的时长相差约 ${s.lyric_duration_difference_s} 秒，可能是不同版本。`;
    }
  }
  if (lyricTimingHint.textContent !== label) lyricTimingHint.textContent = label;
  for (const [button, step] of timingActions) {
    button.disabled = !canAdjust || (step === 0 && offset === 0)
      || (step < 0 && offset <= -30_000) || (step > 0 && offset >= 30_000);
  }
  if (lyricTimingAuto) lyricTimingAuto.disabled = !canAdjust;
}

for (const [button, stepMs] of timingActions) {
  button.addEventListener("click", async () => {
    const song = songs[state.song_idx];
    if (!song || button.disabled) return;
    lyricTimingStatus.textContent = "";
    try {
      const next = await invoke("adjust_lyric_timing", { songId: song.id, stepMs });
      if (songs[state.song_idx]?.id === song.id) applyState(next);
    } catch {
      lyricTimingStatus.textContent = "未能保存。请确认当前歌曲后重试。";
    }
  });
}

function applyState(s) {
  state = s;
  updateLyricHelpActions();
  const song = s.song_idx !== null ? songs[s.song_idx] : null;
  updateLyricTimingControls(s, song);
  if (s.song_idx !== lastRenderedSongIdx) {
    lyricTimingStatus.textContent = "";
    closeLyricDetail();
    lastRenderedSongIdx = s.song_idx;
    lastRenderedLineIdx = -1;
    if (songSelect.value != s.song_idx) songSelect.value = s.song_idx;
    renderSongLyrics(song);
  }

  singingBadge.textContent = state.is_playing ? "Bot 正在唱" : "逐句模式";
  if (s.lyrics_visible !== false && s.active_line_idx !== lastRenderedLineIdx) {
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
  if (btnCardSpeed) {
    const sp = Number(s.playback_speed || 1.0);
    btnCardSpeed.textContent = `${sp.toFixed(sp === 0.75 || sp === 0.85 || sp === 1.25 ? 2 : 1)}x`;
  }
  if (cardVol && !cardVol.matches?.(":active")) {
    cardVol.value = s.volume ?? 45;
    renderCardVolState(s.volume ?? 45);
  }
  updateChromeForHeight();
}

const btnSwitchLrc = document.getElementById("btnSwitchLrc");
const cardVolWrap = document.getElementById("cardVolWrap");
const cardVolBtn = document.getElementById("cardVolBtn");
const cardVolBox = document.getElementById("cardVolBox");
const cardVol = document.getElementById("cardVol");
let cardLastNonZeroVol = 45;
let cardVolHideTimer = null;

function renderCardVolState(vol) {
  const v = Number(vol ?? 45);
  if (v > 0) cardLastNonZeroVol = v;
  const muted = v === 0;
  if (cardVolBtn) {
    cardVolBtn.textContent = muted ? "静音中" : `音量 ${v}%`;
    cardVolBtn.style.opacity = muted ? "0.7" : "1";
  }
}

if (cardVolWrap && cardVolBox && cardVolBtn && cardVol) {
  cardVolWrap.addEventListener("mouseenter", () => {
    clearTimeout(cardVolHideTimer);
    cardVolBox.hidden = false;
  });
  cardVolWrap.addEventListener("mouseleave", () => {
    clearTimeout(cardVolHideTimer);
    cardVolHideTimer = setTimeout(() => {
      if (!cardVol.matches(":active")) cardVolBox.hidden = true;
    }, 240);
  });
  cardVolBtn.addEventListener("click", (e) => {
    e.stopPropagation();
    const cur = Number(cardVol.value || 0);
    const next = cur > 0 ? 0 : (cardLastNonZeroVol > 0 ? cardLastNonZeroVol : 45);
    cardVol.value = next;
    renderCardVolState(next);
    invoke("set_volume", { vol: next }).catch(() => {});
  });
  cardVol.addEventListener("input", () => {
    const next = Number(cardVol.value);
    renderCardVolState(next);
    invoke("set_volume", { vol: next }).catch(() => {});
  });
}

if (btnSwitchLrc) {
  btnSwitchLrc.addEventListener("click", async () => {
    lyricDetail.hidden = false;
    lyricDetailTitle.textContent = "选择其他版本 LRC 歌词";
    lyricDetailText.textContent = "正在从 LRCLIB 获取该歌曲的所有同步歌词版本…";
    try {
      const cands = await invoke("list_lyric_candidates", { songIdx: state?.song_idx ?? null });
      if (!cands || cands.length === 0) {
        lyricDetailText.textContent = "没有找到其他带时间轴的候选歌词版本。";
        return;
      }
      lyricDetailText.innerHTML = "";
      cands.forEach((c) => {
        const btn = document.createElement("button");
        btn.type = "button";
        btn.className = "lrc-cand-item";
        const dur = c.duration ? fmtSec(c.duration * 1000) : "--:--";
        btn.innerHTML = `<span class="lrc-cand-meta">${c.album_name || "单曲"} · ${dur}</span><span class="lrc-cand-line">${c.first_line || "(前奏/歌词)"}</span>`;
        btn.addEventListener("click", async () => {
          lyricDetailText.textContent = "正在切换歌词时间轴…";
          const msg = await invoke("apply_lyric_candidate", {
            songIdx: state?.song_idx ?? null,
            syncedLyrics: c.synced_lyrics,
            duration: c.duration ?? null,
          }).catch((e) => String(e));
          lyricDetailText.textContent = msg;
        });
        lyricDetailText.appendChild(btn);
      });
    } catch (e) {
      lyricDetailText.textContent = String(e || "获取候选歌词失败");
    }
  });
}

btnMode.addEventListener("click", () => {
  lyricMode = lyricMode === "auto" ? "line" : lyricMode === "line" ? "article" : "auto";
  saveLyricPreferences();
  updateChromeForHeight();
  applyState(state);
});

levelFilter.addEventListener("change", () => {
  saveLyricPreferences();
  populateSongSelect();
});
songSelect.addEventListener("change", async () => {
  const idx = Number(songSelect.value);
  applyState(await invoke("load_song", { idx, autoPlay: true }));
});

document.getElementById("btnHideLyrics").addEventListener("click", () => invoke("hide_current_window"));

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
  applyState(await invoke("seek_ms", { ms, autoPlay: true }));
});
window.addEventListener("mouseup", () => { scrubbing = false; });
window.addEventListener("blur", () => { scrubbing = false; });

document.getElementById("resizeGrip").addEventListener("mousedown", (e) => {
  if (e.button === 0) lyrWin.startResizeDragging("SouthEast");
});
document.getElementById("chatResizeGrip").addEventListener("mousedown", (e) => {
  if (e.button === 0) lyrWin.startResizeDragging("SouthEast");
});

// Generous grab area: dragging any non-interactive area of the card moves the window
document.getElementById("lyricsCard").addEventListener("mousedown", (e) => {
  if (e.button !== 0) return;
  if (e.target.closest("button, select, input, option, .tok, .lyric-line, .lyric-detail, .chip, #resizeGrip, #chatResizeGrip")) return;
  lyrWin.startDragging();
});

window.addEventListener("resize", () => {
  updateChromeForHeight();
});

listen("state-changed", (e) => applyState(e.payload));
listen("songs-updated", async () => {
  songs = await invoke("get_songs");
  populateSongSelect();
  lastRenderedSongIdx = -1;
  applyState(await invoke("get_state"));
  if (activeTab === "library") loadLibraryOverview();
});
listen("library-updated", () => {
  if (activeTab === "library") loadLibraryOverview();
});
listen("lyrics-profile-updated", async () => {
  songs = await invoke("get_songs");
  const song = songs[state.song_idx];
  lastRenderedLineIdx = -1;
  renderSongLyrics(song);
  applyState(state);
  if (!lyricDetail.hidden && lyricDetail.dataset.kind === "vocabulary" && song) {
    lyricDetailText.textContent = song.analysis.vocabulary.explanation;
  }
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
  const settingsReady = loadSettingsIntoUi();
  songs = await invoke("get_songs");
  populateSongSelect();
  lastRenderedSongIdx = -1;
  applyState(await invoke("get_state"));
  let statePolling = false;
  let idlePollTick = 0;
  setInterval(async () => {
    if (document.hidden || statePolling) return;
    if (state && state.lyrics_visible === false && (++idlePollTick % 10 !== 0)) return;
    if (!state?.is_playing && (++idlePollTick % 5 !== 0)) return;
    statePolling = true;
    try {
      applyState(await invoke("get_state"));
    } finally {
      statePolling = false;
    }
  }, 180);
  await settingsReady;
  if (songs.length === 0 && !studyLevel.value) {
    setTab("chat");
    onboardBox.style.display = "flex";
  }
  setTimeout(() => {
    invoke("finish_splash").catch(() => {});
  }, 550);
}

init();
