const { invoke } = window.__TAURI__.core;
const { getCurrentWindow } = window.__TAURI__.window;
const { listen } = window.__TAURI__.event;

const appWin = getCurrentWindow();
let songs = [];
let state = {
  song_idx: 0,
  active_line_idx: 0,
  pos_ms: 0,
  len_ms: 1,
  is_playing: false,
  is_loop_sentence: false,
  volume: 85,
  lyrics_visible: true,
};

const botWrap = document.getElementById("botWrap");
const eqRing = document.getElementById("eqRing");
const statusDot = document.getElementById("statusDot");
const songTitle = document.getElementById("songTitle");
const btnPlay = document.getElementById("btnPlay");
const btnLoop = document.getElementById("btnLoop");
const btnLyrics = document.getElementById("btnLyrics");

const PLAY_SVG = `<svg width="14" height="14" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2.2" stroke-linecap="round" stroke-linejoin="round"><polygon points="6 4 19 12 6 20 6 4"></polygon></svg>`;
const PAUSE_SVG = `<svg width="14" height="14" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2.2" stroke-linecap="round" stroke-linejoin="round"><rect x="6" y="4" width="4" height="16"></rect><rect x="14" y="4" width="4" height="16"></rect></svg>`;

// --- Arc Geometry Helpers (Center = 132, 132, Radius = 65) ---
const CX = 132, CY = 132, ARC_R = 65;

function polar(deg) {
  const rad = (deg * Math.PI) / 180;
  return { x: CX + ARC_R * Math.cos(rad), y: CY + ARC_R * Math.sin(rad) };
}

function arcPath(aStart, aEnd, sweepFlag) {
  const p1 = polar(aStart);
  const p2 = polar(aEnd);
  return `M ${p1.x.toFixed(1)} ${p1.y.toFixed(1)} A ${ARC_R} ${ARC_R} 0 0 ${sweepFlag} ${p2.x.toFixed(1)} ${p2.y.toFixed(1)}`;
}

// Left Progress Arc: 132deg (bottom-left) -> 228deg (top-left) clockwise (sweep=1)
const PROG_START = 132, PROG_END = 228;
document.getElementById("progTrack").setAttribute("d", arcPath(PROG_START, PROG_END, 1));
document.getElementById("progHit").setAttribute("d", arcPath(PROG_START, PROG_END, 1));

// Right Volume Arc: 48deg (bottom-right) -> -48deg (top-right) counter-clockwise (sweep=0)
const VOL_START = 48, VOL_END = -48;
document.getElementById("volTrack").setAttribute("d", arcPath(VOL_START, VOL_END, 0));
document.getElementById("volHit").setAttribute("d", arcPath(VOL_START, VOL_END, 0));

function updateProgressArc(frac) {
  const f = Math.max(0.001, Math.min(1, frac));
  const ang = PROG_START + (PROG_END - PROG_START) * f;
  document.getElementById("progFill").setAttribute("d", arcPath(PROG_START, ang, 1));
  const pt = polar(ang);
  document.getElementById("progThumb").setAttribute("cx", pt.x.toFixed(1));
  document.getElementById("progThumb").setAttribute("cy", pt.y.toFixed(1));
}

function updateVolumeArc(volPct) {
  const f = Math.max(0.001, Math.min(1, volPct / 100));
  const ang = VOL_START + (VOL_END - VOL_START) * f;
  document.getElementById("volFill").setAttribute("d", arcPath(VOL_START, ang, 0));
  const pt = polar(ang);
  document.getElementById("volThumb").setAttribute("cx", pt.x.toFixed(1));
  document.getElementById("volThumb").setAttribute("cy", pt.y.toFixed(1));
}

let dragMode = null; // "prog" | "vol"
function fracFromPointer(e, isLeft) {
  const rect = document.getElementById("arcHud").getBoundingClientRect();
  const x = ((e.clientX - rect.left) / rect.width) * 264 - CX;
  const y = ((e.clientY - rect.top) / rect.height) * 264 - CY;
  let deg = (Math.atan2(y, x) * 180) / Math.PI;
  if (isLeft) {
    if (deg < 0) deg += 360;
    return Math.max(0, Math.min(1, (deg - PROG_START) / (PROG_END - PROG_START)));
  } else {
    return Math.max(0, Math.min(1, (VOL_START - deg) / (VOL_START - VOL_END)));
  }
}

document.getElementById("progHit").addEventListener("mousedown", (e) => {
  e.stopPropagation();
  dragMode = "prog";
  const f = fracFromPointer(e, true);
  updateProgressArc(f);
});
document.getElementById("volHit").addEventListener("mousedown", (e) => {
  e.stopPropagation();
  dragMode = "vol";
  const v = Math.round(fracFromPointer(e, false) * 100);
  updateVolumeArc(v);
  invoke("set_volume", { vol: v });
});
window.addEventListener("mousemove", (e) => {
  if (dragMode === "prog") {
    updateProgressArc(fracFromPointer(e, true));
  } else if (dragMode === "vol") {
    const v = Math.round(fracFromPointer(e, false) * 100);
    updateVolumeArc(v);
    invoke("set_volume", { vol: v });
  }
});
window.addEventListener("mouseup", async (e) => {
  if (dragMode === "prog") {
    const f = fracFromPointer(e, true);
    const targetMs = Math.round(f * (state.len_ms || 1));
    dragMode = null;
    renderState(await invoke("seek_ms", { ms: targetMs }));
  } else if (dragMode === "vol") {
    dragMode = null;
  }
});

// Build 16 radial equalizer bars around Bot (62, 59)
const EQ_COUNT = 16;
const eqBars = [];
for (let i = 0; i < EQ_COUNT; i++) {
  const line = document.createElementNS("http://www.w3.org/2000/svg", "line");
  line.classList.add("eq-bar");
  eqRing.appendChild(line);
  eqBars.push(line);
}

let eqRafId = 0;
let lastEqTs = 0;
function animateEq(ts) {
  eqRafId = 0;
  if (!state.is_playing || document.hidden) return;
  if (ts - lastEqTs >= 66) {
    lastEqTs = ts;
    const t = ts * 0.004;
    for (let i = 0; i < EQ_COUNT; i++) {
      const a = (i / EQ_COUNT) * Math.PI * 2 + t * 0.35;
      const len = 4 + Math.abs(Math.sin(t * 2.4 + i * 1.15)) * 10;
      const r1 = 39;
      const r2 = r1 + len;
      eqBars[i].setAttribute("x1", (62 + Math.cos(a) * r1).toFixed(1));
      eqBars[i].setAttribute("y1", (59 + Math.sin(a) * r1).toFixed(1));
      eqBars[i].setAttribute("x2", (62 + Math.cos(a) * r2).toFixed(1));
      eqBars[i].setAttribute("y2", (59 + Math.sin(a) * r2).toFixed(1));
    }
  }
  eqRafId = requestAnimationFrame(animateEq);
}
function ensureEqLoop() {
  if (state.is_playing && !document.hidden && !eqRafId) {
    eqRafId = requestAnimationFrame(animateEq);
  }
}

function renderState(s) {
  state = s;
  ensureEqLoop();
  botWrap.classList.toggle("singing", !!s.is_playing);
  statusDot.classList.toggle("playing", !!s.is_playing);
  btnPlay.innerHTML = s.is_playing ? PAUSE_SVG : PLAY_SVG;
  btnPlay.classList.toggle("playing", !!s.is_playing);
  const lm = s.loop_mode || (s.is_loop_sentence ? "sentence" : "list");
  btnLoop.classList.toggle("active", lm !== "list");
  const loopTag = document.getElementById("loopTag");
  if (loopTag) {
    loopTag.textContent = lm === "sentence" ? "句" : lm === "single" ? "1" : lm === "shuffle" ? "乱" : "";
  }
  document.querySelectorAll(".lm-btn").forEach((b) => {
    b.classList.toggle("active", b.dataset.mode === lm);
  });
  btnLyrics.classList.toggle("lyrics-on", !!s.lyrics_visible);

  if (s.song_idx !== null && songs[s.song_idx]) {
    songTitle.textContent = songs[s.song_idx].title;
  }
  if (dragMode !== "prog" && s.len_ms > 0) {
    updateProgressArc(s.pos_ms / s.len_ms);
  }
  if (dragMode !== "vol") {
    updateVolumeArc(s.volume);
  }
}

async function init() {
  songs = await invoke("get_songs");
  renderState(await invoke("get_state"));
}

// Bot Drag vs Click -> Toggle Independent Floating Chat Dialog Window
let downPos = null;
let dragged = false;
botWrap.addEventListener("mousedown", (e) => {
  if (e.button !== 0 || dragMode) return;
  downPos = { x: e.screenX, y: e.screenY };
  dragged = false;
});
window.addEventListener("mousemove", (e) => {
  if (!downPos || dragged || dragMode) return;
  const dx = Math.abs(e.screenX - downPos.x);
  const dy = Math.abs(e.screenY - downPos.y);
  if (dx > 4 || dy > 4) {
    dragged = true;
    downPos = null;
    appWin.startDragging();
  }
});
window.addEventListener("mouseup", async () => {
  if (downPos && !dragged) {
    await invoke("open_chat_tab");
  }
  downPos = null;
});

document.getElementById("btnClose").addEventListener("click", () => invoke("hide_current_window"));
document.getElementById("btnPrevSong").addEventListener("click", async () => renderState(await invoke("prev_song")));
document.getElementById("btnPrevLine").addEventListener("click", async () => renderState(await invoke("prev_line")));
document.getElementById("btnNextLine").addEventListener("click", async () => renderState(await invoke("next_line")));
document.getElementById("btnNextSong").addEventListener("click", async () => renderState(await invoke("next_song")));
const loopMenu = document.getElementById("loopMenu");
btnLoop.addEventListener("click", (e) => {
  e.stopPropagation();
  loopMenu.style.display = loopMenu.style.display === "flex" ? "none" : "flex";
});
document.querySelectorAll(".lm-btn").forEach((b) => {
  b.addEventListener("click", async (e) => {
    e.stopPropagation();
    loopMenu.style.display = "none";
    renderState(await invoke("set_loop_mode", { mode: b.dataset.mode }));
  });
});
window.addEventListener("click", () => { loopMenu.style.display = "none"; });
btnPlay.addEventListener("click", async () => renderState(await invoke("toggle_play")));
btnLyrics.addEventListener("click", async () => {
  const vis = await invoke("toggle_lyrics_window");
  btnLyrics.classList.toggle("lyrics-on", vis);
});
document.getElementById("btnDockBar")?.addEventListener("click", async () => {
  await invoke("set_lyric_dock", { edge: "bottom" });
});

listen("state-changed", (e) => renderState(e.payload));
listen("songs-updated", async () => {
  songs = await invoke("get_songs");
  renderState(await invoke("get_state"));
});

let orbPolling = false;
let orbIdleTick = 0;
setInterval(async () => {
  if (document.hidden || orbPolling) return;
  if (!state?.is_playing && (++orbIdleTick % 3 !== 0)) return;
  orbPolling = true;
  try {
    renderState(await invoke("get_state"));
  } finally {
    orbPolling = false;
  }
}, 1000);

init();
