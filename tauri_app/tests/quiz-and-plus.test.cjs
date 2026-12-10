const assert = require("node:assert/strict");
const fs = require("node:fs");
const path = require("node:path");
const { test } = require("node:test");
const vm = require("node:vm");

const dist = path.join(__dirname, "../dist");
const script = fs.readFileSync(path.join(dist, "lyrics.js"), "utf8");
const placementScript = fs.readFileSync(path.join(dist, "placement.js"), "utf8");

function loadQuizUi(customInvoke = () => new Promise(() => {})) {
  const invoke = (cmd, args) => {
    if (cmd === "get_songs") return Promise.resolve([]);
    if (cmd === "get_state") return Promise.resolve({ song_idx: null, active_line_idx: 0, pos_ms: 0, len_ms: 1, is_playing: false });
    if (cmd === "get_settings") return Promise.resolve({ ai_mode: "off", quiz_enabled: true });
    if (cmd === "get_level_advice") return Promise.resolve({});
    if (cmd === "singo_capability") return Promise.resolve("off");
    if (cmd === "get_env_status") return customInvoke(cmd, args);
    return customInvoke(cmd, args);
  };
  const nodes = new Map();
  const makeNode = () => {
    const classes = new Set();
    return {
      value: "",
      textContent: "",
      hidden: true,
      disabled: false,
      dataset: {},
      style: {},
      children: [],
      validity: { valid: true },
      get childElementCount() { return this.children.length; },
      appendChild(child) { this.children.push(child); },
      replaceChildren(...children) { this.children = children; },
      events: {},
      classList: {
        add(c) { classes.add(c); },
        remove(c) { classes.delete(c); },
        toggle(c, force) {
          if (force === undefined) {
            if (classes.has(c)) classes.delete(c); else classes.add(c);
          } else if (force) classes.add(c); else classes.delete(c);
        },
        contains(c) { return classes.has(c); },
      },
      setAttribute() {},
      focus() {},
      scrollIntoView() {},
      addEventListener(type, handler) { this.events[type] = handler; },
      querySelectorAll() { return []; },
      set innerHTML(value) { if (!value) this.children.length = 0; },
    };
  };
  const element = (id) => {
    if (!nodes.has(id)) nodes.set(id, makeNode());
    return nodes.get(id);
  };
  const context = {
    setTimeout,
    clearTimeout,
    document: {
      getElementById: element,
      querySelector: element,
      querySelectorAll: () => [],
      createElement: () => makeNode(),
      createTextNode: (text) => ({ nodeType: 3, textContent: text }),
      documentElement: { style: { setProperty() {} } },
    },
    localStorage: { getItem: () => null, setItem() {} },
    setInterval() {},
    window: {
      addEventListener() {},
      __TAURI__: {
        core: { invoke },
        event: { listen() {} },
        window: { getCurrentWindow: () => ({}) },
      },
    },
  };
  vm.createContext(context);
  vm.runInContext(placementScript, context);
  vm.runInContext(script, context);
  return { element, run: (code) => vm.runInContext(code, context) };
}

test("cloze quiz renders masked lyric, plays snippet, and submits answer", async () => {
  const calls = [];
  const { element, run } = loadQuizUi(async (cmd, args) => {
    calls.push({ cmd, args });
    if (cmd === "show_quiz_window") return true;
    return null;
  });
  run(`state.is_playing = false; showQuiz(${JSON.stringify({
    kind: "cloze",
    word: "settled",
    song: "Someone Like You",
    cloze_sentence: "I heard that you're ______ down",
    cloze_translation: "安定下来",
    options: ["settled", "wander", "glimpse", "settle"],
    correct_idx: 0,
    snippet_song_idx: 0,
    snippet_start_ms: 9750,
    snippet_end_ms: 14500,
  })})`);

  assert.equal(element("quizModeBadge").textContent, "🎧 原唱填词");
  assert.equal(element("btnQuizAudio").hidden, false);
  assert.equal(calls.some((c) => c.cmd === "play_quiz_snippet" && c.args.songIdx === 0), true);
  element("quizOptions").children[0].events.click();
  await new Promise(setImmediate);
  assert.equal(calls.some((c) => c.cmd === "answer_quiz" && c.args.choice === 0), true);
  assert.match(element("quizFeedback").textContent, /填对了/);
});

test("match quiz pairs all three words and reports per-word accuracy", async () => {
  const matchSubmissions = [];
  const { element, run } = loadQuizUi(async (cmd, args) => {
    if (cmd === "show_quiz_window") return true;
    if (cmd === "complete_match_quiz") matchSubmissions.push(args.results);
    return null;
  });
  run(`showQuiz(${JSON.stringify({
    kind: "match",
    pairs: [
      { word: "settled", zh: "安定", lemma: "settled" },
      { word: "wander", zh: "漫步", lemma: "wander" },
      { word: "glimpse", zh: "瞥见", lemma: "glimpse" },
    ],
  })})`);

  assert.equal(element("quizModeBadge").textContent, "⚡ 三词配对");
  const grid = element("quizOptions").children[0];
  const leftCards = grid.children[0].children;
  const rightCards = grid.children[1].children;
  for (const lc of leftCards) {
    const matchTarget = lc.textContent === "settled" ? "安定" : lc.textContent === "wander" ? "漫步" : "瞥见";
    const rc = rightCards.find((card) => card.textContent === matchTarget);
    lc.events.click();
    rc.events.click();
  }
  await new Promise(setImmediate);
  assert.equal(matchSubmissions.length, 1);
  assert.equal(matchSubmissions[0].length, 3);
  assert.match(element("quizFeedback").textContent, /全部配对成功/);
});

test("plus pack status reflects backend state cleanly", async () => {
  const { element, run } = loadQuizUi(async (cmd) => {
    if (cmd === "get_env_status") {
      return { version: "0.2.0", python_ok: true, spacy_ok: false, plus_pack_installed: false };
    }
    return {};
  });
  await run("refreshEnvStatusSummary()");
  assert.match(element("plusPackStatus").textContent, /开源纯净版/);
  assert.match(element("envStatusText").textContent, /Plus 扩展包: 未安装/);
});

test("openrouter one-click auth populates key, model, and switches to api mode", async () => {
  const saves = [];
  const { element } = loadQuizUi(async (cmd, args) => {
    if (cmd === "start_openrouter_oauth") {
      return {
        api_key: "sk-or-v1-test-oauth-key",
        base_url: "https://openrouter.ai/api/v1/chat/completions",
        models: ["google/gemini-2.0-flash-exp:free", "openai/gpt-4o-mini"],
        selected_model: "google/gemini-2.0-flash-exp:free",
        provider_name: "OpenRouter",
      };
    }
    if (cmd === "save_settings") { saves.push(args); return args; }
    return null;
  });
  await new Promise(setImmediate);
  await element("btnOpenRouterAuth").events.click();
  assert.equal(element("apiKey").value, "sk-or-v1-test-oauth-key");
  assert.equal(element("apiModel").value, "google/gemini-2.0-flash-exp:free");
  assert.equal(saves.at(-1)?.aiMode, "api");
  assert.match(element("apiQuickGuide").textContent, /已一键连接 OpenRouter/);
});

test("gemini key guide opens AI Studio and discovers pasted key", async () => {
  const openedUrls = [];
  const discovered = [];
  const { element } = loadQuizUi(async (cmd, args) => {
    if (cmd === "open_external_url") { openedUrls.push(args.url); return null; }
    if (cmd === "discover_api_models") {
      discovered.push(args.apiKey);
      return {
        base_url: "https://generativelanguage.googleapis.com/v1beta/openai/chat/completions",
        models: ["gemini-2.5-flash"],
        selected_model: "gemini-2.5-flash",
        provider_name: "Google Gemini",
      };
    }
    if (cmd === "save_settings") return args;
    return null;
  });
  await element("btnGeminiKeyGuide").events.click();
  assert.equal(openedUrls[0], "https://aistudio.google.com/app/apikey");
  assert.match(element("apiQuickGuide").textContent, /Google AI Studio/);
  element("apiKey").value = "AIzaSyTestExampleKey1234567890";
  await element("apiKey").events.change();
  assert.equal(discovered[0], "AIzaSyTestExampleKey1234567890");
  assert.equal(element("apiModel").value, "gemini-2.5-flash");
});
