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

let edge = null;
let timer;
let revision = 0;
let reading = false;
let changing = false;
let scrubbing = false;
let currentState = null;

function fmtSec(ms) {
  const s = Math.max(0, Math.floor((ms || 0) / 1000));
  return `${String(Math.floor(s / 60)).padStart(2, "0")}:${String(s % 60).padStart(2, "0")}`;
}

function updateLoopBtn(mode) {
  const m = mode || "list";
  loopBtn.dataset.mode = m;
  loopBtn.textContent =
    m === "shuffle" ? "🔀 随机" :
    m === "single" ? "🔂 单曲" :
    m === "sentence" ? "💬 单句" : "🔁 列表";
}

function renderSlidingLyrics(state) {
  lyricPrev.textContent = state.prev_text ? `${state.prev_text}` : "";
  lyricCurr.textContent = state.text || "";
  lyricNext.textContent = state.next_text ? `${state.next_text}` : "";

  // Right-to-left progress-synced horizontal glide
  const start = state.line_start_ms || 0;
  const end = Math.max(start + 800, state.line_end_ms || start + 4000);
  const frac = Math.max(0, Math.min(1, ((state.pos_ms || 0) - start) / (end - start)));

  const vpW = viewport.clientWidth || 360;
  const trackW = lyricTrack.scrollWidth || vpW;
  const currCenter = lyricCurr.offsetLeft + lyricCurr.offsetWidth / 2;
  // Slide from right side (+65px) toward left (-65px) smoothly as line progresses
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
  edgeControl.textContent = edge === "bottom" ? "↑" : "↓";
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
    play.textContent = state.is_playing ? "⏸" : "▶";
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
    // Keep last displayed state on transient poll failure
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
