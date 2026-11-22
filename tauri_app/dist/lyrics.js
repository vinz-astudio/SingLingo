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
const tabSettings = document.getElementById("tabSettings");
const lyricsView = document.getElementById("lyricsView");
const chatView = document.getElementById("chatView");
const libraryView = document.getElementById("libraryView");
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
  tabSettings.classList.toggle("active", tab === "settings");
  lyricsView.style.display = tab === "lyrics" ? "flex" : "none";
  chatView.style.display = tab === "chat" ? "flex" : "none";
  libraryView.style.display = tab === "library" ? "flex" : "none";
  settingsView.style.display = tab === "settings" ? "flex" : "none";
  updateChromeForHeight();
  if (tab === "chat") {
    (aiCapability === "conversation" ? chatInput : studyToolInput).focus();
    refreshAiStatus();
  }
  if (tab === "library") loadLibraryOverview();
  if (tab === "settings") loadSettingsIntoUi();
}

tabLyrics.addEventListener("click", () => setTab("lyrics"));
tabChat.addEventListener("click", () => setTab("chat"));
tabLibrary.addEventListener("click", () => setTab("library"));
tabSettings.addEventListener("click", () => setTab("settings"));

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

    actions.append(playBtn, retransBtn, delBtn);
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

function appendMsg(text, isUser, queries = []) {
  const message = document.createElement("div");
  message.className = `msg ${isUser ? "user" : "bot"}`;
  const body = document.createElement("div");
  body.className = "msg-body";
  body.textContent = text;
  message.appendChild(body);
  addReplyActions(message, queries);
  chatMsgs.appendChild(message);
  chatMsgs.scrollTop = chatMsgs.scrollHeight;
  return { message, body };
}

function addReplyActions(message, queries, importId) {
  const wrap = document.createElement("div");
  wrap.className = "chip-row reply-actions";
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
    addReplyActions(message, res.suggested_queries, res.pending_import_id);
    chatMsgs.scrollTop = chatMsgs.scrollHeight;
    chatHistory = [...chatHistory, { question: text, answer: res.reply, queries: res.suggested_queries }].slice(-40);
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
const quizWord = document.getElementById("quizWord");
const quizMeta = document.getElementById("quizMeta");
const quizOptions = document.getElementById("quizOptions");
const quizFeedback = document.getElementById("quizFeedback");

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
    conversation: "检测到 4B 对话模型，可用英语对话和曲库请求。",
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
  applyFontSizesToUi(s.dock_font_size || 14, s.card_font_size || 14, s.tip_font_size || 13);
  document.getElementById("obLevel").value = s.study_level || "";
  document.getElementById("obStyle").value = s.study_style || "pop";
  document.querySelectorAll('input[name="aiModeRadio"]').forEach((r) => {
    r.checked = r.value === currentAiMode;
    r.closest(".set-card")?.classList.toggle("selected", r.checked);
  });
  await Promise.all([refreshAiStatus(), refreshLevelAdvice()]);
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

async function persistSettings() {
  const checkedRadio = document.querySelector('input[name="aiModeRadio"]:checked');
  const selected = checkedRadio ? checkedRadio.value : "off";
  if (selected !== currentAiMode) showAiStatus("checking");
  currentAiMode = selected;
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
      const recorded = invoke("answer_quiz", { choice: idx }).catch(() => {});
      if (idx === q.correct_idx) {
        btn.classList.add("correct");
        quizFeedback.textContent = "✅ 记住了！";
      } else {
        btn.classList.add("wrong");
        quizOptions.children[q.correct_idx]?.classList.add("correct");
        quizFeedback.textContent = `💡 正确释义：${q.options[q.correct_idx]}`;
      }
      setTimeout(async () => {
        await recorded;
        await closeQuiz(true);
        if (activeTab === "settings") refreshLevelAdvice();
      }, 1200);
    });
    quizOptions.appendChild(btn);
  });
  quizBox.style.display = "flex";
  invoke("show_quiz_window").then((shown) => {
    if (!shown) {
      quizVisible = false;
      quizBox.style.display = "none";
    }
  }).catch(() => {});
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
  if (s.active_line_idx !== lastRenderedLineIdx) {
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
  applyState(await invoke("seek_ms", { ms }));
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
  setInterval(async () => {
    if (statePolling) return;
    statePolling = true;
    try {
      applyState(await invoke("get_state"));
    } finally {
      statePolling = false;
    }
  }, 140);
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
