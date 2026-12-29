import assert from "node:assert/strict";
import test from "node:test";
import {inlineMentions, pathMentions} from "../src/features/composer/mentions.ts";

test("sent path references preserve quoted spelling, line selectors and punctuation", () => {
  const input = 'mail@host (@src/a.ts#L9), @"notes/file one.md"#L12-L14！ @docs/。 @Makefile @src/a.ts#L9 $demo';
  const found = [...pathMentions(input)];
  assert.deepEqual(found.map(m => input.slice(m.start,m.end)), [
    '@src/a.ts#L9','@"notes/file one.md"#L12-L14','@docs/','@Makefile','@src/a.ts#L9',
  ]);
  assert.deepEqual([...inlineMentions(input)].map(m => m.label), [
    '@src/a.ts#L9','@notes/file one.md#L12-L14','@docs/','@src/a.ts#L9','$demo',
  ]);
  assert.deepEqual([...pathMentions('x@y.org @"" @"unfinished @ $skill')], []);
});

test("a skill chip covers the entire Host name or leaves it as text", () => {
  const longest = "$" + "a".repeat(62) + ".x";
  const text = `请用 ($docs.cli), $docs.cli。 ${longest} ${longest}.extra $build.`;
  const tokens = [...inlineMentions(text)];
  assert.deepEqual(tokens.map(t => t.label), ["$docs.cli", "$docs.cli", longest, "$build."]);
  for (const token of tokens) assert.equal(text.slice(token.start, token.end), token.label);
  assert.deepEqual([...pathMentions(text)], []);
});

import { createUserPathRuns } from "../src/features/conversation/path-presence.ts";
import { fileLocation, workspaceLink, workspaceRelative } from "../src/features/files/file-path.ts";

test("source locations use one-based lines within the active workspace", () => {
  assert.deepEqual(fileLocation("file 1%20.ts#L37-L42"), {path:"file 1%20.ts",line:37});
  assert.deepEqual(workspaceLink("/work/file%201.ts#L9", "/work"), {path:"file 1.ts",line:9});
  assert.deepEqual(workspaceLink("./lib/file.ts:33:6"), {path:"lib/file.ts",line:33});
  assert.equal(workspaceLink("/worker/show.ts#L1", "/work"), undefined);
  assert.equal(workspaceRelative("C:\\work\\src\\a.ts","C:\\work"),"src/a.ts");
  assert.equal(workspaceLink("../etc/passwd#L8"), undefined);
});

function pathFixture(reply) {
  const calls = [];
  const lifetime = new AbortController();
  const mux = { async call(url,{target,input},signal) {
    assert(url.endsWith("/files/presence/1/read"));
    assert.equal(signal,lifetime.signal);
    assert.equal(target,"my-session");
    const names = input.map(path => Buffer.from(path, "hex").toString());
    calls.push(names);
    return {body:await reply(names)};
  }};
  const {run} = createUserPathRuns({mux,signal:lifetime.signal,targetSessionId:"my-session"}, {root:"/work"});
  function render(text, attached = true, offset = 0, source = text) {
    const host = {ownerDocument:{ createTextNode:data => ({isConnected:attached,data}) },append() {}};
    run(host, "text", text, offset, source);
  }
  return {calls, render, lifetime};
}
const idle = () => new Promise(resolve => setImmediate(resolve));

test("presence batches only mounted, unmasked names and coalesces repeated lookups", async () => {
  const {render,calls} = pathFixture(names => names.map(name => name === "retry" ? "unavailable" : "absent"));
  render("plain user text with mail@example.com @@ -1 +1 @@");
  render("@unmounted", false);
  const credential = "ghp_" + "x".repeat(36);
  render("@private/", true, 0, "@private/" + credential);
  render("@suffix", true, credential.length, credential + "@suffix");
  render("@../outside @/other/test @bad//name");
  await idle();
  assert.deepEqual(calls, []);
  render('@file.ts#L7 @/work/file.ts#L90 @retry');
  render('@"file.ts" @retry');
  await idle();
  render("@file.ts @retry");
  await idle();
  assert.deepEqual(calls, [["file.ts", "retry"],["retry"]]);
});

test("one pending observation is reused until detach or session cancellation", async () => {
  const {promise,resolve} = Promise.withResolvers();
  const {render,calls,lifetime} = pathFixture(() => promise);
  render("@file.ts");
  await idle();
  render("@file.ts");
  await idle();
  lifetime.abort();
  resolve(["file"]);
  await idle();
  assert.deepEqual(calls,[["file.ts"]]);
});

test("large batches split on wire limits without dropping valid names", async () => {
  const {render,calls} = pathFixture(names => names.map(() => "absent"));
  render(Array.from({length:257},(_,index) => "@" + index).join(" "));
  render("@" + "表".repeat(3000) + " @" + "é".repeat(5000));
  await idle();
  assert.deepEqual(calls.map(batch => batch.length),[256,2,1]);
});
