import assert from "node:assert/strict";
import test from "node:test";
import { zipSync, strToU8 } from "fflate";
import { conversations } from "../workers/deepseek-export.js";

const limits = { max_sessions: 2, max_exchanges: 512, max_title_bytes: 80, max_conversation_bytes: 16 << 20 };
const at = "2026-07-31T01:23:45.123456789Z";
const row = id => ({ id, inserted_at: at, updated_at: at });
function message(id, parent_id, role, value, extra) {
  const type = role === "USER" ? "REQUEST" : "RESPONSE";
  return { id, parent_id, role, status: "FINISHED", inserted_at: at, fragments: [{ type, content: value }], ...extra };
}
const ask = (i, parent, q, props) => message(i, parent, "USER", q, props);
const answer = (i, parent, a, props) => message(i, parent, "ASSISTANT", a, props);
const chat = (id, messages = [ask(1, null, id)]) => ({ id, title: null, inserted_at: at, messages });

function zip(index, data, extra = {}, level = 6) {
  const files = { "manifest.json": { export_format_version: 3 }, "chat_session_index.json": index, ...extra };
  for (const item of data) files["chat_sessions/" + item.id + ".json"] = item;
  return zipSync(Object.fromEntries(Object.entries(files).map(([path, value]) =>
    [path, value instanceof Uint8Array ? value : strToU8(JSON.stringify(value))])), { level });
}
function open(bytes, overrides = {}) {
  return conversations({ file: new Blob([bytes]), workspace_id: "chosen", limits: { ...limits, ...overrides } });
}
const body = async step => JSON.parse(await step.value.body.text());

test("only current ancestry, selected text and sanitized file names reach the Host", async () => {
  const item = chat("x", [
    ask(1, null, "", { fragments: [
      { type: "FILE", files: [{ file_name: "C:\\Secret\\photo\u0000.png", file_size: 9, export_path: "ignore" }] },
      { type: "REQUEST", content: "query" }, { type: "FUTURE_FIELD", value: "private" },
    ] }),
    answer(2, 1, "unused", { inserted_at: "2020-02-20", fragments: [
      { type: "THINK", content: "thought" }, { type: "RESPONSE", content: "answer" },
      { type: "TOOL_OPEN", status: "WIP", url: "private" },
      { type: "READ_LINK", results: [{ url: "https://example.test", title: "source" }] },
    ] }),
    answer(3, 1, "discarded"),
  ]);
  item.current_message_id = 2;
  item.title = "\n\t" + "查".repeat(30);
  const source = zip([row("x")], [item], { "user.json": "PRIVATE", "chat_sessions/x_files/photo.png": "unused" });
  const run = open(source);
  const first = await run.next();
  assert.equal(first.value.body.type, "application/json");
  const normalized = await body(first);
  assert.deepEqual(normalized, {
    workspace_id: "chosen", title: "查".repeat(26), created_at_ms: Date.parse(at),
    exchanges: [{
      asked_at_ms: Date.parse(at), ended_at_ms: Date.parse(at), question: "📎 photo.png (9 B)\nquery",
      reply: { kind: "answer", text: "answer\nsource https://example.test", reasoning: "thought" },
    }],
  });
  assert.deepEqual(await run.next(1), { done: true, value: { total: 1, skipped: 0 } });
});

test("missing cursor uses the highest ID and keeps omission reasons out of completed answers", async () => {
  const item = chat("x", [
    answer(1, null, "orphan"), ask(2, 1, "withdrawn"), answer(3, 2, "private", { status: "CONTENT_FILTER" }),
    ask(4, 3, "A"), answer(5, 4, "private", { status: "WIP" }),
    ask(6, 5, "B"), answer(7, 6, "", { fragments: [{ type: "TEMPLATE_RESPONSE", content: "private" }] }),
    ask(8, 7, "C"), answer(9, 8, ""), ask(10, 9, "D"),
  ].reverse());
  item.current_message_id = 404;
  const { exchanges } = await body(await open(zip([row("x")], [item], {}, 0)).next());
  assert.deepEqual(exchanges.map(e => [e.question, e.reply]), [
    ["A", { kind: "unfinished" }], ["B", { kind: "template" }],
    ["C", { kind: "empty" }], ["D", { kind: "missing" }],
  ]);
});

test("restore rank order, deduplicate and refill after missing or broken items", async () => {
  const index = ["z", "b", "d", "a", "e", "c", "e", "f", "g"].map(row);
  index[0].updated_at = "2026-12-01";
  const run = open(zip(index, [
    chat("g"), chat("b", [ask(1, 1, "cycle")]), chat("c", [ask(1, 7, "parent")]),
    chat("d", [ask(1, null, ""), ask(1, null, "duplicate")]), chat("e"), chat("f"), chat("z"),
  ]));
  assert.equal((await body(await run.next())).exchanges[0].question, "z");
  const next = await run.next(1);
  assert.equal(next.value.skipped, 4);
  assert.equal((await body(next)).exchanges[0].question, "e");
  assert.deepEqual(await run.next(2), { done: true, value: { total: 2, skipped: 4 } });
});

test("reject unreadable metadata, unsupported versions and duplicate archive paths before handing out rows", async () => {
  const good = zip([row("x")], [chat("x")], { "test1": 1, "test2": 2 });
  const bytes = Buffer.from(good);
  bytes.write("test1", bytes.lastIndexOf("test2"));
  for (const input of [
    bytes, Uint8Array.of(1), zip([], []), zip([row("x")], [chat("x")], { "manifest.json": { export_format_version: 2 } }),
    zip([{ ...row("x"), updated_at: "" }], [chat("x")]),
  ]) await assert.rejects(open(input).next());
});

test("stored and compressed entries obey actual length, exchange and serialized byte limits", async () => {
  for (const level of [0, 6]) {
    const bytes = Buffer.from(zip([row("x")], [chat("x")], {}, level));
    const field = bytes.lastIndexOf("chat_sessions/x.json") - 46 + 24;
    for (const size of [1, 1024, 256 * 1024 * 1024 + 1]) {
      bytes.writeUInt32LE(size, field);
      if (!level) await assert.rejects(open(bytes).next(), /compressed size mismatch/);
      else assert.deepEqual(await open(bytes).next(), { done: true, value: { total: 1, skipped: 1 } });
    }
  }
  const bytes = zip([row("x")], [chat("x", [ask(1, null, "问"), ask(2, 1, "问")])]);
  for (const cap of [{ max_exchanges: 1 }, { max_conversation_bytes: 100 }]) {
    assert.equal((await open(bytes, cap).next()).value.skipped, 1);
  }
});
