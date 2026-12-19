import { mockUpload } from "./upload-fixture.mjs";
import assert from "node:assert/strict";
import test from "node:test";
import { publishFileAttachment } from "../src/kernel/streaming-upload.ts";

const id = "a".repeat(64);
const identity = {hostEpoch:"a".repeat(32), deviceId:"b".repeat(32)};

test("the composer streams empty files and uses portable UTF-8 leaf names", async t => {
  let posted;
  mockUpload(t, async (_url, init) => {
    assert.equal(init.headers["x-rsi-expected-device"], identity.deviceId);
    assert.equal(init.headers["x-rsi-host-epoch"], identity.hostEpoch);
    const name = decodeURIComponent(init.headers["x-rsi-upload-name"]);
    posted = init.body;
    return Response.json({id, name, bytes: posted.size});
  });
  for (const [name, expected] of [
    ["empty.txt", "empty.txt"], ["a/b\\CON.txt", "_CON.txt"], ["LPT².log", "_LPT².log"],
    ['bad:?*.txt. ', "bad___.txt"], ["..", "attachment.bin"],
    ["a".repeat(253) + "üaaaa", "a".repeat(253) + "ü"],
    ["界".repeat(90), "界".repeat(85)], ["x".repeat(254) + "🔵", "x".repeat(254)],
    ["x".repeat(254) + ".界", "x".repeat(254)],
    ["CON" + " ".repeat(252) + "x", "_CON"], ["CON." + "a".repeat(251), "_CON." + "a".repeat(250)],
  ]) {
    const file = new File([], name);
    assert.deepEqual(await publishFileAttachment(file, identity), {id, name: expected, bytes: 0});
    assert.equal(posted, file);
  }
});

test("a publication receipt must identify the file the composer sent", async t => {
  let receipt;
  mockUpload(t, async () => Response.json(receipt));
  const file = new File(["x"], "x.txt");
  for (receipt of [null, {}, {id, name:"x.txt"}, {id, name:"x.txt", bytes:0},
    {id:"wrong", name:"x.txt", bytes:1}, {id, name:"other.txt", bytes:1}]) {
    await assert.rejects(publishFileAttachment(file, identity), /Invalid FileRef/);
  }
});
