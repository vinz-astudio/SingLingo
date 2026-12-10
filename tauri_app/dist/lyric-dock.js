const { invoke } = window.__TAURI__.core;
const { listen } = window.__TAURI__.event;

const grip = document.getElementById("dockGrip");
const singoBtn = document.getElementById("dockSingo");
const play = document.getElementById("dockPlay");
const prevSongBtn = document.getElementById("dockPrevSong");
const prevLineBtn = document.getElementById("dockPrevLine");
const nextLineBtn = document.getElementById("dockNextLine");
const nextSongBtn = document.getElementById("dockNextSong");
const loopBtn = document.getElementById("dockLoop");
const speedBtn = document.getElementById("dockSpeed");
const volBtn = document.getElementById("dockVolBtn");
const volBox = document.getElementById("dockVolBox");
const volSlider = document.getElementById("dockVol");
const dockFontDec = document.getElementById("dockFontDec");
const dockFontInc = document.getElementById("dockFontInc");
const dockSyncEarly = document.getElementById("dockSyncEarly");
const dockSyncReset = document.getElementById("dockSyncReset");
const dockSyncLate = document.getElementById("dockSyncLate");
const moreBtn = document.getElementById("dockMore");
const edgeControl = document.getElementById("dockEdge");
const screenBtn = document.getElementById("dockScreen");
const expand = document.getElementById("dockExpand");
const viewport = document.getElementById("dockLyrics");
const lyricTrack = document.getElementById("lyricTrack");
const lyricPrev = document.getElementById("lyricPrev");
const lyricCurr = document.getElementById("lyricCurr");
const lyricNext = document.getElementById("lyricNext");
const dockScrub = document.getElementById("dockScrub");
const dockSongTitle = document.getElementById("dockSongTitle");
const dockCurTime = document.getElementById("dockCurTime");
const dockTotTime = document.getElementById("dockTotTime");
const notice = document.getElementById("dockNotice");

let currentDockFontSize = 14;
function applyDockFontSize(sz) {
  currentDockFontSize = Math.max(11, Math.min(22, Number(sz) || 14));
  document.documentElement?.style?.setProperty?.("--dock-font-size", `${currentDockFontSize}px`);
}
async function stepDockFontSize(delta) {
  const next = Math.max(11, Math.min(22, currentDockFontSize + delta));
  applyDockFontSize(next);
  const s = await invoke("get_settings").catch(() => null);
  if (s) {
    await invoke("save_settings", {
      aiMode: s.ai_mode || "off",
      quizEnabled: s.quiz_enabled !== false,
      dockFontSize: next,
    }).catch(() => {});
  }
}
if (dockFontDec) dockFontDec.addEventListener("click", () => stepDockFontSize(-1));
if (dockFontInc) dockFontInc.addEventListener("click", () => stepDockFontSize(1));
listen("font-size-updated", (e) => {
  if (e?.payload?.dock_font_size) applyDockFontSize(e.payload.dock_font_size);
});
invoke("get_settings").then((s) => {
  if (s?.dock_font_size) applyDockFontSize(s.dock_font_size);
}).catch(() => {});

const SVG_PLAY = `<svg width="13" height="13" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2.1" stroke-linecap="round" stroke-linejoin="round"><polygon points="6 4 19 12 6 20 6 4"></polygon></svg>`;
const SVG_PAUSE = `<svg width="13" height="13" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2.1" stroke-linecap="round" stroke-linejoin="round"><rect x="6" y="4" width="4" height="16"></rect><rect x="14" y="4" width="4" height="16"></rect></svg>`;
const SVG_UP = `<svg width="13" height="13" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2.1" stroke-linecap="round" stroke-linejoin="round"><polyline points="18 15 12 9 6 15"></polyline></svg>`;
const SVG_DOWN = `<svg width="13" height="13" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2.1" stroke-linecap="round" stroke-linejoin="round"><polyline points="6 9 12 15 18 9"></polyline></svg>`;

const LOOP_ICONS = {
  list: {
    tip: "列表循环（点击切换）",
    svg: `<svg width="13" height="13" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2.1" stroke-linecap="round" stroke-linejoin="round"><polyline points="17 1 21 5 17 9"></polyline><path d="M3 11V9a4 4 0 0 1 4-4h14"></path><polyline points="7 23 3 19 7 15"></polyline><path d="M21 13v2a4 4 0 0 1-4 4H3"></path></svg>`,
  },
  shuffle: {
    tip: "随机播放（点击切换）",
    svg: `<svg width="13" height="13" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2.1" stroke-linecap="round" stroke-linejoin="round"><polyline points="16 3 21 3 21 8"></polyline><line x1="4" y1="20" x2="21" y2="3"></line><polyline points="21 16 21 21 16 21"></polyline><line x1="15" y1="15" x2="21" y2="21"></line><line x1="4" y1="4" x2="9" y2="9"></line></svg>`,
  },
  single: {
    tip: "单曲循环（点击切换）",
    svg: `<svg width="13" height="13" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2.1" stroke-linecap="round" stroke-linejoin="round"><polyline points="17 1 21 5 17 9"></polyline><path d="M3 11V9a4 4 0 0 1 4-4h14"></path><polyline points="7 23 3 19 7 15"></polyline><path d="M21 13v2a4 4 0 0 1-4 4H3"></path><text x="10.2" y="15" font-size="8" fill="currentColor" stroke="none" font-weight="700">1</text></svg>`,
  },
  sentence: {
    tip: "单句循环（点击切换）",
    svg: `<svg width="13" height="13" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2.1" stroke-linecap="round" stroke-linejoin="round"><path d="M21 15a2 2 0 0 1-2 2H7l-4 4V5a2 2 0 0 1 2-2h14a2 2 0 0 1 2 2z"></path><path d="M9 10h6"></path></svg>`,
  },
};

let edge = null;
let timer;
let revision = 0;
let reading = false;
let scrubbing = false;
let currentState = null;
let renderedLineKey = "";
let hoverTimer = null;
let hideDockTipTimer = null;
let hoverSeq = 0;
let pausedByHover = false;
let currentAiMode = "essential";
let cachedSongIdx = null;
let cachedSongLines = [];

function ensureSongLinesCached(songIdx) {
  if (songIdx === null || songIdx === undefined || songIdx === cachedSongIdx) return;
  cachedSongIdx = songIdx;
  invoke("get_song_lines", { songIdx })
    .then((lines) => {
      if (cachedSongIdx === songIdx && Array.isArray(lines)) {
        cachedSongLines = lines;
      }
    })
    .catch(() => {});
}

let dragStartTx = 0;
function startFreeDragStrip() {
  if (!cachedSongLines.length) return;
  const activeIdx = currentState?.line_idx || 0;
  lyricTrack.innerHTML = "";
  let activeEl = null;
  cachedSongLines.forEach((line, i) => {
    const sp = document.createElement("span");
    sp.className = `lyric drag-item${i === activeIdx ? " curr" : " prev"}`;
    sp.dataset.lineIdx = String(i);
    sp.dataset.timeMs = String(Math.round((line.time || 0) * 1000));
    sp.textContent = line.raw_text || "";
    lyricTrack.appendChild(sp);
    if (i === activeIdx) activeEl = sp;
  });
  const vpW = viewport.clientWidth || 360;
  if (activeEl) {
    dragStartTx = vpW / 2 - (activeEl.offsetLeft + activeEl.offsetWidth / 2);
  } else {
    dragStartTx = vpW / 2;
  }
  lyricTrack.style.transform = `translate3d(${dragStartTx.toFixed(1)}px, 0, 0)`;
}

function updateFreeDrag(dx) {
  const tx = dragStartTx + dx;
  lyricTrack.style.transform = `translate3d(${tx.toFixed(1)}px, 0, 0)`;
  const vpRect = viewport.getBoundingClientRect();
  const vpMid = vpRect.left + vpRect.width / 2;
  let bestEl = null;
  let bestDist = Infinity;
  lyricTrack.querySelectorAll(".drag-item").forEach((el) => {
    const r = el.getBoundingClientRect();
    const mid = r.left + r.width / 2;
    const d = Math.abs(mid - vpMid);
    if (d < bestDist) {
      bestDist = d;
      bestEl = el;
    }
    el.classList.remove("curr");
    el.classList.add("prev");
  });
  if (bestEl) {
    bestEl.classList.remove("prev");
    bestEl.classList.add("curr");
    const ms = Number(bestEl.dataset.timeMs || 0);
    dockCurTime.textContent = fmtSec(ms);
    if (currentState?.len_ms) {
      dockScrub.value = Math.round((ms / currentState.len_ms) * 1000);
    }
    return ms;
  }
  return barDragStartMs;
}

function restoreDockTrackDom() {
  lyricTrack.innerHTML = "";
  lyricTrack.append(lyricPrev, lyricCurr, lyricNext);
  renderedLineKey = "";
}

function scheduleDockTipHide() {
  clearTimeout(hideDockTipTimer);
  const mySeq = hoverSeq;
  hideDockTipTimer = setTimeout(async () => {
    if (pointerOverTrigger || mySeq !== hoverSeq) return;
    await invoke("hide_dock_tip").catch(() => {});
    if (pausedByHover && !pointerOverTrigger && mySeq === hoverSeq) {
      pausedByHover = false;
      await invoke("resume_from_hover").catch(() => {});
    }
  }, 300);
}

let pointerOverTrigger = false;
listen("dock-tip-closed", () => {
  pausedByHover = false;
  pointerOverTrigger = false;
  hoverSeq++;
  clearTimeout(hoverTimer);
  clearTimeout(hideDockTipTimer);
});
document.addEventListener?.("mouseleave", () => {
  pointerOverTrigger = false;
  clearTimeout(hoverTimer);
  scheduleDockTipHide();
});

invoke("get_settings").then((s) => { if (s?.ai_mode) currentAiMode = s.ai_mode; }).catch(() => {});

function fmtSec(ms) {
  const s = Math.max(0, Math.floor((ms || 0) / 1000));
  return `${String(Math.floor(s / 60)).padStart(2, "0")}:${String(s % 60).padStart(2, "0")}`;
}

function updateLoopBtn(mode) {
  const m = LOOP_ICONS[mode] ? mode : "list";
  loopBtn.dataset.mode = m;
  loopBtn.innerHTML = LOOP_ICONS[m].svg;
  loopBtn.title = LOOP_ICONS[m].tip;
  loopBtn.classList.toggle("active", m !== "list");
}

function attachDockWordHover(span, tok, tokIdx, state) {
  span.addEventListener("mouseenter", (e) => {
    if (barDragStartX !== null || barDragging) return;
    pointerOverTrigger = true;
    clearTimeout(hoverTimer);
    clearTimeout(hideDockTipTimer);
    const mySeq = ++hoverSeq;
    const clientX = e.clientX;
    hoverTimer = setTimeout(async () => {
      if (!pointerOverTrigger || mySeq !== hoverSeq || barDragStartX !== null || barDragging) return;
      const didPause = await invoke("pause_for_hover").catch(() => false);
      if (!pointerOverTrigger || mySeq !== hoverSeq) {
        if (didPause) await invoke("resume_from_hover").catch(() => {});
        return;
      }
      if (didPause) pausedByHover = true;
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
      if (!res || !pointerOverTrigger || mySeq !== hoverSeq) {
        if (pausedByHover && mySeq === hoverSeq) {
          pausedByHover = false;
          await invoke("resume_from_hover").catch(() => {});
        }
        return;
      }
      const baseCtx =
        res.context_note ||
        (currentAiMode !== "off"
          ? "Singo 正在按当前歌词句意解析…"
          : "纯本地模式：未启用 AI 语境解析");
      await invoke("show_dock_tip", {
        clientX,
        payload: {
          word: tok.text,
          phonetic: res.phonetic || tok.phonetic || "",
          phrase: res.phrase_match || "",
          zh: res.zh_explain || "",
          ctx: baseCtx,
        },
        updateOnly: false,
      }).catch(() => {});

      if (currentAiMode !== "off" && tok.kind !== "onomatopoeia" && state.text && mySeq === hoverSeq) {
        invoke("lookup_word_ai", { word: tok.text, lineText: state.text })
          .then((aiNote) => {
            if (aiNote && mySeq === hoverSeq) {
              invoke("show_dock_tip", {
                clientX,
                payload: {
                  word: tok.text,
                  phonetic: res.phonetic || tok.phonetic || "",
                  phrase: res.phrase_match || "",
                  zh: res.zh_explain || "",
                  ctx: `Singo 按当前歌词句意判断：${aiNote}`,
                },
                updateOnly: true,
              }).catch(() => {});
            }
          })
          .catch(() => {});
      }
    }, 200);
  });

  span.addEventListener("mouseleave", () => {
    pointerOverTrigger = false;
    clearTimeout(hoverTimer);
    scheduleDockTipHide();
  });
}

function renderSlidingLyrics(state) {
  const key = `${state.song_idx}|${state.line_idx}|${state.text}`;
  const isNewLine = key !== renderedLineKey;
  if (isNewLine) {
    renderedLineKey = key;
    lyricPrev.textContent = state.prev_text || "";
    lyricNext.textContent = state.next_text || "";
    lyricCurr.innerHTML = "";
    const frag = document.createDocumentFragment();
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
        frag.appendChild(span);
      });
    }
    // Inline sentence translation trigger right at the end of the active lyric line (hover to trigger & auto-pause)
    if (state.song_idx !== null) {
      const tBtn = document.createElement("button");
      tBtn.type = "button";
      tBtn.className = "dock-line-trans";
      tBtn.textContent = "译";
      tBtn.title = "悬停结合上下句翻译与理解本句";
      tBtn.addEventListener("mouseenter", (e) => {
        pointerOverTrigger = true;
        clearTimeout(hoverTimer);
        clearTimeout(hideDockTipTimer);
        const mySeq = ++hoverSeq;
        const cx = e.clientX;
        hoverTimer = setTimeout(async () => {
          if (!pointerOverTrigger || mySeq !== hoverSeq) return;
          const didPause = await invoke("pause_for_hover").catch(() => false);
          if (!pointerOverTrigger || mySeq !== hoverSeq) {
            if (didPause) await invoke("resume_from_hover").catch(() => {});
            return;
          }
          if (didPause) pausedByHover = true;
          await invoke("show_dock_tip", {
            clientX: cx,
            payload: {
              word: "整句对照理解",
              phonetic: state.song_title || "",
              phrase: "",
              zh: state.text || "",
              ctx: "Singo 正在结合上下句解析…",
            },
            updateOnly: false,
          }).catch(() => {});
          const msg = await invoke("explain_line_with_context", { lineIdx: state.line_idx }).catch(
            () => "暂无解析",
          );
          if (mySeq !== hoverSeq) return;
          await invoke("show_dock_tip", {
            clientX: cx,
            payload: {
              word: "整句对照理解",
              phonetic: state.song_title || "",
              phrase: "",
              zh: state.text || "",
              ctx: msg,
            },
            updateOnly: true,
          }).catch(() => {});
        }, 200);
      });
      tBtn.addEventListener("mouseleave", () => {
        pointerOverTrigger = false;
        clearTimeout(hoverTimer);
        scheduleDockTipHide();
      });
      tBtn.addEventListener("click", (e) => e.stopPropagation());
      frag.appendChild(tBtn);
    }
    if (toks.length > 0 || state.song_idx !== null) {
      lyricCurr.appendChild(frag);
    }
  }

  // Subtitle-style static centering: active line centered with prev/next ghosts on left/right; only slides during user drag
  if (isNewLine || viewport.clientWidth !== lastDockVpW) {
    lastDockVpW = viewport.clientWidth || 360;
    const currCenter = lyricCurr.offsetLeft + lyricCurr.offsetWidth / 2;
    const tx = lastDockVpW / 2 - currCenter;
    lyricTrack.style.transform = `translate3d(${tx.toFixed(1)}px, 0, 0)`;
  }
}

let lastDockVpW = 0;

function updateEdge(next) {
  edge = next;
  if (edge && !timer) timer = window.setInterval(refresh, 220);
  if (!edge && timer) {
    window.clearInterval(timer);
    timer = undefined;
  }
  updateButtons();
}

function updateButtons() {
  edgeControl.innerHTML = edge === "bottom" ? SVG_UP : SVG_DOWN;
  edgeControl.title = edge === "bottom" ? "停靠到顶部" : "停靠到底部";
  edgeControl.setAttribute("aria-label", edgeControl.title);
  play.disabled = edgeControl.disabled = !edge;
  expand.disabled = false;
}

let dockIdleTick = 0;
async function refresh() {
  if (document.hidden || reading) return;
  if (currentState && !currentState.is_playing && (++dockIdleTick % 4 !== 0)) return;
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
    if (speedBtn) {
      const sp = Number(state.playback_speed || 1.0);
      speedBtn.textContent = `${sp.toFixed(sp === 0.75 || sp === 0.85 || sp === 1.25 ? 2 : 1)}x`;
      speedBtn.classList.toggle("active", Math.abs(sp - 1.0) > 0.02);
    }
    if (!volSlider?.matches?.(":active")) {
      volSlider.value = state.volume ?? 45;
      renderVolBtnState(state.volume ?? 45);
    }
    if (dockSongTitle) {
      const titleText = state.song_title || "SingLingo";
      if (dockSongTitle.textContent !== titleText) {
        dockSongTitle.textContent = titleText;
        dockSongTitle.title = titleText;
      }
    }
    if (dockSyncReset) {
      const offMs = Number(state.lyric_offset_ms || 0);
      dockSyncReset.hidden = offMs === 0;
      if (offMs !== 0) {
        const sec = (offMs / 1000).toFixed(1);
        dockSyncReset.textContent = `${offMs > 0 ? "+" : ""}${sec}s`;
        dockSyncReset.title = `当前歌词偏移 ${offMs > 0 ? "+" : ""}${sec}s（点击重置为 0）`;
      }
    }
    dockCurTime.textContent = fmtSec(state.pos_ms);
    dockTotTime.textContent = fmtSec(state.len_ms);
    if (!scrubbing && state.len_ms > 0) {
      dockScrub.value = Math.round((state.pos_ms / state.len_ms) * 1000);
    }
    ensureSongLinesCached(state.song_idx);
    if (!barDragging && Date.now() > dragGraceUntil) renderSlidingLyrics(state);
  } catch {
    // Keep last displayed state
  } finally {
    reading = false;
  }
}

let actInFlight = false;
let pendingAct = null;
function act(command, args) {
  notice.hidden = true;
  if (command !== "pause_for_hover") {
    pausedByHover = false;
    hoverSeq++;
    clearTimeout(hoverTimer);
    clearTimeout(hideDockTipTimer);
  }
  if (actInFlight) {
    pendingAct = { command, args };
    return;
  }
  actInFlight = true;
  invoke(command, args)
    .then(() => void refresh())
    .catch((error) => {
      notice.textContent = typeof error === "string" ? error : "操作失败，请重试。";
      notice.hidden = false;
    })
    .finally(() => {
      actInFlight = false;
      if (pendingAct) {
        const next = pendingAct;
        pendingAct = null;
        act(next.command, next.args);
      }
    });
}

singoBtn.addEventListener("click", (e) => {
  e.stopPropagation();
  const r = singoBtn.getBoundingClientRect();
  invoke("open_chat_tab", { anchorX: r.left + r.width / 2 });
});
moreBtn.addEventListener("click", (e) => {
  e.stopPropagation();
  const r = moreBtn.getBoundingClientRect();
  invoke("open_settings_tab", { anchorX: r.left + r.width / 2 });
});
play.addEventListener("click", () => act("toggle_play"));
if (prevSongBtn) prevSongBtn.addEventListener("click", () => act("prev_song"));
prevLineBtn.addEventListener("click", () => act("prev_line"));
nextLineBtn.addEventListener("click", () => act("next_line"));
nextSongBtn.addEventListener("click", () => act("next_song"));

loopBtn.addEventListener("click", () => {
  const order = ["list", "shuffle", "single", "sentence"];
  const cur = loopBtn.dataset.mode || "list";
  const next = order[(order.indexOf(cur) + 1) % order.length];
  act("set_loop_mode", { mode: next });
});

if (speedBtn) {
  speedBtn.addEventListener("click", () => {
    const speeds = [0.75, 0.85, 1.0, 1.25];
    const cur = Number(currentState?.playback_speed || 1.0);
    const idx = speeds.findIndex((s) => Math.abs(s - cur) < 0.04);
    const next = speeds[(idx + 1) % speeds.length];
    act("set_playback_speed", { speed: next });
  });
}

window.addEventListener?.("keydown", (e) => {
  if (e.target && ["INPUT", "TEXTAREA", "SELECT"].includes(e.target.tagName)) return;
  if (e.code === "Space" || e.key === "MediaPlayPause") { e.preventDefault(); act("toggle_play"); }
  else if (e.code === "ArrowLeft") { e.preventDefault(); act("prev_line"); }
  else if (e.code === "ArrowRight") { e.preventDefault(); act("next_line"); }
  else if (e.key === "MediaTrackPrevious") { e.preventDefault(); act("prev_song"); }
  else if (e.key === "MediaTrackNext") { e.preventDefault(); act("next_song"); }
});

const SVG_VOL_ON = '<svg width="14" height="14" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2.1" stroke-linecap="round" stroke-linejoin="round"><polygon points="11 5 6 9 2 9 2 15 6 15 11 19 11 5"></polygon><path d="M15.54 8.46a5 5 0 0 1 0 7.07"></path><path d="M19.07 4.93a10 10 0 0 1 0 14.14"></path></svg>';
const SVG_VOL_MUTE = '<svg width="14" height="14" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2.1" stroke-linecap="round" stroke-linejoin="round"><polygon points="11 5 6 9 2 9 2 15 6 15 11 19 11 5"></polygon><line x1="23" y1="9" x2="17" y2="15"></line><line x1="17" y1="9" x2="23" y2="15"></line></svg>';
const volWrap = document.getElementById("dockVolWrap");
let lastNonZeroVol = 45;
let volHideTimer = null;

function renderVolBtnState(vol) {
  const v = Number(vol ?? 45);
  if (v > 0) lastNonZeroVol = v;
  const muted = v === 0;
  volBtn.innerHTML = muted ? SVG_VOL_MUTE : SVG_VOL_ON;
  volBtn.classList.toggle("active", muted);
  volBtn.title = muted ? "已静音（点击恢复，悬停调音量）" : "点击静音（悬停调音量）";
}

if (volWrap) {
  volWrap.addEventListener("mouseenter", () => {
    clearTimeout(volHideTimer);
    volBox.hidden = false;
  });
  volWrap.addEventListener("mouseleave", () => {
    clearTimeout(volHideTimer);
    volHideTimer = setTimeout(() => {
      if (!volSlider?.matches?.(":active")) volBox.hidden = true;
    }, 240);
  });
}

volBtn.addEventListener("click", (e) => {
  e.stopPropagation();
  const cur = Number(volSlider.value || 0);
  const next = cur > 0 ? 0 : (lastNonZeroVol > 0 ? lastNonZeroVol : 45);
  volSlider.value = next;
  renderVolBtnState(next);
  invoke("set_volume", { vol: next });
});
volBox.addEventListener("click", (e) => e.stopPropagation());
window.addEventListener?.("click", () => {
  if (!volBox.hidden) volBox.hidden = true;
  invoke("hide_dock_tip").catch(() => {});
});

volSlider.addEventListener("input", () => {
  const next = Number(volSlider.value);
  renderVolBtnState(next);
  invoke("set_volume", { vol: next });
});

if (dockSyncEarly) dockSyncEarly.addEventListener("click", () => act("shift_lyric_offset", { stepMs: -500 }));
if (dockSyncLate) dockSyncLate.addEventListener("click", () => act("shift_lyric_offset", { stepMs: 500 }));
if (dockSyncReset) dockSyncReset.addEventListener("click", () => act("shift_lyric_offset", { stepMs: 0 }));

dockScrub.addEventListener("mousedown", () => { scrubbing = true; });
dockScrub.addEventListener("input", () => {
  if (currentState?.len_ms) {
    dockCurTime.textContent = fmtSec((Number(dockScrub.value) / 1000) * currentState.len_ms);
  }
});
dockScrub.addEventListener("change", () => {
  scrubbing = false;
  const len = currentState?.len_ms || 1;
  act("seek_ms", { ms: Math.round((Number(dockScrub.value) / 1000) * len), autoPlay: true });
});

// Mousewheel on Bar lyrics: scroll up/left -> prev line, down/right -> next line
let lastWheelAt = 0;
viewport.addEventListener("wheel", (e) => {
  e.preventDefault();
  const now = Date.now();
  if (now - lastWheelAt < 180) return;
  lastWheelAt = now;
  const delta = Math.abs(e.deltaY) >= Math.abs(e.deltaX) ? e.deltaY : e.deltaX;
  if (delta > 0) act("next_line");
  else if (delta < 0) act("prev_line");
}, { passive: false });

// Horizontal drag on Bar lyrics area to scrub song progress
let barDragStartX = null;
let barDragStartMs = 0;
let barDragging = false;
let dragGraceUntil = 0;
viewport.addEventListener("mousedown", (e) => {
  if (e.button !== 0 || e.target.closest("button")) return;
  barDragStartX = e.clientX;
  barDragStartMs = currentState?.pos_ms || 0;
  barDragging = false;
});
let lastDragTargetMs = 0;
window.addEventListener?.("mousemove", (e) => {
  if (barDragStartX === null) return;
  const dx = e.clientX - barDragStartX;
  if (!barDragging && Math.abs(dx) > 8) {
    barDragging = true;
    scrubbing = true;
    clearTimeout(hoverTimer);
    hoverSeq++;
    document.body.classList.add("bar-dragging");
    viewport.classList.add("dragging");
    window.getSelection()?.removeAllRanges();
    startFreeDragStrip();
  }
  if (barDragging) {
    lastDragTargetMs = updateFreeDrag(dx);
  }
});
window.addEventListener?.("mouseup", (e) => {
  if (barDragStartX === null) return;
  document.body.classList.remove("bar-dragging");
  viewport.classList.remove("dragging");
  if (barDragging) {
    const dx = e.clientX - barDragStartX;
    const targetMs = updateFreeDrag(dx);
    restoreDockTrackDom();
    scrubbing = false;
    dragGraceUntil = Date.now() + 380;
    act("seek_ms", { ms: Math.max(0, Math.min(currentState?.len_ms || targetMs, targetMs)), autoPlay: true });
  }
  barDragStartX = null;
  barDragging = false;
  scrubbing = false;
});
window.addEventListener?.("blur", () => {
  if (barDragging) restoreDockTrackDom();
  document.body.classList.remove("bar-dragging");
  viewport.classList.remove("dragging");
  scrubbing = false;
  barDragStartX = null;
  barDragging = false;
});

edgeControl.addEventListener("click", () => act("set_lyric_dock", { edge: edge === "bottom" ? "top" : "bottom" }));
if (screenBtn) {
  screenBtn.addEventListener("click", () => act("cycle_lyric_dock_screen"));
  invoke("get_monitor_count").then((n) => {
    screenBtn.hidden = !(Number(n) > 1);
  }).catch(() => {});
}
expand.addEventListener("click", () => act("set_lyric_dock", { edge: null }));

// Drag whole Bar by left grip handle, song title, or non-button empty area across monitors / edges
let dragFromGrip = false;
let gripHintTimer = null;
function beginWholeBarDrag(e, isGrip) {
  if (e.button !== 0) return;
  e.preventDefault?.();
  dragFromGrip = isGrip;
  document.body?.classList?.add("dock-moving");
  invoke("start_lyric_dock_drag", { grabX: e.clientX ?? 18 }).catch(() => {
    document.body?.classList?.remove("dock-moving");
  });
}
if (grip) {
  grip.addEventListener("mousedown", (e) => {
    e.stopPropagation?.();
    beginWholeBarDrag(e, true);
  });
}
document.body?.addEventListener?.("mousedown", (e) => {
  if (e.button !== 0) return;
  if (e.target?.closest?.("button, input, #dockLyrics, #dockGrip")) return;
  beginWholeBarDrag(e, false);
});
listen("lyric-dock-drag-ended", ({ payload: moved }) => {
  document.body?.classList?.remove("dock-moving");
  if (!moved && dragFromGrip && notice) {
    notice.textContent = "按住左侧 ⋮⋮ 把手不放并拖动，即可把整个歌词条移到任意屏幕的顶部或底部";
    notice.hidden = false;
    clearTimeout(gripHintTimer);
    gripHintTimer = setTimeout(() => { notice.hidden = true; }, 2600);
  }
  dragFromGrip = false;
});

listen("state-changed", () => void refresh());
listen("lyric-dock-mode", ({ payload }) => {
  revision++;
  updateEdge(payload);
  if (screenBtn) {
    invoke("get_monitor_count").then((n) => {
      screenBtn.hidden = !(Number(n) > 1);
    }).catch(() => {});
  }
  if (edge) void refresh();
}).then(refresh, refresh);
