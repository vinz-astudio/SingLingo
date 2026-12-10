const assert = require("node:assert/strict");
const { readFileSync } = require("node:fs");
const path = require("node:path");
const { test } = require("node:test");
const vm = require("node:vm");

const script = readFileSync(path.join(__dirname, "../dist/lyric-dock.js"), "utf8");
const dockHtml = readFileSync(path.join(__dirname, "../dist/lyric-dock.html"), "utf8");
const state = { edge: "top", is_playing: true, song_idx: 0, line_idx: 1, text: "First line", tokens: [{ text: "First", kind: "word" }, { text: " line", kind: "punct" }] };

function loadDock({ reduce = false, startDocked = false, monitors = 2 } = {}) {
  const controls = new Map();
  const bodyEvents = {};
  const winEvents = {};
  const commands = [];
  const callbacks = {};
  let subscribed;
  const subscription = new Promise((resolve) => { subscribed = resolve; });
  const mockNode = (isFrag = false) => ({
    _isFrag: isFrag,
    events: {},
    children: [],
    dataset: {},
    style: {},
    clientWidth: 360,
    offsetLeft: 20,
    offsetWidth: 80,
    set innerHTML(value) { if (!value) this.children.length = 0; },
    classList: { toggle() {}, add() {}, remove() {} },
    matches: () => false,
    closest: () => null,
    querySelectorAll: () => [],
    getBoundingClientRect: () => ({ left: 0, width: 100 }),
    addEventListener(type, handler) { this.events[type] = handler; },
    setAttribute() {},
    setPointerCapture() {},
    releasePointerCapture() {},
    append(...items) {
      for (const child of items) {
        if (child?._isFrag) this.children.push(...child.children);
        else { this.children.push(child); if (child) child.parent = this; }
      }
    },
    appendChild(child) {
      if (child?._isFrag) this.children.push(...child.children);
      else { this.children.push(child); if (child) child.parent = this; }
      return child;
    },
    remove() { if (this.parent) this.parent.children = this.parent.children.filter((child) => child !== this); },
  });
  const element = (id) => {
    if (!controls.has(id)) controls.set(id, mockNode());
    return controls.get(id);
  };
  const bodyNode = {
    ...mockNode(),
    events: bodyEvents,
    addEventListener(type, handler) { bodyEvents[type] = handler; },
  };
  const context = vm.createContext({
    setTimeout,
    clearTimeout,
    document: {
      getElementById: element,
      createElement: () => mockNode(false),
      createDocumentFragment: () => mockNode(true),
      documentElement: { style: { setProperty() {} } },
      body: bodyNode,
      addEventListener() {},
      hidden: false,
    },
    window: {
      matchMedia: () => ({ matches: reduce }),
      setInterval: () => 1,
      clearInterval() {},
      addEventListener(type, handler) { winEvents[type] = handler; },
      __TAURI__: {
        core: { invoke: async (command, args) => {
          commands.push({ command, args: args && { ...args } });
          if (command === "get_lyric_dock_state" && startDocked) return state;
          if (command === "get_monitor_count") return monitors;
          if (command === "get_song_lines") return [{ time: 0, raw_text: "First line" }];
          return undefined;
        } },
        event: { listen: (event, handler) => {
          callbacks[event] = handler;
          return subscription;
        } },
      },
    },
  });
  vm.runInContext(script, context);
  return { element, bodyEvents, winEvents, commands, subscribed, run: (body) => vm.runInContext(body, context),
    modeChanged: (payload) => callbacks["lyric-dock-mode"]({ payload }),
    emit: (event, payload) => callbacks[event]?.({ payload }) };
}

test("renderSlidingLyrics updates only when the active line key changes", () => {
  const ui = loadDock();
  ui.run('renderSlidingLyrics({ song_idx: 0, line_idx: 1, text: "One", tokens: [{ text: "One", kind: "word" }] })');
  const firstChildren = [...ui.element("lyricCurr").children];
  ui.run('renderSlidingLyrics({ song_idx: 0, line_idx: 1, text: "One", tokens: [{ text: "One", kind: "word" }] })');
  assert.equal(ui.element("lyricCurr").children[0], firstChildren[0]);
  ui.run('renderSlidingLyrics({ song_idx: 0, line_idx: 2, text: "Two", tokens: [{ text: "Two", kind: "word" }] })');
  assert.equal(ui.element("lyricCurr").children[0].textContent, "Two");
});

test("dock controls switch edge, cycle screens, drag whole bar by grip, and restore the floater", async () => {
  assert.match(dockHtml, /id="dockGrip"/);
  const ui = loadDock({ reduce: true, startDocked: true, monitors: 2 });
  await ui.run("refresh()");
  assert.equal(ui.element("dockPlay").title, "暂停");
  await ui.element("dockEdge").events.click();
  await new Promise(setImmediate);
  await ui.element("dockScreen").events.click();
  await new Promise(setImmediate);
  await ui.element("dockExpand").events.click();
  await new Promise(setImmediate);
  assert.deepEqual(
    ui.commands.filter(({ command }) => command === "set_lyric_dock").map(({ args }) => args),
    [{ edge: "bottom" }, { edge: null }],
  );
  assert.equal(ui.commands.filter(({ command }) => command === "cycle_lyric_dock_screen").length, 1);

  ui.element("dockGrip").events.mousedown({ button: 0, clientX: 16 });
  assert.deepEqual(
    ui.commands.filter(({ command }) => command === "start_lyric_dock_drag").map(({ args }) => args),
    [{ grabX: 16 }],
  );
  ui.emit("lyric-dock-drag-ended", false);
  assert.equal(ui.element("dockNotice").hidden, false);
  assert.match(ui.element("dockNotice").textContent, /把手/);

  ui.modeChanged(null);
  assert.equal(ui.element("dockPlay").disabled, true);
});

test("a saved dock mode loads the current lyric after the event listener starts using get_song_lines", async () => {
  const ui = loadDock({ startDocked: true });
  assert.deepEqual(ui.commands.filter((c) => c.command !== "get_settings" && c.command !== "get_monitor_count"), []);
  ui.subscribed();
  await new Promise(setImmediate);
  assert.equal(ui.element("lyricCurr").children[0].textContent, "First");
  assert.equal(ui.element("dockPlay").disabled, false);
  assert.equal(ui.commands.some((c) => c.command === "get_song_lines"), true);
  assert.equal(ui.commands.some((c) => c.command === "get_songs"), false);
});
