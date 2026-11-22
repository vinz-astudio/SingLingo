const assert = require("node:assert/strict");
const fs = require("node:fs");
const path = require("node:path");
const { test } = require("node:test");
const vm = require("node:vm");

const dist = path.join(__dirname, "../dist");
const script = fs.readFileSync(path.join(dist, "lyrics.js"), "utf8");
const placementScript = fs.readFileSync(path.join(dist, "placement.js"), "utf8");
const html = fs.readFileSync(path.join(dist, "lyrics.html"), "utf8");

function loadUi(invoke = () => new Promise(() => {}), storage = new Map()) {
  const nodes = new Map();
  const element = (id) => {
    if (!nodes.has(id)) {
      nodes.set(id, {
        value: "", textContent: "", hidden: true,
        dataset: {}, style: {}, children: [],
        validity: { valid: true },
        get childElementCount() { return this.children.length; },
        appendChild(child) { this.children.push(child); },
        replaceChildren(...children) { this.children = children; },
        showModal() { this.open = true; },
        close() { this.open = false; },
        events: {},
        classList: { toggle() {} },
        setAttribute() {},
        focus() {},
        scrollIntoView() {},
        addEventListener(type, handler) { this.events[type] = handler; },
        querySelectorAll() { return []; },
        set innerHTML(value) { if (!value) this.children.length = 0; },
      });
    }
    return nodes.get(id);
  };
  const context = {
    document: { getElementById: element, querySelector: element, querySelectorAll: () => [],
      createElement: () => element(Symbol()) },
    localStorage: {
      getItem: (key) => storage.get(key) ?? null,
      setItem: (key, value) => storage.set(key, value),
    },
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

test("lyrics preferences survive a fresh webview and fall back for invalid stored values", () => {
  const storage = new Map();
  const initial = loadUi(undefined, storage);
  initial.run('lyricMode = "line"');
  initial.element("levelFilter").value = "B2";
  initial.element("studyTool").value = "lookup";
  initial.element("studyTool").events.change();
  const reopened = loadUi(undefined, storage);
  assert.equal(reopened.run("lyricMode"), "line");
  assert.equal(reopened.element("levelFilter").value, "B2");
  assert.equal(reopened.element("studyTool").value, "lookup");
  assert.equal(reopened.element("studyToolInput").placeholder, "英文单词或短语");
  storage.set("singlingo.lyrics.preferences.v1", '{"mode":"invalid","level":"X1","tool":5}');
  const fallback = loadUi(undefined, storage);
  assert.equal(fallback.run("lyricMode"), "auto");
  assert.equal(fallback.element("levelFilter").value, "ALL");
  assert.equal(fallback.element("studyTool").value, "search");
});

test("lyric timing adjustments target only the current timed track", async () => {
  const calls = [];
  const { element, run } = loadUi((command, args) => {
    if (command !== "adjust_lyric_timing") return new Promise(() => {});
    calls.push({ ...args });
    return Promise.reject(new Error("simulated save failure"));
  });
  run(`songs = [{ id: "track" }];
    state = { song_idx: 0, len_ms: 180_000, lyrics_timed: false };
    updateLyricTimingControls(state, songs[0]);`);
  const later = element("lyricTimingLater");
  assert.equal(later.disabled, true);
  await later.events.click();
  assert.deepEqual(calls, []);
  run(`state.lyrics_timed = true;
    state.lyric_offset_ms = 250;
    state.lyric_duration_difference_s = 12;
    updateLyricTimingControls(state, songs[0]);`);
  assert.match(element("lyricTimingHint").textContent, /延后 0\.25 秒.*相差约 12 秒/);
  await later.events.click();
  assert.deepEqual(calls, [{ songId: "track", stepMs: 250 }]);
  assert.match(element("lyricTimingStatus").textContent, /未能保存/);
});

test("placement adapts and estimates from band evidence, with no repeated exercises", () => {
  const { run } = loadUi();
  const measure = (pattern) => JSON.parse(run(`JSON.stringify((() => {
    const check = new PlacementCheck(() => 0.4);
    const pattern = ${JSON.stringify(pattern)};
    const bands = [];
    const seen = new Set();
    while (check.question) {
      const mark = pattern[bands.length % pattern.length];
      bands.push(placementBands[check.band]);
      seen.add(check.question.passage);
      check.answer(mark === "?" ? null : check.question.options.find(
        (choice) => choice.correct === (mark === "+")));
    }
    return { bands, unique: seen.size, ...check.result() };
  })())`));
  const high = measure("+");
  assert.deepEqual(high.bands.slice(0, 7), ["B1", "B1", "B2", "B2", "C1", "C1", "C2"]);
  assert.equal(high.level, "C2");
  assert.equal(high.unique, 12);
  const low = measure("-");
  assert.deepEqual(low.bands.slice(0, 5), ["B1", "B1", "A2", "A2", "A1"]);
  assert.equal(low.level, "A1");
  assert.equal(low.unique, 12);
  assert.equal(measure("?").level, null);
  const mixed = measure("+++-+-+-++--");
  assert.equal(mixed.level, "B1");
  assert.equal(mixed.near, "B2");
  assert.equal(run(`new PlacementCheck(() => 0.1).question.passage
    === new PlacementCheck(() => 0.9).question.passage`), false);
});

test("placement can be skipped or retried and writes only after explicit adoption", async () => {
  const writes = [];
  const { element, run } = loadUi(async (command, args) => {
    if (command === "get_level_advice") return {};
    if (command !== "save_placement_level") return new Promise(() => {});
    writes.push(args.level);
    if (writes.length === 1) throw new Error("settings unavailable");
  });
  const click = (id) => element(id).events.click();
  assert.match(html, /<script src="placement.js"><\/script>\s*<script src="lyrics.js">/);
  click("startPlacement");
  click("skipPlacementQuestion");
  assert.match(element("placementProgress").textContent, /第 2/);
  click("closePlacement");
  assert.equal(element("placementDialog").open, false);
  click("startOnboardPlacement");
  assert.match(element("placementProgress").textContent, /第 1/);
  for (let i = 0; i < 12; i++) click("skipPlacementQuestion");
  assert.equal(element("acceptPlacement").hidden, true);
  await click("acceptPlacement");
  assert.deepEqual(writes, []);
  click("retryPlacement");
  for (let i = 0; i < 12; i++) {
    const correct = run("placement.question.options.findIndex((choice) => choice.correct)");
    element("placementOptions").children[correct].events.click();
  }
  assert.match(element("placementSummary").textContent, /建议从 C2 开始/);
  assert.deepEqual(writes, []);
  await click("acceptPlacement");
  assert.match(element("placementSaveStatus").textContent, /未能保存/);
  assert.equal(element("studyLevel").value, "");
  await click("acceptPlacement");
  assert.deepEqual(writes, ["C2", "C2"]);
  assert.equal(element("studyLevel").value, "C2");
  assert.equal(element("obLevel").value, "C2");
  assert.equal(element("placementDialog").open, false);
});

test("free text begins hidden and is unlocked only with verified conversation capability", () => {
  assert.match(html, /id="conversationInput"[^>]* hidden>/);
  assert.doesNotMatch(html, /value="(?:basic|essential|always)"/);
  const { element, run } = loadUi();
  for (const mode of ["off", "checking", "guided", "missing", "failed", "conversation"]) {
    run(`showAiStatus(${JSON.stringify(mode)})`);
    assert.equal(element("conversationInput").hidden, mode !== "conversation");
    assert.equal(element("studyToolForm").hidden, mode === "conversation");
    assert.match(element("lyricExplain").textContent, /当前句/);
    assert.equal(element("tabChat").textContent, mode === "conversation" ? "对话" : "伴学");
  }
  element("chatInput").value = "Unsent draft";
  run('showAiStatus("failed")');
  assert.equal(element("chatInput").value, "");
  assert.equal(element("retryAi").hidden, false);
  assert.match(element("aiStatus").textContent, /轻量伴学/);
});

test("candidate and confirmation actions follow the reply in their own section", () => {
  const { run } = loadUi();
  const { message, body } = run(`appendMsg("第一段\\n\\n第二段", false, ["Artist - Song"])`);
  assert.equal(message.children[0], body);
  assert.equal(body.textContent, "第一段\n\n第二段");
  assert.equal(message.children[1].className, "chip-row reply-actions");
  assert.equal(message.children[1].children[0].textContent, "入库 Artist - Song");
  const confirm = run(`const reply = appendMsg("请确认歌曲。", false);
    addReplyActions(reply.message, [], 1);
    reply.message`);
  assert.equal(confirm.children[1].className, "chip-row reply-actions");
  assert.equal(confirm.children[1].children[0].textContent, "确认入库");
  const search = run(`appendMsg("查找歌曲。", false, ["Artist"]).message`);
  assert.equal(search.children[1].children[0].textContent, "搜歌 Artist");
});

test("configured API offers only the explicit single-line action", () => {
  const { element, run } = loadUi();
  run('currentAiMode = "api"; showAiStatus("guided")');
  assert.equal(element("conversationInput").hidden, true);
  assert.equal(element("lyricExplain").textContent, "用 API 讲解当前句");
  assert.match(element("aiStatus").textContent, /首次讲解时连接/);
});

test("the lyrics button displays a pending explanation inline for the captured line", async () => {
  const calls = [];
  const { element, run } = loadUi(async (command, args) => {
    if (command === "singo_capability") return "conversation";
    if (command !== "explain_current_lyric") return new Promise(() => {});
    calls.push({ ...args });
    return { reply: "整句意思、词语与搭配、句子结构" };
  });
  assert.match(html, /id="lyricExplain"[^>]* disabled>/);
  run(`currentAiMode = "advanced"; showAiStatus("conversation");
      songs = [{ id: "song-123", analysis: { lines: [{ raw_text: "First line" }, { raw_text: "Second line" }] } }];
      state.active_line_idx = 1; updateLyricHelpActions();`);
  const button = element("lyricExplain");
  assert.equal(button.disabled, false);
  const request = button.events.click();
  assert.equal(element("lyricDetail").hidden, false);
  assert.match(element("lyricDetailText").textContent, /Second line.*正在讲解/s);
  run("state.active_line_idx = 0");
  await request;
  assert.deepEqual(calls, [{ songId: "song-123", lineIdx: 1, aiMode: "advanced" }]);
  assert.equal(run("activeTab"), "lyrics");
  assert.match(element("lyricDetailText").textContent, /整句意思/);
});

test("the highlighted line opens notes and vocabulary evidence stays local", async () => {
  const calls = [];
  const { element, run } = loadUi(async (command, args) => {
    if (command !== "explain_current_lyric") return new Promise(() => {});
    calls.push({ ...args });
    return { reply: "当前句本地笔记" };
  });
  run(`currentAiMode = "api"; showAiStatus("guided");
    songs = [{ id: "song-id", title: "Example", analysis: {
      vocabulary: { level: "B1", explanation: "B1 或以下 4/5，标出 B2" },
      lines: [{ raw_text: "While you were away.", tokens: [
        { text: "away", type: "word", cefr: "B2", vocabulary_focus: true },
        { text: ".", type: "punct" },
      ] }],
    } }];
    renderSongLyrics(songs[0]); updateLyricHelpActions();`);
  const row = element("articleScroll").children[0];
  assert.equal(row.children[0].className, "tok hi");
  assert.equal(row.children[1].className, "punct");
  await row.events.click();
  assert.deepEqual(calls, [{ songId: "song-id", lineIdx: 0, aiMode: null }]);
  assert.equal(element("lyricDetailText").textContent, "当前句本地笔记");
  element("lyricVocabulary").events.click();
  assert.match(element("lyricDetailText").textContent, /B1 或以下 4\/5/);
  assert.equal(calls.length, 1);
});

test("playback updates keep word hit targets stable for the same lyric", () => {
  const { element, run } = loadUi();
  run(`lyricMode = "line";
    songs = [{ id: "song-id", title: "Example",
      analysis: { lines: [{ raw_text: "A word", tokens: [{ text: "word", type: "word" }] }] } }];
    applyState({ ...state, pos_ms: 100 });`);
  const word = element("focusTokens").children[0];
  assert.ok(word.events.mouseenter);
  run("applyState({ ...state, pos_ms: 220 });");
  assert.equal(element("focusTokens").children[0], word);
});

test("level advice only saves after the learner explicitly accepts it", async () => {
  const saves = [];
  const { element, run } = loadUi(async (command, args) => {
    if (command === "get_level_advice") return { ielts: { level: "B2", reason: "参考建议" } };
    if (command === "singo_capability") return "off";
    if (command === "save_settings") { saves.push(args); return {}; }
    return new Promise(() => {});
  });
  element("studyLevel").value = "B1";
  element("studyIelts").value = "6.5";
  await run("refreshLevelAdvice()");
  assert.equal(element("studyLevel").value, "B1");
  assert.equal(element("ieltsAdvice").hidden, false);
  assert.equal(saves.length, 0);
  await element("applyIeltsAdvice").events.click();
  assert.equal(saves[0].studyLevel, "B2");
  assert.equal(saves[0].studyIelts, "6.5");
});
