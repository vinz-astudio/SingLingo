const assert = require("node:assert/strict");
const { readFileSync } = require("node:fs");
const path = require("node:path");
const { test } = require("node:test");
const vm = require("node:vm");

const script = readFileSync(path.join(__dirname, "../dist/lyric-dock.js"), "utf8");
const state = { edge: "top", is_playing: true, song_idx: 0, line_idx: 1, text: "First line" };

function loadDock({ reduce = false, startDocked = false } = {}) {
  const controls = new Map();
  const animations = [];
  const commands = [];
  const callbacks = {};
  let subscribed;
  const subscription = new Promise((resolve) => { subscribed = resolve; });
  const mockNode = () => ({
    events: {},
    children: [],
    addEventListener(type, handler) { this.events[type] = handler; },
    setAttribute() {},
    append(child) { this.children.push(child); child.parent = this; },
    remove() { this.parent.children = this.parent.children.filter((child) => child !== this); },
    animate(keyframes) { const animation = { keyframes }; animations.push(animation); return animation; },
  });
  const element = (id) => {
    if (!controls.has(id)) controls.set(id, mockNode());
    return controls.get(id);
  };
  const context = vm.createContext({
    document: { getElementById: element, createElement: mockNode },
    window: {
      matchMedia: () => ({ matches: reduce }),
      setInterval: () => 1,
      clearInterval() {},
      __TAURI__: {
        core: { invoke: async (command, args) => {
          commands.push({ command, args: args && { ...args } });
          return command === "get_lyric_dock_state" && startDocked ? state : undefined;
        } },
        event: { listen: (event, handler) => {
          callbacks[event] = handler;
          return subscription;
        } },
      },
    },
  });
  vm.runInContext(script, context);
  return { element, animations, commands, subscribed, run: (body) => vm.runInContext(body, context),
    modeChanged: (payload) => callbacks["lyric-dock-mode"]({ payload }) };
}

test("only a new lyric animates, moving in from the left and out to the right", () => {
  const ui = loadDock();
  ui.run('showLine({ song_idx: 0, line_idx: 1, text: "One" })');
  ui.run('showLine({ song_idx: 0, line_idx: 1, text: "One" })');
  assert.equal(ui.animations.length, 0);
  ui.run('showLine({ song_idx: 0, line_idx: 2, text: "Two" })');
  assert.match(ui.animations[0].keyframes[1].transform, /22px/);
  assert.match(ui.animations[1].keyframes[0].transform, /-22px/);
  ui.animations[0].onfinish();
  assert.deepEqual(ui.element("dockLyrics").children.map((line) => line.textContent), ["Two"]);
});

test("reduced motion swaps text immediately and controls switch edge or restore the floater", async () => {
  const ui = loadDock({ reduce: true, startDocked: true });
  ui.run('showLine({ song_idx: 0, line_idx: 1, text: "One" })');
  ui.run('showLine({ song_idx: 0, line_idx: 2, text: "Two" })');
  assert.equal(ui.animations.length, 0);
  assert.deepEqual(ui.element("dockLyrics").children.map((line) => line.textContent), ["Two"]);

  await ui.run("refresh()");
  assert.equal(ui.element("dockPlay").title, "暂停");
  await ui.element("dockEdge").events.click();
  await ui.element("dockExpand").events.click();
  assert.deepEqual(ui.commands.filter(({ command }) => command === "set_lyric_dock").map(({ args }) => args),
    [{ edge: "bottom" }, { edge: null }]);
  ui.modeChanged(null);
  assert.equal(ui.element("dockPlay").disabled, true);
});

test("a saved dock mode loads the current lyric after the event listener starts", async () => {
  const ui = loadDock({ startDocked: true });
  assert.deepEqual(ui.commands, []);
  ui.subscribed();
  await new Promise(setImmediate);
  assert.deepEqual(ui.element("dockLyrics").children.map((line) => line.textContent), [state.text]);
  assert.equal(ui.element("dockPlay").disabled, false);
});
