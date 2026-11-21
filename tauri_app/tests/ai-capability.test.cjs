const assert = require("node:assert/strict");
const fs = require("node:fs");
const path = require("node:path");
const { test } = require("node:test");
const vm = require("node:vm");

const dist = path.join(__dirname, "../dist");
const script = fs.readFileSync(path.join(dist, "lyrics.js"), "utf8");
const html = fs.readFileSync(path.join(dist, "lyrics.html"), "utf8");

function loadUi() {
  const nodes = new Map();
  const element = (id) => {
    if (!nodes.has(id)) {
      nodes.set(id, {
        value: "", textContent: "", hidden: true,
        dataset: {}, style: {}, children: [],
        get childElementCount() { return this.children.length; },
        appendChild(child) { this.children.push(child); },
        addEventListener() {},
        querySelectorAll() { return []; },
      });
    }
    return nodes.get(id);
  };
  const context = {
    document: { getElementById: element, querySelector: element, querySelectorAll: () => [],
      createElement: () => element(Symbol()) },
    localStorage: { getItem: () => null },
    setInterval() {},
    window: {
      addEventListener() {},
      __TAURI__: {
        core: { invoke: () => new Promise(() => {}) },
        event: { listen() {} },
        window: { getCurrentWindow: () => ({}) },
      },
    },
  };
  vm.createContext(context);
  vm.runInContext(script, context);
  return { element, run: (code) => vm.runInContext(code, context) };
}

test("free text begins hidden and is unlocked only with verified conversation capability", () => {
  assert.match(html, /id="conversationInput"[^>]* hidden>/);
  assert.doesNotMatch(html, /value="(?:basic|essential|always)"/);
  const { element, run } = loadUi();
  for (const mode of ["off", "checking", "guided", "missing", "failed", "conversation"]) {
    run(`showAiStatus(${JSON.stringify(mode)})`);
    assert.equal(element("conversationInput").hidden, mode !== "conversation");
    assert.equal(element("studyToolForm").hidden, mode === "conversation");
    assert.equal(element("guidedAi").hidden, !["guided", "conversation"].includes(mode));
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
  assert.equal(element("guidedAi").hidden, false);
  assert.equal(element("guidedAi").textContent, "用 API 讲这句");
  assert.match(element("aiStatus").textContent, /首次讲解时连接/);
});
