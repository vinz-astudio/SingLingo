const { invoke } = window.__TAURI__.core;
const { listen } = window.__TAURI__.event;
const play = document.getElementById("dockPlay");
const edgeControl = document.getElementById("dockEdge");
const expand = document.getElementById("dockExpand");
const viewport = document.getElementById("dockLyrics");
const notice = document.getElementById("dockNotice");
const reducedMotion = window.matchMedia("(prefers-reduced-motion: reduce)");
let currentLine;
let outgoingLine;
let lineKey;
let edge = null;
let timer;
let revision = 0;
let reading = false;
let changing = false;

function showLine(state) {
  const key = JSON.stringify([state.song_idx, state.line_idx, state.text]);
  if (key === lineKey) return;
  lineKey = key;
  const incoming = document.createElement("span");
  incoming.className = "lyric";
  incoming.textContent = state.text;
  incoming.title = state.text;
  outgoingLine?.remove();
  if (currentLine && !reducedMotion.matches) {
    const previous = currentLine;
    outgoingLine = previous;
    previous.setAttribute("aria-hidden", "true");
    previous.animate(
      [{ opacity: 1, transform: "translateX(0)" }, { opacity: 0, transform: "translateX(22px)" }],
      { duration: 330, easing: "ease-in", fill: "forwards" },
    ).onfinish = () => previous.remove();
    incoming.animate(
      [{ opacity: 0, transform: "translateX(-22px)" }, { opacity: 1, transform: "translateX(0)" }],
      { duration: 490, easing: "ease-out" },
    );
  } else {
    currentLine?.remove();
  }
  viewport.append(incoming);
  currentLine = incoming;
}

function updateEdge(next) {
  edge = next;
  if (edge && !timer) timer = window.setInterval(refresh, 160);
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
    play.textContent = state.is_playing ? "Ⅱ" : "▶";
    play.title = state.is_playing ? "暂停" : "播放";
    play.setAttribute("aria-label", play.title);
    showLine(state);
  } catch {
    // Leave the last displayed lyric in place when an individual poll fails.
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

play.addEventListener("click", () => act("toggle_play"));
edgeControl.addEventListener("click", () => act("set_lyric_dock", { edge: edge === "bottom" ? "top" : "bottom" }));
expand.addEventListener("click", () => act("set_lyric_dock", { edge: null }));
listen("lyric-dock-mode", ({ payload }) => {
  revision++;
  updateEdge(payload);
  if (edge) void refresh();
}).then(refresh, refresh);
