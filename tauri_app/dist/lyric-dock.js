const { invoke } = window.__TAURI__.core;
const { listen } = window.__TAURI__.event;

const singoBtn = document.getElementById("dockSingo");
const play = document.getElementById("dockPlay");
const prevLineBtn = document.getElementById("dockPrevLine");
const nextLineBtn = document.getElementById("dockNextLine");
const nextSongBtn = document.getElementById("dockNextSong");
const loopBtn = document.getElementById("dockLoop");
const volSlider = document.getElementById("dockVol");
const settingsBtn = document.getElementById("dockSettings");
const moreBtn = document.getElementById("dockMore");
const toolsGroup = document.getElementById("dockTools");
const edgeControl = document.getElementById("dockEdge");
const expand = document.getElementById("dockExpand");
const viewport = document.getElementById("dockLyrics");
const lyricTrack = document.getElementById("lyricTrack");
const lyricPrev = document.getElementById("lyricPrev");
const lyricCurr = document.getElementById("lyricCurr");
const lyricNext = document.getElementById("lyricNext");
const dockScrub = document.getElementById("dockScrub");
const dockCurTime = document.getElementById("dockCurTime");
const dockTotTime = document.getElementById("dockTotTime");
const notice = document.getElementById("dockNotice");

const SVG_PLAY = `<svg width="13" height="13" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2.1" stroke-linecap="round" stroke-linejoin="round"><polygon points="6 4 19 12 6 20 6 4"></polygon></svg>`;
const SVG_PAUSE = `<svg width="13" height="13" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2.1" stroke-linecap="round" stroke-linejoin="round"><rect x="6" y="4" width="4" height="16"></rect><rect x="14" y="4" width="4" height="16"></rect></svg>`;
const SVG_UP = `<svg width="13" height="13" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2.1" stroke-linecap="round" stroke-linejoin="round"><polyline points="18 15 12 9 6 15"></polyline></svg>`;
const SVG_DOWN = `<svg width="13" height="13" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2.1" stroke-linecap="round" stroke-linejoin="round"><polyline points="6 9 12 15 18 9"></polyline></svg>`;

let edge = null;
let timer;
let revision = 0;
let reading = false;
let changing = false;
let scrubbing = false;
let currentState = null;
let renderedLineKey = "";
let hoverTimer = null;
let pausedByHover = false;

function fmtSec(ms) {
  const s = Math.max(0, Math.floor((ms || 0) / 1000));
  return `${String(Math.floor(s / 60)).padStart(2, "0")}:${String(s % 60).padStart(2, "0")}`;
}

function updateLoopBtn(mode) {
  const m = mode || "list";
  loopBtn.dataset.mode = m;
  loopBtn.textContent =
    m === "shuffle" ? "随机" :
    m === "single" ? "单曲" :
    m === "sentence" ? "单句" : "列表";
}

function attachDockWordHover(span, tok, tokIdx, state) {
  span.addEventListener("mouseenter", (e) => {
    clearTimeout(hoverTimer);
    hoverTimer = setTimeout(async () => {
      const didPause = await invoke("pause_for_hover").catch(() => false);
      if (didPause) pausedByHover = true;
      const clientX = e.clientX;
      const tokensArr = (state.tokens || []).map((t) => t.text);
      const res = await invoke("lookup_word", {
        word: tok.text,
        lemma: tok.lemma || tok.text,
        songTitle: state.song_title || "",
        lineText: state.text || "",
        lineTokens: tokensArr,
        tokenIdx: tokIdx,
        tokKind: tok.kind || "word",
        grammarFocus: state.grammar_focus || "",
      }).catch(() => null);
      if (!res) return;
      await invoke("show_dock_tip", {
        clientX,
        payload: {
          word: tok.text,
          phonetic: res.phonetic || tok.phonetic || "",
          phrase: res.phrase_match || "",
          zh: res.zh_explain || "",
          ctx: res.context_note || "按需轻量：词典与短语速查",
        },
      }).catch(() => {});
    }, 200);
  });

  span.addEventListener("mouseleave", async () => {
    clearTimeout(hoverTimer);
    await invoke("hide_dock_tip").catch(() => {});
    if (pausedByHover) {
      pausedByHover = false;
      await invoke("resume_from_hover").catch(() => {});
    }
  });
}

function renderSlidingLyrics(state) {
  const key = `${state.song_idx}|${state.line_idx}|${state.text}`;
  if (key !== renderedLineKey) {
    renderedLineKey = key;
    lyricPrev.textContent = state.prev_text || "";
    lyricNext.textContent = state.next_text || "";
    lyricCurr.innerHTML = "";
    const toks = state.tokens || [];
    if (toks.length === 0) {
      lyricCurr.textContent = state.text || "";
    } else {
      toks.forEach((tok, idx) => {
        const span = document.createElement("span");
        if (tok.kind === "punct") {
          span.className = "dock-punct";
          span.textContent = tok.text;
        } else {
          const hi = tok.cefr === "C1" || tok.cefr === "B2" || tok.cefr === "ADVANCED";
          span.className = `dock-tok${hi ? " hi" : ""}`;
          span.textContent = tok.text;
          attachDockWordHover(span, tok, idx, state);
        }
        lyricCurr.appendChild(span);
      });
    }
  }

  // Right-to-left progress-synced horizontal glide
  const start = state.line_start_ms || 0;
  const end = Math.max(start + 800, state.line_end_ms || start + 4000);
  const frac = Math.max(0, Math.min(1, ((state.pos_ms || 0) - start) / (end - start)));
  const vpW = viewport.clientWidth || 360;
  const trackW = lyricTrack.scrollWidth || vpW;
  const currCenter = lyricCurr.offsetLeft + lyricCurr.offsetWidth / 2;
  const baseShift = vpW / 2 - currCenter;
  const progressDrift = (0.5 - frac) * Math.min(140, vpW * 0.28);
  const maxLeft = Math.min(0, vpW - trackW - 12);
  const tx = Math.max(maxLeft, Math.min(24, baseShift + progressDrift));
  lyricTrack.style.transform = `translateX(${tx.toFixed(1)}px)`;
}

function updateEdge(next) {
  edge = next;
  if (edge && !timer) timer = window.setInterval(refresh, 110);
  if (!edge && timer) {
    window.clearInterval(timer);
    timer = undefined;
  }
  updateButtons();
}

function updateButtons() {
  edgeControl.innerHTML = edge === "bottom" ? SVG_UP : SVG_DOWN;
  edgeControl.title = edge === "bottom" ? "移到顶部" : "移到底部";
  edgeControl.setAttribute("aria-label", edgeControl.title);
  play.disabled = edgeControl.disabled = !edge || changing;
  expand.disabled = changing;
}

async function refresh() {
  if (reading) return;
  reading = true;
  const requestRevision = revision;
  try {
    const state = await invoke("get_lyric_dock_state");
    if (requestRevision !== revision) return;
    updateEdge(state?.edge ?? null);
    if (!state) return;
    currentState = state;
    singoBtn.classList.toggle("singing", !!state.is_playing);
    play.innerHTML = state.is_playing ? SVG_PAUSE : SVG_PLAY;
    play.title = state.is_playing ? "暂停" : "播放";
    updateLoopBtn(state.loop_mode);
    if (!volSlider.matches(":active")) volSlider.value = state.volume ?? 45;
    dockCurTime.textContent = fmtSec(state.pos_ms);
    dockTotTime.textContent = fmtSec(state.len_ms);
    if (!scrubbing && state.len_ms > 0) {
      dockScrub.value = Math.round((state.pos_ms / state.len_ms) * 1000);
    }
    renderSlidingLyrics(state);
  } catch {
    // Keep last displayed state
  } finally {
    reading = false;
    if (requestRevision !== revision && edge) void refresh();
  }
}

async function act(command, args) {
  if (changing) return;
  changing = true;
  updateButtons();
  notice.hidden = true;
  try {
    await invoke(command, args);
    await refresh();
  } catch (error) {
    notice.textContent = typeof error === "string" ? error : "操作失败，请重试。";
    notice.hidden = false;
  } finally {
    changing = false;
    updateButtons();
  }
}

singoBtn.addEventListener("click", () => invoke("open_chat_tab"));
settingsBtn.addEventListener("click", () => invoke("open_settings_tab"));
play.addEventListener("click", () => act("toggle_play"));
prevLineBtn.addEventListener("click", () => act("prev_line"));
nextLineBtn.addEventListener("click", () => act("next_line"));
nextSongBtn.addEventListener("click", () => act("next_song"));

loopBtn.addEventListener("click", () => {
  const order = ["list", "shuffle", "single", "sentence"];
  const cur = loopBtn.dataset.mode || "list";
  const next = order[(order.indexOf(cur) + 1) % order.length];
  act("set_loop_mode", { mode: next });
});

volSlider.addEventListener("input", () => {
  invoke("set_volume", { vol: Number(volSlider.value) });
});

moreBtn.addEventListener("click", () => {
  const show = toolsGroup.hidden;
  toolsGroup.hidden = !show;
  moreBtn.classList.toggle("active", show);
});

dockScrub.addEventListener("mousedown", () => { scrubbing = true; });
dockScrub.addEventListener("input", () => {
  if (currentState?.len_ms) {
    dockCurTime.textContent = fmtSec((Number(dockScrub.value) / 1000) * currentState.len_ms);
  }
});
dockScrub.addEventListener("change", async () => {
  scrubbing = false;
  const len = currentState?.len_ms || 1;
  await act("seek_ms", { ms: Math.round((Number(dockScrub.value) / 1000) * len) });
});

edgeControl.addEventListener("click", () => act("set_lyric_dock", { edge: edge === "bottom" ? "top" : "bottom" }));
expand.addEventListener("click", () => act("set_lyric_dock", { edge: null }));

listen("lyric-dock-mode", ({ payload }) => {
  revision++;
  updateEdge(payload);
  if (edge) void refresh();
}).then(refresh, refresh);
