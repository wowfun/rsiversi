import { AnsiText } from "../src/primitives/ansi.ts";
import { decodeTerminalInput } from "./terminal-input.mjs";
import { DESKTOP_BRIDGE_PROTOCOL } from "../src/kernel/desktop-bridge.ts";
import { observeSession } from "../src/models/session-observations.ts";
import { mockUpload } from "./upload-fixture.mjs";
import assert from "node:assert/strict";
import { createHash } from "node:crypto";
import { getEventListeners } from "node:events";
import { readFile } from "node:fs/promises";
import test from "node:test";

import { compileOwnedWorkbenchAssets } from "../scripts/build-workbench.mjs";
import { GovernedModuleLoader } from "../src/kernel/module-loader.ts";
import { detectInitialLocale, t } from "../src/kernel/i18n.ts";
import {
  LocalDiagnostics,
  MuxCallError,
  MuxClient,
  MuxFrameKind,
  decodeMuxFrame,
  encodeJsonPayload,
  encodeMuxFrame,
} from "../src/kernel/mux-client.ts";
import { SlotRegistry } from "../src/kernel/slots.ts";
import { defaultAppearance, fontFamilies } from "../src/kernel/theme.ts";
import { clientPreferences, readWorkspaceViewOptions, saveWorkspaceViewOptions } from "../src/models/client-preferences.ts";
import { MAXIMUM_DIFF_LINE_BYTES, StreamingDiffParser } from "../src/models/review-diff.ts";
import {
  SESSION_API,
  WorkbenchController,
  computeWorkspaceKey,

} from "../src/models/session-store.ts";
import { sanitizeLinkHref } from "../src/plugins/markdown.ts";

const conversationAttempt = JSON.parse(await readFile(new URL(
  "../../../crates/rsi-agent/session-protocol/tests/fixtures/model-attempt-v2.json", import.meta.url,
)));

test("upload completion cannot recreate released image previews", async t => {
  const urls = [];
  const revoked = [];
  t.mock.method(URL, "createObjectURL", () => {
    const url = "blob:local/" + urls.length;
    urls.push(url);
    return url;
  });
  t.mock.method(URL, "revokeObjectURL", url => revoked.push(url));
  const pending = Promise.withResolvers();
  const started = Promise.withResolvers();
  const first = {id:"a".repeat(64), name:"same.png", bytes:3};
  const second = {...first, id:"b".repeat(64)};
  let count = 0;
  mockUpload(t, () => {
    if (++count === 1) return Response.json(first);
    started.resolve();
    return pending.promise;
  });
  const controller = new WorkbenchController({
    bootstrapIdentity: async () => ({hostEpoch:"fixture", deviceId:"device"}), onStatusChange() {}, close() {},
  });
  const draft = controller.store.getSnapshot().draft;
  const published = await controller.attachFile(new File(["one"], first.name));
  assert.equal(controller.getAttachmentPreviewUrl(first.id), null, "a receipt alone needs no URL");
  assert.equal(controller.draftImageUrl(published), "blob:local/0");
  assert.equal(controller.getAttachmentPreviewUrl(first.id), "blob:local/0");
  const late = controller.attachFile(new File(["two"], second.name));
  assert.equal(controller.draftImageUrl(draft.media.getSnapshot().files[1]), "blob:local/1");
  await started.promise;
  controller.dispose();
  pending.resolve(Response.json(second));
  assert.deepEqual(await late, second);
  assert.deepEqual(draft.media.getSnapshot().files, [first,second]);
  assert.deepEqual(revoked, ["blob:local/0", "blob:local/1"]);
  assert.deepEqual(urls, revoked);
  assert.equal(controller.getAttachmentPreviewUrl(second.id), null);
});

test("visible image uploads hand off their preview or release it on cancellation and failure", async t => {
  const revoked = [];
  let created = 0;
  t.mock.method(URL, "createObjectURL", () => "blob:local/" + ++created);
  t.mock.method(URL, "revokeObjectURL", url => revoked.push(url));
  const receipt = {id:"a".repeat(64),name:"same.png",bytes:3};
  mockUpload(t, async (_, {body}) => body.name === "error.png" ? Response.json({}, {status:500}) : Response.json(receipt));
  const controller = new WorkbenchController({
    bootstrapIdentity:async () => ({hostEpoch:"fixture",deviceId:"device"}), onStatusChange() {}, close() {},
  });
  const media = controller.store.getSnapshot().draft.media;
  function pick(name, expectedUrl) {
    const upload = controller.attachFile(new File(["one"],name));
    const pending = media.getSnapshot().files.at(-1);
    assert.equal(controller.draftImageUrl(pending),expectedUrl);
    return {upload,pending};
  }
  const first = pick(receipt.name, "blob:local/1");
  const expired = [];
  controller.onAttachmentPreviewRelease(urls => expired.push(...urls));
  assert.equal(controller.getAttachmentPreviewUrl(receipt.id),null);
  const published = await first.upload;
  assert.equal(controller.draftImageUrl(published),"blob:local/1");
  assert.equal(controller.draftImageUrl(first.pending),null);
  const duplicate = await pick(receipt.name,"blob:local/2").upload;
  controller.removePendingAttachment(published);
  assert.equal(controller.draftImageUrl(duplicate),"blob:local/1");
  assert.deepEqual(revoked,["blob:local/2"]);
  const cancel = pick(receipt.name,"blob:local/3");
  controller.removePendingAttachment(cancel.pending);
  assert.equal(await cancel.upload,null);
  assert.equal(controller.draftImageUrl(cancel.pending),null);
  const failed = pick("error.png","blob:local/4");
  assert.equal(await failed.upload,null);
  assert.equal(controller.draftImageUrl(failed.pending),null);
  assert.deepEqual(revoked,["blob:local/2","blob:local/3","blob:local/4"]);
  assert.deepEqual(expired,[],"temporary previews have no history readers");
  controller.removePendingAttachment(duplicate);
  await Promise.resolve();
  assert.deepEqual(expired,["blob:local/1"],"history loses the shared preview only after the last owner");
  controller.dispose();
});

test("draft images share one preview until the last removal or a successful submission", async t => {
  const revoked = [];
  let created = 0;
  t.mock.method(URL,"createObjectURL",() => "blob:draft/" + ++created);
  t.mock.method(URL,"revokeObjectURL",url => revoked.push(url));
  const file = {id:"a".repeat(64),name:"same.png",bytes:3};
  mockUpload(t, async () => Response.json(file));
  let fail = true;
  const controller = new WorkbenchController({
    bootstrapIdentity:async () => ({hostEpoch:"fixture",deviceId:"device"}),onStatusChange() {},close() {},
    async call(path) {
      if (path.includes("/session/submit/") && fail) throw Error("Declined");
      return {};
    },
  });
  controller.store.setState(s => ({...s,activeSessionId:"session",historyLoaded:true}));
  const media = controller.store.getSnapshot().draft.media;
  const upload = () => controller.attachFile(new File(["one"],file.name));
  const first = await upload();
  assert.equal(controller.draftImageUrl(first),"blob:draft/1");
  const second = await upload();
  controller.removePendingAttachment(first);
  assert.equal(controller.getAttachmentPreviewUrl(file.id),"blob:draft/1");
  assert.equal(media.getSnapshot().files[0],second);
  controller.removePendingAttachment(second);
  assert.equal(controller.getAttachmentPreviewUrl(file.id),null);
  assert.deepEqual(revoked,["blob:draft/1"]);
  const third = await upload();
  const before = media.getSnapshot();
  controller.removePendingAttachment(first);
  assert.equal(media.getSnapshot(),before);
  await controller.submitPrompt("Try");
  assert.equal(media.getSnapshot().files[0],third);
  controller.removePendingAttachment(third);
  assert.equal(controller.getAttachmentPreviewUrl(file.id),null);
  const accepted = await upload();
  assert.equal(controller.getAttachmentPreviewUrl(accepted.id),null);
  fail = false;
  await controller.submitPrompt("Send");
  assert.equal(media.getSnapshot().files.length,0);
  const copy = await upload();
  controller.removePendingAttachment(copy);
  assert.equal(controller.getAttachmentPreviewUrl(accepted.id),"blob:draft/3");
  controller.dispose();
  assert.deepEqual(revoked,["blob:draft/1","blob:draft/2","blob:draft/3"]);
});

test("a delayed command consumes only its submitted files and cannot retain newer image URLs", async t => {
  const revoked = [];
  let created = 0, status;
  t.mock.method(URL,"createObjectURL",() => "blob:command/" + ++created);
  t.mock.method(URL,"revokeObjectURL",url => revoked.push(url));
  const file = {id:"a".repeat(64),name:"same.png",bytes:3};
  mockUpload(t, async () => Response.json(file));
  const controller = new WorkbenchController({
    bootstrapIdentity:async () => ({hostEpoch:"fixture",deviceId:"device"}),
    onStatusChange(fn) { status = fn; }, close() {},
  });
  controller.store.setState(s => ({...s,activeSessionId:"session",activeWorkspaceId:"original"}));
  const media = controller.store.getSnapshot().draft.media;
  const upload = () => controller.attachFile(new File(["one"],file.name));
  const receipt = Promise.withResolvers();
  controller.dispatchSessionCommand = () => receipt.promise;
  await upload();
  const pending = controller.executeSessionCommand("save","draft",null,media.getSnapshot().files);
  status(false);
  const after = await upload();
  assert.equal(controller.draftImageUrl(after),"blob:command/2");
  receipt.resolve();
  assert(await pending);
  assert.equal(media.getSnapshot().files.length,1);
  assert.equal(media.getSnapshot().files[0],after);
  assert.equal(controller.getAttachmentPreviewUrl(file.id),"blob:command/2");
  controller.removePendingAttachment(after);
  assert.equal(controller.getAttachmentPreviewUrl(file.id),null);
  await upload();
  assert(await controller.executeSessionCommand("save","draft",null,media.getSnapshot().files));
  assert.equal(media.getSnapshot().files.length,0);
  controller.removePendingAttachment(await upload());
  assert.equal(controller.getAttachmentPreviewUrl(file.id),"blob:command/3");
  controller.selectWorkspace(null,"blank");
  assert.deepEqual(revoked,["blob:command/1","blob:command/2","blob:command/3"]);
  controller.dispose();
});

test("sending during an upload retains the draft and publishes the completed file in its message", async t => {
  const response = Promise.withResolvers();
  mockUpload(t, () => response.promise);
  const sent = [];
  const controller = new WorkbenchController({
    bootstrapIdentity: async () => ({hostEpoch:"fixture", deviceId:"device"}), onStatusChange:() => () => {}, close() {},
    async call(path, request) {
      if (path.includes("/session/submit/")) sent.push(request.input);
      return {};
    },
  });
  controller.store.setState(s => ({...s, activeSessionId:"session", historyLoaded:true}));
  const draft = controller.store.getSnapshot().draft;
  draft.text = "Read this";
  const upload = controller.attachFile(new File(["yes"], "notes.txt"));
  const held = await controller.submitPrompt(draft.text);
  assert.deepEqual(sent.map(item => item.content), []);
  assert.equal(held.restoreText, draft.text);
  const file = {id:"a".repeat(64),name:"notes.txt",bytes:3};
  response.resolve(Response.json(file));
  assert.deepEqual(await upload, file);
  const sending = controller.submitPrompt(draft.text);
  const [input] = controller.store.getSnapshot().inbox.admitting;
  assert.equal(input.preview,"Read this\n[notes.txt]");
  assert.deepEqual(input.media,{promptText:"Read this",files:[file]});
  await sending;
  assert.deepEqual(sent.map(item => item.content), [[{kind:"text",text:"Read this"},{kind:"file",file}]]);
  controller.dispose();
});

test("session commands reconcile lost receipts and keep the exact invocation when retried", async () => {
  const calls = [];
  let mode = "missing";
  const controller = new WorkbenchController({
    onStatusChange:() => () => {}, close() {},
    async call(path, req) {
      if (path.endsWith("/execute-command/3/mutation")) {
        calls.push(req.input);
        if (mode === "missing") throw new MuxCallError("domain", "Receipt lost", {code:"command_outcome_unknown"});
        throw new MuxCallError("outcome_unknown", "Receipt lost");
      }
      assert(path.endsWith("/command-status/1/read"));
      return {body:mode === "accepted" ? {command:"rsi.plan-policy.command",request_id:req.input,outcome:{kind:"draft_changed",revision:4}} : null};
    },
  });
  controller.store.setState(s => ({...s, activeSessionId:"session"}));
  const file = {id:"a".repeat(64),bytes:1,name:"plan.txt"};
  const outcomes = [];
  const submit = () => controller.executeSessionCommand("rsi.plan-policy.command", "Read", {kind:"draft",revision:3},
    [file], (target, outcome) => outcomes.push({target,outcome}));
  assert.equal(await submit(), false);
  mode = "accepted";
  assert.equal(await submit(), true);
  assert.deepEqual(outcomes, [{target:"session", outcome:{kind:"draft_changed",revision:4}}]);
  assert.deepEqual(calls[0], calls[1]);
  assert.deepEqual(calls[0].arguments, {text:"Read",attachments:[{type:"file",file}]});
  controller.dispose();
});

test("a navigation reply supplies connection ownership until disconnect, including for a paired device", async t => {
  let notify;
  let managed = true;
  let navigation = true;
  const reads = [];
  const mux = {
    connected:true, close() {},
    subscribe(path, _request, handlers) {
      if (path.endsWith("/navigation/observe/2/stream") && navigation) {
        queueMicrotask(() => handlers.onItem({host_epoch:this.hostEpoch, page:{
          entries:[], metadata_revision:"0", next:null, can_archive:managed,
        }}));
      }
      return () => {};
    },
    onStatusChange(fn) { notify = fn; return () => {}; },
    async call(path, req, signal) {
      if (path.endsWith("/navigation/query/6/read")) {
        if (!navigation) throw Error("Navigation offline");
        return {entries:[], metadata_revision:"0", next:null, can_archive:managed};
      }
      if (path.endsWith("/session/is-host-owner/1/read")) {
        const read = Promise.withResolvers();
        reads.push({target:req.target, signal, resolve:read.resolve});
        return read.promise;
      }
      return {};
    },
  };
  const controller = new WorkbenchController(mux);
  t.after(() => controller.dispose());
  const first = observeSession(controller, "first");
  const second = observeSession(controller, "second");
  t.after(() => { first.dispose(); second.dispose(); });
  await controller.refreshRecentSessions();
  first.setScope("draft");
  first.requestOwner();
  assert.equal(first.owner.getSnapshot(), true);
  assert.equal(reads.length, 0);
  first.setScope("published");
  assert.equal(first.owner.getSnapshot(), true);
  mux.connected = false;
  notify(false);
  assert.equal(first.owner.getSnapshot(), null);
  assert.equal(controller.store.getSnapshot().canArchive, false);
  navigation = false;
  mux.connected = true;
  notify(true);
  second.setScope("published");
  first.requestOwner();
  second.requestOwner();
  assert.equal(reads.length, 1);
  mux.connected = false;
  notify(false);
  assert(reads[0].signal.aborted);
  navigation = true;
  managed = false;
  mux.connected = true;
  notify(true);
  await new Promise(resolve => setImmediate(resolve));
  reads[0].resolve({body:true});
  await Promise.resolve();
  second.requestOwner();
  assert.equal(second.owner.getSnapshot(), false);
  assert.equal(first.owner.getSnapshot(), false);
  assert.equal(reads.length, 1);
});

test("only a started Session projection names its fixed preset, until the stream ends", () => {
  let stream;
  const observed = observeSession({observeCommandRevision() {}, mux:{subscribe(_path, _request, callbacks) {
    stream = callbacks;
    return () => {};
  }}}, "current");
  const preset = observed.preset;
  const seen = [];
  preset.subscribe(() => seen.push(preset.getSnapshot()));
  const emit = (cursor, selected_preset, preset_selectable) => stream.onItem({target:"current",source:"projections", body:{
    cursor, selected_preset, preset_selectable, entries:[],
  }});
  observed.setScope("draft");
  emit({kind:"draft",revision:3}, "standard");
  observed.setScope("published");
  emit({kind:"durable",control_seq:5,fact_seq:0}, "standard");
  assert.equal(preset.getSnapshot(),null);
  const published = {kind:"durable",control_seq:5};
  emit({...published,fact_seq:0}, "standard",true);
  const queued = {preset_id:"standard",revision:published};
  assert.deepEqual(preset.getSnapshot(),queued);
  const fixed = {preset_id:"notes",revision:null};
  emit({kind:"durable",control_seq:6,fact_seq:1}, "notes");
  emit({kind:"durable",control_seq:7,fact_seq:2}, "notes");
  assert.deepEqual(seen, [queued,fixed]);
  stream.onItem({target:"current",source:"projections",stopped:true});
  observed.retry();
  emit({kind:"durable",control_seq:7,fact_seq:2}, "notes");
  observed.setScope(null);
  assert.deepEqual(seen, [queued,fixed,null,fixed,null]);
  observed.dispose();
});

test("Team mode follows the shared projection stream, ignores fact-only updates and clears on disconnect", () => {
  let stream;
  let subscriptions = 0;
  const observed = observeSession({observeCommandRevision() {}, mux:{
    subscribe(path, {target}, callbacks) {
      assert.match(path, /surface-observe/);
      assert.equal(target, "root");
      stream = callbacks;
      subscriptions++;
      return () => {};
    },
  }}, "root");
  observed.setScope("published");
  const emit = (control_seq, fact_seq, value) => stream.onItem({target:"root",source:"projections",body:{
    cursor:{kind:"durable",control_seq,fact_seq},
    entries:[{producer:"rsi.team.view",content:{kind:"value",value}}],
  }});
  const value = {enabled:true,total:1,completed:0,tasks:[{id:1,revision:1,subject:"Ship",status:"pending"}]};
  emit(8, 8, value);
  const initial = observed.team.getSnapshot();
  assert.deepEqual(initial,{revision:{kind:"durable",control_seq:8},value});
  emit(8, 9, structuredClone(value));
  assert.equal(observed.team.getSnapshot(),initial);
  emit(9, 9, structuredClone(value));
  assert.equal(observed.team.getSnapshot().revision.control_seq,9);
  assert.equal(observed.team.getSnapshot().value,value, "an unrelated command keeps the displayed board");
  const blocked = {...value,tasks:[{...value.tasks[0],blocked:true}]};
  emit(10, 9, blocked);
  assert.equal(observed.team.getSnapshot().value,blocked, "a dependency can change without a new task revision");
  const edited = {...blocked,tasks:[{...blocked.tasks[0],revision:2}]};
  emit(11, 9, edited);
  assert.equal(observed.team.getSnapshot().value,edited);
  emit(12, 9, null);
  assert.equal(observed.team.getSnapshot(),null);
  emit(13, 10, value);
  stream.onItem({target:"root",source:"projections",stopped:true});
  assert.equal(observed.team.getSnapshot(),null);
  assert.equal(subscriptions,1);
  observed.dispose();
});

test("workspace view preserves all three choices and ignores oversized records intact", () => {
  const storage = new Map();
  const doc = {defaultView:{localStorage:{
    getItem: key => storage.get(key),
    setItem: (key, value) => storage.set(key, value),
    removeItem: key => storage.delete(key),
  }}};
  const view = {groupBy:"workspace-tree", orderBy:"updated", archivedFilter:"default"};
  saveWorkspaceViewOptions(doc, view);
  assert.deepEqual(readWorkspaceViewOptions(doc), view);
  const oversized = JSON.stringify({...view,extra:"x".repeat(128)});
  storage.set("rsi.workspace.view", oversized);
  assert.deepEqual(readWorkspaceViewOptions(doc), {groupBy:"workspace",orderBy:"updated",archivedFilter:"default"});
  assert.equal(storage.get("rsi.workspace.view"), oversized);
});

test("rapid composer preference edits use the preceding accepted revision", async () => {
  let observer;
  const writes = [];
  const first = Promise.withResolvers();
  let web = {submit_key:"enter",busy_submit:"queue"};
  const prefs = clientPreferences({
    connected:true,
    subscribe(_path, _request, handlers) { observer = handlers; return () => {}; },
    async call(_path, request) {
      writes.push(request);
      if (writes.length === 1) await first.promise;
      web = {...web,...request.fields};
      return {scope_id:"ui",revision:request.expected.revision + 1,value:{web}};
    },
  }, assert.fail);
  prefs.connect();
  observer.onItem({scope_id:"ui", revision:1,value:{web:{submit_key:"enter",busy_submit:"queue"}}});
  const keys = prefs.save("web", "submit_key", "mod_enter");
  const delivery = prefs.save("web", "busy_submit", "steer");
  first.resolve();
  await Promise.all([keys, delivery]);
  assert.deepEqual(writes.map(w => [w.expected.revision, w.parent, w.fields]), [
    [1,"web",{submit_key:"mod_enter"}], [2,"web",{busy_submit:"steer"}],
  ]);
  assert.deepEqual(prefs.store.getSnapshot().web, {submit_key:"mod_enter",busy_submit:"steer"});
});

test("automatic language follows supported browser choices and only an explicit selection writes the profile", async () => {
  assert.equal(detectInitialLocale(["fr-FR","zh-TW","en-US"]), "zh-CN");
  assert.equal(detectInitialLocale(["en-GB","zh-CN"]), "en");
  assert.equal(detectInitialLocale(["fr-FR","zhx"]), "en");
  const boot = {scope_id:"document",revision:0,value:{web:{submit_key:"enter",busy_submit:"queue"}}};
  const writes = [];
  const prefs = clientPreferences({async call(_path,request) {
    writes.push(request);
    return {...boot, revision:1, value:{...boot.value,...request.fields}};
  }},assert.fail,boot);
  assert.equal(prefs.store.getSnapshot().locale,null);
  assert.equal(writes.length,0);
  await prefs.saveLocale("en");
  await prefs.saveLocale("en");
  assert.deepEqual(writes.map(request => [request.parent,request.fields]),[[undefined,{locale:"en"}]]);
  assert.equal(prefs.store.getSnapshot().locale,"en");
});

test("the served profile applies before connecting and its first observation causes no publication", () => {
  let observer;
  const boot = {scope_id:"document", revision:4, value:{web:{submit_key:"enter",busy_submit:"queue"},
    appearance:{...defaultAppearance,theme:"dark",content_font_size:20}}};
  const prefs = clientPreferences({subscribe(_path,_request,handlers) { observer=handlers; return () => {}; }},assert.fail,boot);
  let published = 0;
  prefs.store.subscribe(() => published++);
  assert.equal(prefs.store.getSnapshot().appearance.content_font_size,20);
  prefs.connect();
  observer.onItem(boot);
  assert.equal(published,0);
  observer.onItem({...boot,revision:5,value:{...boot.value,appearance:defaultAppearance}});
  assert.equal(published,1);
  assert.equal(prefs.store.getSnapshot().appearance.theme,"system");
});

test("the latest theme previews across peer edits and reverts to the accepted profile on failure or disconnect", async () => {
  let observer;
  const writes = [], errors = [];
  const snapshot = (revision, theme, locale = "en") => ({scope_id:"profile", revision, value:{
    web:{submit_key:"enter",busy_submit:"queue"}, locale, appearance:{...defaultAppearance,theme},
  }});
  const prefs = clientPreferences({
    subscribe(_path,_request,handlers) { observer = handlers; return () => {}; },
    call(_path, request) {
      const reply = Promise.withResolvers();
      writes.push({request,...reply});
      return reply.promise;
    },
  }, error => errors.push(error), snapshot(1,"system"));
  prefs.connect();
  const read = prefs.store.getSnapshot;
  const dark = prefs.setTheme("dark");
  assert.equal(read().appearance.theme,"dark");
  await Promise.resolve();
  const intermediate = prefs.setTheme("system");
  const light = prefs.setTheme("light");
  assert.equal(read().appearance.theme,"light");
  observer.onItem(snapshot(3,"dark","zh-CN"));
  assert.equal(read().appearance.theme,"light");
  assert.equal(read().locale,"zh-CN");
  writes[0].resolve(snapshot(2,"dark"));
  await intermediate;
  await dark;
  assert.deepEqual(writes.map(({request}) => [request.expected.revision,request.fields]),[
    [1,{theme:"dark"}],[3,{theme:"light"}],
  ]);
  writes[1].reject(new Error("refused"));
  await light;
  assert.deepEqual(errors,["refused"]);
  assert.equal(read().appearance.theme,"dark");

  const pending = prefs.setTheme("system");
  await Promise.resolve();
  prefs.disconnect();
  assert.equal(read().appearance.theme,"dark");
  assert.equal(read().version,null);
  writes[2].resolve(snapshot(4,"system"));
  await pending;
  assert.equal(read().appearance.theme,"dark");
  await prefs.setTheme("light");
  assert.equal(writes.length,3);
});

test("a slow theme write cannot undo a language choice or submit superseded language edits", async () => {
  const writes = [], errors = [];
  const boot = {scope_id:"profile", revision:1, value:{
    web:{submit_key:"enter",busy_submit:"queue"}, appearance:defaultAppearance,
  }};
  const prefs = clientPreferences({
    call(_path, request) {
      const reply = Promise.withResolvers();
      writes.push({request,...reply});
      return reply.promise;
    },
  }, error => errors.push(error), boot);
  const read = prefs.store.getSnapshot;
  const theme = prefs.setTheme("dark");
  await Promise.resolve();
  const first = prefs.saveLocale("zh-CN");
  assert.equal(read().locale, "zh-CN");
  const second = prefs.saveLocale("en");
  const last = prefs.saveLocale("zh-CN");
  assert.equal(writes.length, 1);
  writes[0].resolve({...boot, revision:2, value:{...boot.value, appearance:{...defaultAppearance,theme:"dark"}}});
  await Promise.all([theme, first, second]);
  assert.equal(read().locale, "zh-CN");
  assert.equal(read().appearance.theme, "dark");
  assert.deepEqual(writes.map(({request}) => [request.expected.revision, request.fields]), [
    [1,{theme:"dark"}], [2,{locale:"zh-CN"}],
  ]);
  writes[1].reject(new Error("language refused"));
  await last;
  assert.deepEqual(errors, ["language refused"]);
  assert.equal(read().locale, null);
  assert.equal(read().appearance.theme, "dark");
  const queued = prefs.saveLocale("en");
  prefs.disconnect();
  await queued;
  assert.equal(read().locale, null);
  assert.equal(writes.length, 2);
});

test("desktop font steps commit only changed roles at the current profile revision", async () => {
  const writes = [];
  let snapshot = {scope_id:"profile",revision:7,value:{
    web:{submit_key:"enter",busy_submit:"queue"},
    appearance:{...defaultAppearance,content_font_size:21,code_font_size:16,terminal_font_size:19},
  }};
  const prefs = clientPreferences({async call(_path,request) {
    writes.push(request);
    assert.equal(request.expected.revision, snapshot.revision);
    assert.equal(request.parent, "appearance");
    snapshot = {...snapshot,revision:snapshot.revision+1,value:{...snapshot.value,
      appearance:{...snapshot.value.appearance,...request.fields}}};
    return snapshot;
  }},assert.fail,snapshot);
  await Promise.all([prefs.adjustFontSizes(1),prefs.adjustFontSizes(1)]);
  assert.deepEqual(writes.map(edit => edit.fields), [{content_font_size:22,terminal_font_size:20}]);
  await Promise.all([prefs.adjustFontSizes(-1),prefs.adjustFontSizes(-1)]);
  assert.equal(writes.length, 3);
  assert.deepEqual(writes.at(-1).fields, {content_font_size:20,code_font_size:14,terminal_font_size:18});
  await prefs.adjustFontSizes(0);
  assert.deepEqual(writes.at(-1).fields,{content_font_size:14,code_font_size:11,terminal_font_size:13});
  await prefs.adjustFontSizes(0);
  assert.equal(writes.length, 4);
  await Promise.all([prefs.adjustFontSizes(1,"code_font_size"), prefs.adjustFontSizes(1,"code_font_size")]);
  assert.deepEqual(writes.slice(4).map(w => w.fields), [{code_font_size:12}, {code_font_size:13}]);
  prefs.disconnect();
  await prefs.adjustFontSizes(-1);
  assert.equal(writes.length, 6);
});

test("profile changes update composer preferences and an old save cannot replace a newer registration", async () => {
  const subscriptions = [];
  const writes = [];
  const errors = [];
  let closed = 0;
  const mux = {
    connected:true,
    subscribe(path, request, handlers) {
      assert.match(path, /settings\/observe\/1\/stream$/);
      assert.deepEqual(request, {namespace:"rsi.client"});
      subscriptions.push(handlers);
      return () => closed++;
    },
    async call(path, request) {
      assert.match(path, /settings\/set_fields\/2\/mutation$/);
      const {promise, resolve, reject} = Promise.withResolvers();
      writes.push({request, resolve, reject});
      return promise;
    },
  };
  const prefs = clientPreferences(mux, error => errors.push(error));
  const state = prefs.store.getSnapshot;
  const defaults = {submit_key:"enter", busy_submit:"queue"};
  const accepted = (scope_id, revision, web) => ({scope_id, revision, value:{web}});
  prefs.connect();
  assert.deepEqual(state(), {version:null, web:defaults, appearance:defaultAppearance,locale:null});
  subscriptions[0].onItem(accepted("first", 3, defaults));
  const saving = prefs.save("web", "busy_submit", "steer");
  await Promise.resolve();
  const changed = {...defaults, busy_submit:"steer"};
  assert.deepEqual(writes[0].request, {namespace:"rsi.client", expected:{scope_id:"first", revision:3}, parent:"web", fields:{busy_submit:"steer"}});
  const peer = {...changed, submit_key:"mod_enter"};
  subscriptions[0].onItem(accepted("first", 5, peer));
  writes[0].resolve(accepted("first", 4, changed));
  await saving;
  assert.deepEqual(state().web, peer);
  const lateSave = prefs.save("web", "submit_key", "enter");
  await Promise.resolve();
  subscriptions[0].onError(new MuxCallError("domain", "retired", {code:"stale_registration"}));
  assert.equal(subscriptions.length, 2);
  subscriptions[1].onItem(accepted("second", 0, defaults));
  writes[1].resolve(accepted("first", 6, changed));
  await lateSave;
  assert.deepEqual(state(), {version:{scope_id:"second",revision:0}, web:defaults, appearance:defaultAppearance,locale:null});
  const lost = prefs.save("web", "submit_key", "mod_enter");
  await Promise.resolve();
  writes[2].reject(new MuxCallError("outcome_unknown", "lost receipt"));
  await lost;
  assert.deepEqual(errors, ["lost receipt"]);
  subscriptions[2].onError(new MuxCallError("domain", "absent", {code:"unknown_namespace"}));
  assert.deepEqual(state(), {version:null, web:defaults, appearance:defaultAppearance,locale:null});
  assert.equal(closed, 3);
  assert.equal(writes.length, 3);
});

test("the registered Profile supplies appearance and serializes typography and composer edits together", async () => {
  let observer;
  const writes = [];
  const web = {submit_key:"enter",busy_submit:"queue"};
  let value = {web,appearance:{...defaultAppearance,theme:"light",content_font_size:18}};
  const prefs = clientPreferences({
    connected:true, subscribe(_path, _request, handlers) { observer = handlers; return () => {}; },
    async call(_path, request) {
      writes.push(request);
      value = {...value,[request.parent]:{...value[request.parent],...request.fields}};
      return {scope_id:"s",revision:writes.length,value};
    },
  }, assert.fail);
  prefs.connect();
  observer.onItem({scope_id:"s",revision:0,value});
  const families = fontFamilies("  Fira   Code, '宋体', monospace, ");
  assert.equal(families, '"Fira Code", "宋体", monospace');
  assert.equal(fontFamilies(families),families);
  await Promise.all([prefs.save("appearance","code_font_family",families),prefs.save("web","submit_key","mod_enter")]);
  assert.deepEqual(writes.map(w => w.expected.revision),[0,1]);
  assert.deepEqual(value.appearance,{...defaultAppearance,theme:"light",content_font_size:18,code_font_family:families});
  await prefs.save("appearance","code_font_family",families);
  assert.equal(writes.length,2);
  observer.onItem({scope_id:"s",revision:3,value:{...value,appearance:defaultAppearance}});
  assert.equal(prefs.store.getSnapshot().appearance,defaultAppearance);
});

test("owned workbench compiles deterministically into open ES modules", async () => {
  const filesA = await compileOwnedWorkbenchAssets();
  const filesB = await compileOwnedWorkbenchAssets();
  assert.ok(filesA.has("index.html"));
  assert.ok(filesA.has("assets/main.js"));
  assert.equal(filesA.size, filesB.size);
  for (const [rel, bufA] of filesA) {
    assert.deepEqual(bufA, filesB.get(rel), `deterministic output for ${rel}`);
  }
});

test("StreamingDiffParser handles cross-64KiB hunk assembly, truncates >256KiB lines, and advances hunk line cursors", () => {
  const parser = new StreamingDiffParser();
  const header = "@@ -10,2 +10,4 @@ fn demo()\n";
  const normal = " unchanged\n-old\n+new1\n";
  const giant = `+${"Z".repeat(MAXIMUM_DIFF_LINE_BYTES + 4096)}\n+after_giant\n`;
  const combined = header + normal + giant;

  for (let offset = 0; offset < combined.length; offset += 64 * 1024) {
    parser.pushChunk(combined.slice(offset, offset + 64 * 1024));
  }
  const hunks = parser.finish();
  assert.equal(hunks.length, 1);
  assert.equal(hunks[0].truncation, "line_too_long");
  const truncLine = hunks[0].lines.find(l => l.truncated);
  assert.ok(truncLine);
  assert.equal(truncLine.newLine, 12, "truncated '+' line must claim hunk line 12");
  const afterGiant = hunks[0].lines.find(l => l.kind === "add" && l.text === "after_giant");
  assert.ok(afterGiant);
  assert.equal(afterGiant.newLine, 13, "subsequent '+' line must advance to hunk line 13");
});

test("diffs keep header-like body lines and exclude the next file's metadata", () => {
  const parser = new StreamingDiffParser();
  parser.pushChunk("@@ -4 +9 @@\n--- removed\n+++ added\n\\ No newline at end of file\n");
  parser.pushChunk("--- a/next\n+++ b/next\n@@ -0,0 +1 @@\n+last");
  const [first, second] = parser.finish();
  assert.deepEqual(first.lines.map(line => [line.text, line.oldLine, line.newLine]), [
    ["-- removed", 4, null], ["++ added", null, 9], ["\\ No newline at end of file", null, null],
  ]);
  assert.deepEqual(second.lines.map(line => [line.text, line.newLine]), [["last", 1]]);
});

test("diff pages preserve Unicode and count the final CR at the UTF-8 line limit", () => {
  const prefix = "+" + "界".repeat((MAXIMUM_DIFF_LINE_BYTES - 1) / 3);
  const patch = "@@ -0,0 +1,4 @@\r\n" + prefix + "\n" + prefix + "\r\n+" + "🌿".repeat(MAXIMUM_DIFF_LINE_BYTES / 4) + "\n+after\r";
  const bytes = Buffer.from(patch);
  const parse = pageSize => {
    const parser = new StreamingDiffParser();
    const decoder = new TextDecoder("utf-8", {fatal:true});
    for (let offset = 0; offset < bytes.length; offset += pageSize) {
      parser.pushChunk(decoder.decode(bytes.subarray(offset, offset + pageSize), {stream:true}));
    }
    parser.pushChunk(decoder.decode());
    return parser.finish();
  };
  const hunks = parse(64 * 1024);
  assert.deepEqual(hunks, parse(3071));
  const [exact, over, emoji, after] = hunks[0].lines;
  assert.equal(exact.text, prefix.slice(1));
  assert.equal(exact.truncated, false);
  assert.equal(over.truncated, true);
  assert.equal(over.text, "+" + "界".repeat(85) + "…");
  assert.equal(emoji.text, "+" + "🌿".repeat(63) + "…");
  assert.equal(after.text, "after");
  assert.equal(after.newLine, 4);

  const parser = new StreamingDiffParser();
  const fits = "+" + "a".repeat(253) + "ü";
  parser.pushChunk("@@ -0,0 +1 @@\n" + fits);
  for (let i = 0; i < 4; i++) parser.pushChunk("a".repeat(64 * 1024));
  assert.equal(parser.finish()[0].lines[0].text, fits + "…");
});

test("ordinary split diff lines use the page text without transcoding", t => {
  const parser = new StreamingDiffParser();
  const encoder = t.mock.method(TextEncoder.prototype, "encode");
  const decoder = t.mock.method(TextDecoder.prototype, "decode");
  for (const page of ["@@ -1", " +1 @@\r", "\n-old\r", "\n+文", "本🌱"]) parser.pushChunk(page);
  const [hunk] = parser.finish();
  assert.deepEqual(hunk.lines.map(line => line.text), ["old", "文本🌱"]);
  assert.equal(encoder.mock.callCount(), 0);
  assert.equal(decoder.mock.callCount(), 0);
});

test("MuxClient sends binary requests and accepts ReplyDomainError and ReplyOk in Text frames", async () => {
  const header = encodeJsonPayload({ path: `/api/v2/${SESSION_API}/session/recent/11/read` });
  const body = encodeJsonPayload({ limit: 25 });
  const encoded = encodeMuxFrame(MuxFrameKind.OpenCall, 42, header, body);
  const decoded = decodeMuxFrame(encoded);
  assert.equal(decoded.kind, MuxFrameKind.OpenCall);
  assert.equal(decoded.muxId, 42);
  assert.deepEqual(decoded.jsonBytes, header);
  assert.deepEqual(decoded.binaryBytes, body);

  // Simulate pre-StreamReady ReplyDomainError (0x82) on a subscribed stream!
  const origWebSocket = globalThis.WebSocket;
  const origLocation = globalThis.location;
  const origFetch = globalThis.fetch;
  let serverSocket = null;
  class FakeWebSocket extends EventTarget {
    static OPEN = 1;
    readyState = 1;
    binaryType = "arraybuffer";
    constructor() {
      super();
      serverSocket = this;
      queueMicrotask(() => this.dispatchEvent(new Event("open")));
    }
    send() {}
    close() {
      this.readyState = 3;
    }
  }
  globalThis.WebSocket = FakeWebSocket;
  globalThis.location = { protocol: "http:", host: "127.0.0.1:8787" };
  globalThis.fetch = async url => {
    if (String(url).includes("describe")) {
      return new Response(JSON.stringify({ wire_version:2, host_epoch:"1".repeat(32), endpoint_id:"b".repeat(32) }), { status: 200 });
    }
    return new Response(JSON.stringify({ kind:"device", device_id:"a".repeat(32) }), { status: 200 });
  };
  try {
    const client = new MuxClient();
    await client.connect();
    assert.equal(client.diagnostics, undefined);
    client.diagnostics = new LocalDiagnostics();
    let seenErr = null;
    client.subscribe(`/api/v2/${SESSION_API}/session/observe/11/stream`, {}, {
      onItem: () => {},
      onError: err => {
        seenErr = err;
      },
    });
    serverSocket.dispatchEvent(new MessageEvent("message", {
      data: '82:1\n{"code":"not_found"}',
    }));
    assert.ok(seenErr instanceof MuxCallError);
    assert.equal(seenErr.kind, "domain");
    assert.deepEqual(client.diagnostics.events.map(({kind}) => kind), ["stream"]);
    assert.deepEqual(Object.keys(client.diagnostics.events[0]).sort(), ["at", "kind"]);
    const reads = new AbortController();
    const settled = client.callRaw("/read", {}, reads.signal);
    assert.equal(getEventListeners(reads.signal, "abort").length, 1);
    serverSocket.dispatchEvent(new MessageEvent("message", {
      data: encodeMuxFrame(MuxFrameKind.ReplyOk, 2, encodeJsonPayload("wrong direction")).buffer,
    }));
    serverSocket.dispatchEvent(new MessageEvent("message", { data: '81:2\n"done"' }));
    assert.equal((await settled).jsonText, '"done"');
    assert.equal(client.diagnostics.events.length, 1);
    assert.equal(getEventListeners(reads.signal, "abort").length, 0);
    const cancelled = client.callRaw("/read", {}, reads.signal);
    reads.abort();
    await assert.rejects(cancelled, /Call aborted/);
    await assert.rejects(client.callRaw("/read", {}, reads.signal), /Call aborted/);
    for (let i = 0; i < 100; i++) client.diagnostics.record("connected");
    assert.equal(client.diagnostics.events.length, 100);
    assert.equal(client.diagnostics.events[0].kind, "connected");
    client.close();
    assert.equal(client.diagnostics, undefined);
  } finally {
    globalThis.WebSocket = origWebSocket;
    globalThis.location = origLocation;
    globalThis.fetch = origFetch;
  }
});

test("GovernedModuleLoader boots fresh documents without reload and triggers reload on incompatible module removal", async () => {
  const loader = new GovernedModuleLoader();
  let reloads = 0;
  await loader.applyBootManifest(
    {
      revision: "rev-1",
      reload_required: false,
      trusted_inline_styles: false,
      desktop_bridge: DESKTOP_BRIDGE_PROTOCOL,
      modules: [],
    },
    () => {
      reloads += 1;
    },
  );
  assert.equal(reloads, 0);

  await loader.applyBootManifest(
    {
      revision: "rev-2",
      reload_required: true,
      trusted_inline_styles: false,
      desktop_bridge: DESKTOP_BRIDGE_PROTOCOL,
      modules: [],
    },
    () => {
      reloads += 1;
    },
  );
  assert.equal(reloads, 1);
  assert.equal(loader.state.getSnapshot().reloadRequired, true);
});

test("WorkbenchController keeps Session permissions, selection fencing, FileRef submit, idempotent retry, multi-question answers, and feedback conflict reconciliation", async () => {
  const calls = [];
  let submitOutcomeMode = "ok";
  let feedbackOutcomeMode = "saved";
  let pendingHistoryResolvers = new Map();

  const fakeMux = {
    connected: false,
    hostEpoch: "epoch-test",
    deviceId: "dev-test",
    onStatusChange: () => () => {},
    ensureHostEpoch: async () => "epoch-test",
    bootstrapIdentity: async () => ({ deviceId: "dev-test", hostEpoch: "epoch-test" }),
    connect: async () => {},
    close: () => {},
    subscribe: () => () => {},
    callRaw: async (path, payload) => {
      calls.push({ path, payload });
      throw Error("Unexpected raw request");
    },
    call: async (path, payload) => {
      calls.push({ path, payload });
      if (path.includes("workspace/list")) {
        return {
          records: [
            {
              id: "a".repeat(64),
              name: "MainRepo",
              coordinates: { location: { kind: "local" }, path: "/work/repo" },
            },
          ],
          next: null,
        };
      }
      if (path.includes("session/conversation-history")) {
        const sid = payload.target;
        if (pendingHistoryResolvers.has(sid)) {
          return pendingHistoryResolvers.get(sid);
        }
        return {
          target: payload.target,
          body: {
            durable_control_seq: 0,
            durable_seq: 5,
            running: false,
            last_settled_seq: 5,
            entries: [
              {
                role: "user",
                turn_id: "t-1",
                fact_seq: 2,
                message_id: "sample",
                text: "Claimed user text",
              },
              {
                role: "assistant",
                turn_id: "t-1",
                effect_id: "eff-1",
                fact_seq: 5,
                text: "界🦀",
              },
            ],
          },
        };
      }
      if (path.includes("session/questions")) {
        return {
          target: payload.target, body: [
            {
              deadline_ms:null,request:{session_id:payload.target, id:"q-multi", turn_id:"t-1",
              questions: [
                { id: "c1", prompt: "Color?", options: ["Teal", "Blue"] },
                { id: "c2", prompt: "Why?", options: [] },
              ]},
            },
          ],
        };
      }
      if (path.includes("session/approvals")) {
        return { target:payload.target, body: [] };
      }
      if (path.includes("session/answer-question")) {
        if (payload.input.answer.answers[0] === "FAIL") {
          throw new MuxCallError("domain", "Rejected answer");
        }
        return {target:payload.target, body:payload.input.answer.answers[0] !== "Expired"};
      }
      if (path.includes("session/submit")) {
        if (submitOutcomeMode === "unknown") {
          throw new MuxCallError("outcome_unknown", "Connection dropped after dispatch");
        }
        return { ok: true };
      }
      if (path.includes("session/message-status")) {
        // Simulate transport still down so messageId is retained for idempotent retry!
        throw new MuxCallError("disconnected", "Still offline");
      }
      if (path.includes("session/append-plugin-records")) {
        if (calls.filter(call=>call.path===path).length === 1) throw new MuxCallError("outcome_unknown","Reply lost");
        return {target:payload.target,body:{status:"committed"}};
      }
      if (path.includes("session/change-message-feedback")) {
        if (feedbackOutcomeMode === "conflict") {
          return {
            target:payload.target,
            body: {
              status: "conflict",
              current: { version: 9, value: { rating: "negative" } },
            },
          };
        }
        return {
          target:payload.target,
          body: {
            status: "saved",
            current: { version: 2, value: { rating: "positive" } },
          },
        };
      }
      if (path.includes("session/message-feedback")) return {target:payload.target,body:null};
      return {};
    },
  };

  const controller = new WorkbenchController(fakeMux);

  // 1. Workspace records + WorkspaceKey SHA-256
  await controller.refreshWorkspaces();
  assert.equal(controller.store.getSnapshot().workspaces[0]?.name, "MainRepo");
  const wsKey = await computeWorkspaceKey(controller.store.getSnapshot().workspaces[0]);
  const sshCoordinates = new TextEncoder().encode("ssh\0remote\0/文件");
  assert.equal(await computeWorkspaceKey({location: {kind:"ssh", target:"remote"}, path: "/文件"}),
    await crypto.subtle.digest("SHA-256", sshCoordinates).then(digest => Buffer.from(digest).toString("hex")));
  assert.equal(wsKey.length, 64);

  // 2. Rapid A -> B session switch fences stale A history resolution!
  let resolveSlowA;
  pendingHistoryResolvers.set(
    "sess_slow_A",
    new Promise(r => {
      resolveSlowA = r;
    }),
  );
  const pA = controller.selectSession("sess_slow_A");
  await controller.selectSession("sess_fast_B");
  resolveSlowA({
    target: "sess_slow_A",
    body: {
      durable_control_seq: 0,
      durable_seq: 1,
      running: false,
      entries: [{ role: "user", turn_id: "ta", fact_seq: 1, text: "STALE FROM A" }],
    },
  });
  await pA;
  assert.equal(controller.store.getSnapshot().activeSessionId, "sess_fast_B");
  assert.equal(controller.store.getSnapshot().entries[0]?.text, "Claimed user text");
  assert.equal(controller.store.getSnapshot().entries[1]?.text, "界🦀");

  // 3. Multi-question preserves card on failure and clears on valid `{ answers }`!
  await controller.refreshInteractions("sess_fast_B");
  assert.equal(controller.store.getSnapshot().questions[0]?.questions.length, 2);
  const failedQ = await controller.answerQuestion("q-multi", {answers:["FAIL", "Reason"]});
  assert.equal(failedQ, false);
  assert.equal(controller.store.getSnapshot().questions.length, 1, "question card must stay mounted on error");
  const okQ = await controller.answerQuestion("q-multi", {answers:["Teal", "  Clarity  "]});
  assert.equal(okQ, true);
  assert.deepEqual(calls.at(-1).payload.input.answer.answers, ["Teal", "  Clarity  "]);
  assert.equal(controller.store.getSnapshot().questions.length, 0);
  await controller.refreshInteractions("sess_fast_B");
  assert.equal(await controller.answerQuestion("q-multi", {answers:["Expired", "Reason"]}), false);
  assert.equal(controller.store.getSnapshot().questions.length, 0);

  // 4. FileRef attachment + outcome_unknown idempotent messageId reuse!
  const override = {model:{deployment:"fixture",model:"first"},reasoning_effort:"high"};
  controller.store.setState(s => ({...s, turnModelOverride:override}));
  controller.store.getSnapshot().draft.media.setState({files: [{ id: "file_123", name: "spec.md", bytes: 512 }], uploading: 0});
  submitOutcomeMode = "unknown";
  const sub1 = await controller.submitPrompt("  Review attached spec\n", "steer");
  assert.equal(sub1.restoreText, "  Review attached spec\n");
  assert.equal(controller.store.getSnapshot().draft.media.getSnapshot().files.length, 1, "attachment restored on uncertain failure");
  const firstSubmitCall = calls.findLast(c => c.path.includes("session/submit"));
  assert.deepEqual(firstSubmitCall.payload.input.content, [
    { kind: "text", text: "  Review attached spec\n" },
    { kind: "file", file: { id: "file_123", name: "spec.md", bytes: 512 } },
  ]);
  assert.equal(firstSubmitCall.payload.input.sandbox, null, "submissions defer to the saved Session policy");

  submitOutcomeMode = "ok";
  const next = {model:{deployment:"fixture",model:"second"},reasoning_effort:null};
  controller.store.setState(s => ({...s, turnModelOverride:next}));
  const sub2 = await controller.submitPrompt("  Review attached spec\n");
  assert.equal(sub2.restoreText, undefined);
  const secondSubmitCall = calls.findLast(c => c.path.includes("session/submit"));
  assert.deepEqual(secondSubmitCall.payload.input, firstSubmitCall.payload.input);
  assert.equal(secondSubmitCall.payload.input.delivery, "steer");
  assert.equal(controller.store.getSnapshot().turnModelOverride, next);

  // 5. MessageFeedback conflict reconciles rating and version from server `current`!
  feedbackOutcomeMode = "conflict";
  const answer = controller.store.getSnapshot().entries.find(e => e.effectId === "eff-1");
  const editor = controller.primaryView.feedbackFor(answer);
  assert.equal(await editor.read(), null);
  const conflict = await editor.change(null, { rating: "positive", category: "task-result", note: "  clear  " });
  assert.equal(conflict.status, "conflict");
  assert.deepEqual(calls.findLast(c => c.path.includes("change-message-feedback")).payload.input, {
    message_seq: answer.factSeq, if_version: null, value: {rating: "positive", category: "task-result", note: "  clear  "},
  });
  const assistantEntry = controller.store.getSnapshot().entries.find(e => e.effectId === "eff-1");
  assert.equal(assistantEntry, answer, "a rating does not replace the transcript row");
  assert.deepEqual(controller.primaryView.feedbackFor(answer).current(), {rating:"negative",version:9});
  const write = controller.prepareSessionFeedback(controller.store.getSnapshot().activeSessionId, "other","  header  ");
  await assert.rejects(write(), /Reply lost/);
  await write();
  const saved = calls.filter(call=>call.path.includes("session/append-plugin-records"));
  assert.equal(saved.length,2);
  assert.deepEqual(saved[0].payload,saved[1].payload);
  assert.deepEqual(saved[1].payload.input.records[0].payload,{category:"other",text:"header"});
  assert(!("checkpoint" in saved[0].payload.input));
  await controller.selectSession("another");
  assert.equal(await editor.change(conflict.current, null), null);
});

test("WorkbenchController parses rsi_pty_protocol Reply::Attached / Reply::Output and workspace review replies", async () => {
  const calls = [];
  const subRequests = [];
  const fakeMux = {
    connected: true,
    hostEpoch: "epoch-pty",
    deviceId: "dev-pty",
    onStatusChange: () => () => {},
    ensureHostEpoch: async () => "epoch-pty",
    bootstrapIdentity: async () => ({ deviceId: "dev-pty", hostEpoch: "epoch-pty" }),
    connect: async () => {},
    close: () => {},
    subscribe: (path, payload, handlers) => {
      subRequests.push({ path, payload, handlers });
      if (path.includes("session/terminal-output")) {
        queueMicrotask(() => handlers.onItem({
          target:payload.target,
          body: {terminal:{id:"term-live-1"}, attachment:"att-live-1", stream_epoch:2,
            reset:false, cursor:0, next_cursor:17},
        }, new TextEncoder().encode("isolated-pty-ok\r\n")));
      }
      return () => { subRequests.at(-1).stopped = true; };
    },
    call: async (path, payload) => {
      calls.push({ path, payload });
      if (path.includes("/session/conversation-history/")) return {
        target:payload.target, body:{entries:[], durable_control_seq:0, durable_seq:0, running:false},
        coordinates:{location:{kind:"local"}, path:"/work/repo"},
      };
      if (path.includes("session/terminal-shells/1/read")) {
        return {target:payload.target,body:{location:{kind:"local"},sandbox:"workspace-write",program:"bash",
          arguments:[],cwd:"/workspace",shells:[{id:"bash",label:"Bash",program:"bash",arguments:[],is_default:true}],bindings:[]}};
      }
      if (path.includes("session/terminal-input/2/mutation")) {
        const { target, epoch, sequence, bytes } = decodeTerminalInput(payload);
        return {target, body: {
          type: "input", value: {epoch, sequence, result: {state: "accepted", bytes: bytes.length}},
        }};
      }
      if (path.includes("session/terminal/5/mutation") && payload.input.type === "close_key") {
        return {target: payload.target, body: {type: "done"}};
      }
      if (path.includes("session/terminal/5/mutation") && payload.input.type === "create") {
        assert.deepEqual(payload.input.size, { columns: 80, rows: 24 });
        return {
          target: payload.target,
          body: {
            type: "attached",
            value: {
              id: "att-live-1",
              stream_epoch: 2,
              terminal: {
                id: "term-live-1",
                controller: "att-live-1",
                controller_epoch: 3,
                size: { rows: 24, columns: 80 },
                phase: { state: "running" },
              },
            },
          },
        };
      }
      if (path.includes("workspace_review/latest")) {
        return {kind:"summaries", items:[{id:"b".repeat(32),phase:"complete",changed_files:1,omissions:[]}], next:null};
      }
      if (path.includes("workspace_review/files")) {
        return {kind:"files",files:[{path:"card.txt", added:1, removed:1}], has_more:false};
      }
      if (path.includes("workspace_review/diff")) {
        const text = "@@ -1,1 +1,1 @@\n-before\n+after · 界\n";
        return {kind:"diff", text, has_more:false, next_offset:Buffer.byteLength(text)};
      }
      return {};
    },
  };

  const controller = new WorkbenchController(fakeMux);
  await controller.selectSession("sess_pty");

  const opened = await controller.openTerminal(80, 24);
  assert.equal(opened, true);
  assert.equal(controller.getActiveTerminalScreen().readVisibleText(), "isolated-pty-ok");
  const subscription = subRequests.find(s => s.path.includes("terminal-output"));
  assert.equal(subscription.payload.input.format, "binary");
  assert.equal(subscription.payload.input.stream_epoch, 2);
  await controller.sendTerminalBytes(new TextEncoder().encode("echo ready\r"));
  const sent = decodeTerminalInput(calls.find(call => call.path.includes("terminal-input")).payload);
  assert.equal(new TextDecoder().decode(Uint8Array.from(sent.bytes)), "echo ready\r");

  await controller.loadDiffReview({kind: "open", path: "card.txt"});
  const snap = controller.store.getSnapshot();
  assert.equal(snap.reviewFiles.length, 1);
  assert.equal(snap.reviewFiles[0]?.path, "card.txt");
  assert.equal(snap.reviewHunks.length, 1);
  assert.ok(snap.reviewHunks[0]?.lines.some(l => l.text === "after · 界"));

  // Split ANSI CSI / OSC / keypad sequences across OutputPage boundaries must strip cleanly without leaking `\x1b` boxes!
  const ansi = new AnsiText();
  let output = "";
  const add = text => { output += text; };
  ansi.write("\x1b[?25h\x1b[m\x1b[H\x1b[J\x1b>\x1b]0;untrusted-title\x07\x1b[?20", add);
  assert.equal(output, "");
  ansi.write("04hbash-5.3$ isolated-pty-ok · 界\r\n", add);
  assert.equal(output, "bash-5.3$ isolated-pty-ok · 界\n");
  assert.equal(subRequests.filter(s => s.path.includes("terminal-output")).length, 1);
  const later = {target:subscription.payload.target, body:{terminal:{id:"term-live-1"}, attachment:"att-live-1",
    stream_epoch:2, reset:false, cursor:17, next_cursor:20}};
  subscription.handlers.onItem(later, new TextEncoder().encode("界"));
  assert.equal(controller.getActiveTerminalScreen().readVisibleText(), "isolated-pty-ok\n界");
  await controller.closeTerminalTab(controller.activeTerminalKey);
  fakeMux.call = async () => {
    throw new MuxCallError("domain", "Domain operation failed: terminal", {
      code: "terminal", error: {type:"unavailable", message:"terminal shell is unavailable on its target"},
    });
  };
  assert.equal(await controller.openTerminal(), false);
  assert.equal(controller.store.getSnapshot().lastError, "terminal shell is unavailable on its target");
});

test("SlotRegistry isolates multi-instance contributions and invalidates stale action tokens on session switch", () => {
  const slots = new SlotRegistry();
  slots.setActiveSession("session-A");

  const validTokens = [];
  slots.register({
    id: "plugin.action",
    slot: "conversation.composer.toolbar",
    pluginId: "sample-plugin",
    order: 10,
    render: (_el, ctx) => {
      validTokens.push({ instanceId: ctx.instanceId, check: ctx.isActionValid });
    },
  });

  const fakeContainer = () => ({
    replaceChildren() {},
    appendChild() {},
  });

  const contrib = slots.contributionsFor("conversation.composer.toolbar")[0];
  assert.ok(contrib);
  const unmount1 = slots.mountContribution(contrib, fakeContainer(), "toolbar-1");
  const unmount2 = slots.mountContribution(contrib, fakeContainer(), "toolbar-2");

  assert.equal(validTokens.length, 2);
  assert.equal(validTokens[0].check(), true);
  assert.equal(validTokens[1].check(), true);

  unmount1();
  assert.equal(validTokens[0].check(), false);
  assert.equal(validTokens[1].check(), true);

  slots.setActiveSession("session-B");
  assert.equal(validTokens[1].check(), false);
  unmount2();
});

test("sanitizeLinkHref blocks javascript: and data: URIs while admitting https: and mailto:", () => {
  assert.equal(sanitizeLinkHref("javascript:alert(1)"), null);
  assert.equal(sanitizeLinkHref("data:text/html,<script>alert(1)</script>"), null);
  assert.equal(sanitizeLinkHref("https://example.com/docs"), "https://example.com/docs");
  assert.equal(sanitizeLinkHref("mailto:dev@example.com"), "mailto:dev@example.com");
});

test("compiled workbench modules link and the classic workers run in their own realms", async () => {
  const { mkdir, mkdtemp, rm, writeFile } = await import("node:fs/promises");
  const { tmpdir } = await import("node:os");
  const { dirname, join } = await import("node:path");
  const { pathToFileURL } = await import("node:url");

  const temp = await mkdtemp(join(tmpdir(), "rsi-web-esm-link-"));
  try {
    const files = await compileOwnedWorkbenchAssets();
    for (const [rel, buf] of files) {
      const dest = join(temp, rel);
      await mkdir(dirname(dest), { recursive: true });
      await writeFile(dest, buf);
    }
    for (const [rel] of files) {
      if (!rel.endsWith(".js") || rel === "assets/main.js") continue;
      if (["assets/preview-layout.js", "assets/preview-xls.js", "assets/chat-import.js"].includes(rel)) {
        const { runInNewContext } = await import("node:vm");
        let result;
        const self = {postMessage: message => { result = message; }};
        runInNewContext(files.get(rel).toString(), { self, URL, TextEncoder, TextDecoder, Uint8Array, ArrayBuffer });
        if (rel === "assets/chat-import.js") {
          await self.onmessage({data: {file: new Blob(["invalid"]) }});
          assert.equal(result.error, "invalid");
          continue;
        }
        if (rel === "assets/preview-layout.js") {
          self.onmessage({data: {id:42,format:"xlsx",bytes:new Uint8Array()}});
          assert.equal(result.id,42);
          assert(result.error);
          continue;
        }
        self.onmessage({data: {format: "xls", bytes: new TextEncoder().encode("cell,7")}});
        assert.equal(result.error, "invalid");
        continue;
      }
      const mod = await import(pathToFileURL(join(temp, rel)).href);
      assert.ok(mod && typeof mod === "object", `linked ${rel}`);
    }
  } finally {
    await rm(temp, { recursive: true, force: true });
  }
});
test("attached submissions use only the session ID across draft promotion", async () => {
  const calls = [];
  const controller = new WorkbenchController({
    onStatusChange: () => () => {},
    call: async (path, req) => { calls.push({path, req}); return {}; },
    callRaw: async (path, req) => { calls.push({path, req}); throw Error("Unexpected attachment"); },
  });
  controller.store.setState(s => ({...s, activeSessionId:"session", historyLoaded:true}));
  const attachmentCount = () => calls.filter(c => c.path.includes("/session/attach/")).length;
  await controller.submitPrompt("Second turn");
  assert.equal(attachmentCount(), 0);
  assert.equal(calls[0].req.target, "session");
  await controller.cancelActiveTurn();
  assert.equal(calls.find(c => c.path.includes("/cancel/")).req.target, "session");
  await controller.submitPrompt("Promote this draft");
  assert.equal(calls.filter(c => c.path.includes("/submit/")).at(-1).req.target, "session");
  assert.equal(attachmentCount(), 0);
});

async function verifyFirstSend(openNewSession, location = {kind:"local"}) {
  const coordinates = {location, path:"/ws/checkout"};
  const observed = [];
  const calls = [];
  const creation = Promise.withResolvers();
  const history = Promise.withResolvers();
  const reading = Promise.withResolvers();
  let id;
  const controller = new WorkbenchController({
    onStatusChange: () => () => {},
    close() {},
    callRaw(path) { calls.push(path); throw Error("Unexpected raw request"); },
    async call(path, request) {
      const op = path.split("/").at(-3);
      calls.push(op);
      if (op === "create") {
        id = request.session_id;
        await creation.promise;
        return {creation:request, draft:{revision:0, header:{session_id:id, coordinates, creation_cwd:"/ws"}}};
      }
      if (op === "submit") {
        assert.equal(request.target, id);
        return {target:id, body:{session_id:id, message_id:request.input.message_id}};
      }
      if (op === "conversation-history") {
        assert.equal(request.target, id);
        reading.resolve();
        return history.promise;
      }
      if (op === "cancel") assert.equal(request.target, id);
      return {body:null};
    },
  });
  const ws = {id:"ws", name:"Workspace", location, path:"/ws"};
  controller.store.setState(s => ({...s, workspaces:[ws], activeWorkspaceId:"ws", activeWorkspace:ws}));
  const stop = controller.store.subscribe(() => {
    const state = controller.store.getSnapshot();
    if (state.activeSessionId && !observed.length) {
      observed.push([state.activeSessionId, controller.localSessionWorkspace, state.activeWorkspace]);
    }
  });
  const draft = controller.store.getSnapshot().draft;
  const opening = openNewSession ? controller.startNewSession("ws") : undefined;
  const sending = controller.submitPrompt("First message");
  creation.resolve();
  await opening;
  await reading.promise;
  stop();
  assert.deepEqual(observed, [[id, location.kind === "local" ? "/ws/checkout" : undefined, coordinates]]);
  assert.deepEqual(calls, ["create", "submit", "conversation-history"]);
  assert.equal(controller.store.getSnapshot().draft, draft);
  assert.deepEqual(controller.store.getSnapshot().inbox.admitting.map(row => row.preview), ["First message"]);
  await controller.cancelActiveTurn();
  assert.equal(calls.at(-1), "cancel");
  const echo = controller.store.getSnapshot().inbox.admitting[0];
  history.resolve({target:id, body:{durable_control_seq:0, durable_seq:0, running:false, entries:[]}});
  assert.deepEqual(await sending, {});
  assert.deepEqual(controller.store.getSnapshot().inbox.admitting, [echo]);
  controller.dispose();
}

test("a new composer submits by ID before opening history and keeps its message visible until history arrives", () => verifyFirstSend(false));
test("a first send during New Session joins the pending creation and opens history once", () => verifyFirstSend(true));

test("an SSH first send never offers the remote checkout to local applications", () =>
  verifyFirstSend(false, {kind:"ssh", target:"build"}));

test("quote-only drafts return to the right composer when a pending message fails", async () => {
  const sent = [];
  const result = Promise.withResolvers();
  const controller = new WorkbenchController({
    onStatusChange() {},
    async call(path, {input}) {
      if (path.includes("/session/submit/")) {
        sent.push(input.content);
        await result.promise;
      }
      return {};
    },
  });
  controller.refreshWorkspacePlugins = async () => {};
  const workspaces = ["a", "b"].map(id => ({id, name:id, path:"/"+id, location:{kind:"local"}}));
  controller.store.setState(s => ({...s, workspaces}));
  controller.selectWorkspace("a", "blank");
  controller.store.setState(s => ({...s, activeSessionId:"session", historyLoaded:true}));
  const original = controller.store.getSnapshot().draft;
  original.quotes.push("First", "Second");
  const reply = controller.submitPrompt("");
  assert.deepEqual(sent, [[{kind:"text", text:"> First\n\n> Second"}]]);
  assert.deepEqual(original.quotes, []);
  original.quotes.push("Third");
  controller.selectWorkspace("b", "blank");
  result.reject(new Error("rejected"));
  assert.equal((await reply).restoreText, "");
  assert.deepEqual(controller.store.getSnapshot().draft.quotes, []);
  assert(controller.hasUnsentDrafts());
  controller.selectWorkspace("a", "blank");
  assert.deepEqual(controller.store.getSnapshot().draft.quotes, ["First", "Second", "Third"]);
  assert.equal(original.text, "");
});

test("sign-out checks unsent content in active and parked drafts at the time of the action", () => {
  const controller = new WorkbenchController({onStatusChange() {}});
  controller.refreshWorkspacePlugins = async () => {};
  const workspaces = ["a", "b"].map(id => ({id, name:id, path:"/"+id, location:{kind:"local"}}));
  controller.store.setState(s => ({...s, workspaces}));
  controller.selectWorkspace("a", "blank");
  const a = controller.store.getSnapshot().draft;
  a.error = "unavailable";
  a.preset = {id:"fixture", name:"Fixture"};
  assert.equal(controller.hasUnsentDrafts(), false);
  a.text = "Still editing";
  assert(controller.hasUnsentDrafts());
  controller.selectWorkspace("b", "blank");
  assert(controller.hasUnsentDrafts());
  a.text = "";
  assert.equal(controller.hasUnsentDrafts(), false);
  a.media.setState({files:[], uploading:1});
  assert(controller.hasUnsentDrafts());
  a.media.setState({files:[{name:"notes.txt"}], uploading:0});
  assert(controller.hasUnsentDrafts());
  a.media.setState({files:[], uploading:0});
  assert.equal(controller.hasUnsentDrafts(), false);
  a.references.setState([{session_id:"other"}]);
  assert(controller.hasUnsentDrafts());
  a.references.setState([]);
  a.submitting++;
  assert(controller.hasUnsentDrafts());
  a.submitting--;
  assert.equal(controller.hasUnsentDrafts(), false);
});

test("pressure drops settled empty composers and offers intact unsent work in visit order", async () => {
  const controller = new WorkbenchController({onStatusChange() {}});
  controller.refreshWorkspacePlugins = async () => {};
  const workspaces = Array.from({length:67}, (_, i) =>
    ({id:String(i), name:"Workspace "+i, path:"/"+i, location:{kind:"local"}}));
  controller.store.setState(s => ({...s, workspaces}));
  const choose = i => {
    controller.selectWorkspace(String(i), "blank");
    return controller.store.getSnapshot().draft;
  };
  const empty = choose(0);
  empty.submitting++;
  const first = choose(1);
  first.retry = {input:{message_id:"unknown"}};
  const attachment = choose(2);
  attachment.media.setState({files:[{id:"published",name:"image.png"}],uploading:0});
  const source = choose(3);
  source.references.setState([{sourceSessionId:"other"}]);
  const quote = choose(4);
  quote.quotes.push("keep");
  const command = choose(5);
  command.uncertainCommand = {requestId:"pending"};
  empty.submitting--;
  for (let i = 6; i <= 64; i++) choose(i).text = "note "+i;
  assert.equal(controller.inactiveDraftReview(), undefined);
  assert.equal(controller.hasRetainedWorkspaceDraft("0"), false);
  choose(65).text = "last";
  assert.equal(controller.inactiveDraftReview().count, 64);
  choose(66);
  assert.equal(controller.inactiveDraftReview().count, 65);
  for (const original of [first, attachment, source, quote, command]) {
    await controller.inactiveDraftReview().open();
    assert.equal(controller.store.getSnapshot().draft, original);
  }
  assert.equal(first.retry.input.message_id, "unknown");
  assert.equal(attachment.media.getSnapshot().files[0].id, "published");
  assert.equal(source.references.getSnapshot()[0].sourceSessionId, "other");
  assert.deepEqual(quote.quotes, ["keep"]);
  assert.equal(command.uncertainCommand.requestId, "pending");
  assert.equal(choose(6).text, "note 6");
  assert.equal(choose(65).text, "last");
});

test("discarding an old preview URL leaves the published attachment ready to submit", async t => {
  const revoked = [];
  let created = 0;
  t.mock.method(URL,"createObjectURL",() => "blob:draft/" + ++created);
  t.mock.method(URL,"revokeObjectURL",url => revoked.push(url));
  mockUpload(t, async () => Response.json({id:created.toString(16).padStart(64, "0"), name:"sample.png", bytes:3}));
  const controller = new WorkbenchController({
    bootstrapIdentity:async () => ({hostEpoch:"fixture",deviceId:"device"}),onStatusChange() {},close() {},
  });
  const files = controller.store.getSnapshot().draft.media;
  for (let i = 0; i < 64; i++) {
    const file = await controller.attachFile(new File(["one"],"sample.png"));
    assert.equal(controller.draftImageUrl(file,"if-room"),"blob:draft/" + (i + 1));
  }
  const last = await controller.attachFile(new File(["one"],"sample.png"));
  assert.equal(controller.draftImageUrl(last,"if-room"), undefined);
  assert.equal(created,64);
  assert.equal(controller.draftImageUrl(last), "blob:draft/65");
  assert.deepEqual(revoked, ["blob:draft/1"]);
  assert.equal(files.getSnapshot().files.length,65);
  const oldest = files.getSnapshot().files[0];
  assert.equal(oldest.id, "0".repeat(64));
  assert.equal(controller.getAttachmentPreviewUrl(oldest.id), null);
  assert.equal(controller.draftImageUrl(oldest), "blob:draft/66");
  assert.equal(controller.draftImageUrl(oldest), "blob:draft/66");
  controller.removePendingAttachment(oldest);
  assert.equal(controller.draftImageUrl(oldest), null);
  const remaining = files.getSnapshot().files[0];
  controller.dispose();
  assert.equal(controller.draftImageUrl(remaining), null);
  assert.equal(revoked.length, 66);
});

test("leaving a pending New Session keeps the edited draft with its workspace", async () => {
  const creation = Promise.withResolvers();
  const controller = new WorkbenchController({
    onStatusChange: () => () => {},
    async call(path, request) {
      assert.match(path, /session\/create\//);
      await creation.promise;
      return {creation:request, draft:{revision:0, header:{session_id:request.session_id, coordinates:{location:{kind:"local"},path:"/a"}}}};
    },
  });
  controller.refreshWorkspacePlugins = async () => {};
  const workspaces = ["a", "b"].map(id => ({id, name:id, path:"/"+id, location:{kind:"local"}}));
  controller.store.setState(s => ({...s, workspaces}));
  controller.selectWorkspace("a", "blank");
  const opening = controller.startNewSession("a");
  controller.store.getSnapshot().draft.text = "Typed during creation";
  controller.selectWorkspace("b", "blank");
  creation.resolve();
  await opening;
  assert.equal(controller.localSessionWorkspace, undefined);
  assert.equal(controller.store.getSnapshot().activeWorkspaceId, "b");
  assert.equal(controller.store.getSnapshot().draft.text, "");
  controller.selectWorkspace("a", "blank");
  assert.equal(controller.store.getSnapshot().draft.text, "Typed during creation");
});

test("a late create failure returns the first prompt and its error to the originating workspace", async () => {
  const creation = Promise.withResolvers();
  const controller = new WorkbenchController({
    onStatusChange: () => () => {},
    call: async path => {
      if (path.includes("/create/")) return creation.promise;
      return {};
    },
  });
  controller.refreshWorkspacePlugins = async () => {};
  const workspaces = ["a","b"].map(id => ({id, name:id, path:"/"+id, location:{kind:"local"}}));
  controller.store.setState(s => ({...s, workspaces}));
  controller.selectWorkspace("a","blank");
  const sending = controller.submitPrompt("For workspace A");
  controller.selectWorkspace("b","blank");
  creation.reject(Error("Workspace A unavailable"));
  assert.deepEqual(await sending, {restoreText:"For workspace A"});
  assert.equal(controller.store.getSnapshot().lastError, null);
  controller.selectWorkspace("a","blank");
  assert.equal(controller.store.getSnapshot().draft.text, "For workspace A");
  assert.equal(controller.store.getSnapshot().lastError, "Workspace A unavailable");
});

test("a lost submit receipt recovers the accepted conversation in one history read", async () => {
  for (const kind of ["outcome_unknown", "domain"]) {
    const calls = [];
    let messageId;
    const controller = new WorkbenchController({
      onStatusChange: () => () => {},
      close() {},
      callRaw: async path => { calls.push(path); throw Error("Unexpected raw request"); },
      async call(path, {target, input}) {
        calls.push(path);
        if (path.includes("/submit/")) {
          messageId = input.message_id;
          throw new MuxCallError(kind, "Reply lost", {code:"message_outcome_unknown", session:"session", message:messageId});
        }
        if (path.includes("/message-status/")) {
          assert.equal(input, messageId);
          assert.equal(target, "session");
          return {target, body:{session_id:"session", message_id:messageId}};
        }
        if (path.includes("/conversation-history/")) {
          assert.equal(target, "session");
          return {target:"session", body:{
            durable_control_seq: 0,
            durable_seq:1, running:true,
            entries:[{turn_id:"claimed", role:"user", fact_seq:1, message_id:messageId, text:"Accepted once"}],
          }};
        }
        return {body:null};
      },
    });
    controller.store.setState(s => ({...s, activeSessionId:"session", historyLoaded:kind === "domain"}));
    assert.deepEqual(await controller.submitPrompt("Accepted once"), {});
    assert.equal(calls.filter(path => path.includes("/attach/")).length, 0);
    assert.deepEqual(calls.filter(path => /\/(submit|message-status|conversation-history)\//.test(path))
      .map(path => path.split("/").at(-3)), ["submit", "message-status", "conversation-history"]);
    const {historyLoaded, entries} = controller.store.getSnapshot();
    assert.equal(historyLoaded, true);
    assert.deepEqual(entries.map(e => [e.id, e.text]), [["user-1", "Accepted once"]]);
    controller.dispose();
  }
});

test("an inconclusive message status preserves the original ID for an explicit retry", async () => {
  for (const status of ["missing identity", "another session", "another message", "unavailable"]) {
    const submissions = [];
    const controller = new WorkbenchController({
      onStatusChange: () => () => {},
      close() {},
      async call(path, {target, input}) {
        if (path.includes("/submit/")) {
          submissions.push(input.message_id);
          if (submissions.length === 1) throw new MuxCallError("outcome_unknown", "Reply lost");
        }
        if (path.includes("/message-status/")) {
          if (status === "unavailable") throw new MuxCallError("domain", "Shutting down", {code:"shutting_down"});
          if (status === "missing identity") return {target, body:{state:"pending"}};
          return {target, body:{session_id:status === "another session" ? "other" : "session",
            message_id:status === "another message" ? "other" : input}};
        }
        return {};
      },
    });
    controller.store.setState(s => ({...s, activeSessionId:"session", historyLoaded:true}));
    assert.deepEqual(await controller.submitPrompt("Try again"), {restoreText:"Try again"}, status);
    assert.equal(submissions.length, 1);
    assert.deepEqual(await controller.submitPrompt("Try again"), {});
    assert.deepEqual(submissions, [submissions[0], submissions[0]], status);
    controller.dispose();
  }
});

test("uncertain submissions keep the original message only for matching attachment references", async () => {
  const inputs = [];
  const controller = new WorkbenchController({
    onStatusChange: () => () => {}, close() {},
    async call(path, {input}) {
      if (path.includes("/session/submit/")) {
        inputs.push(input);
        if (inputs.length < 3) throw new MuxCallError("outcome_unknown", "Reply lost");
      }
      return {};
    },
  });
  controller.store.setState(s => ({...s, activeSessionId:"session", historyLoaded:true}));
  const media = controller.store.getSnapshot().draft.media;
  const file = {id:"a".repeat(64), name:"first.txt", bytes:3};
  for (const name of [file.name, file.name, "renamed.txt"]) {
    media.setState({files:[{...file, name}], uploading:0});
    await controller.submitPrompt("Check");
  }
  assert.deepEqual(inputs[1], inputs[0]);
  assert.notEqual(inputs[2].message_id, inputs[0].message_id);
  assert.deepEqual(inputs[2].content[1].file, {...file, name:"renamed.txt"});
  controller.dispose();
});

test("a recent-page refresh follows the saved directory without resetting a running turn", async () => {
  const controller = new WorkbenchController({
    onStatusChange: () => () => {},
    call: async () => ({entries: [{
      session: "sess_a", path: "/original", location: {kind: "local"}, metadata:{title:null},
      working_directory: "/moved/文档", last_activity_ms: "42", workspace:null,
    }], next:null}),
  });
  controller.store.setState(s => ({...s, activeSessionId: "sess_a", activeSessionRunning: true}));
  await controller.refreshRecentSessions();
  const state = controller.store.getSnapshot();
  assert.equal(state.activeSessionRunning, true);
  assert.equal(state.sessions[0].cwd, "/moved/文档");
});

test("a rejected message leaves the selected session's observed running state intact", async () => {
  for (const running of [false, true]) {
    const reply = Promise.withResolvers();
    const controller = new WorkbenchController({
      onStatusChange:() => () => {}, close() {},
      call(path) { return path.includes("/session/submit/") ? reply.promise : Promise.resolve({}); },
    });
    controller.store.setState(s => ({...s, activeSessionId:"session", historyLoaded:true, activeSessionRunning:running}));
    const sending = controller.submitPrompt("Follow up", "next_turn");
    const pending = controller.store.getSnapshot();
    assert.equal(pending.entries.length, 0);
    assert.equal(pending.inbox[running ? "queue" : "admitting"][0].preview, "Follow up");
    reply.reject(new MuxCallError("domain", "Submission rejected"));
    assert.deepEqual(await sending, {restoreText:"Follow up"});
    assert.deepEqual(controller.store.getSnapshot().inbox[running ? "queue" : "admitting"], []);
    assert.equal(controller.store.getSnapshot().activeSessionRunning, running, "rejection preserves existing activity");
    assert.equal(pending.activeSessionRunning, running, "an optimistic echo cannot start a turn");
    controller.dispose();
  }
});

test("a stop receipt keeps the observed turn active and a late rejection stays with its session", async () => {
  const receipt = Promise.withResolvers();
  let reply = receipt.promise;
  const controller = new WorkbenchController({
    onStatusChange: () => () => {}, close() {},
    call(path, req) {
      assert.ok(path.includes("/session/cancel/"));
      assert.equal(req.target, "first");
      assert.deepEqual(req.input.target, {kind:"session", id:{keep_inbox:true}});
      return reply;
    },
  });
  controller.store.setState(s => ({...s, activeSessionId:"first", activeSessionRunning:true}));
  const pending = controller.cancelActiveTurn();
  receipt.resolve({target:"first",body:{accepted:true, already_terminal:false}});
  await pending;
  assert.equal(controller.store.getSnapshot().activeSessionRunning, true);
  const rejected = Promise.withResolvers();
  reply = rejected.promise;
  const late = controller.cancelActiveTurn();
  controller.store.setState(s => ({...s, activeSessionId:"second"}));
  rejected.reject(new MuxCallError("domain", "Stop failed on first"));
  await late;
  assert.equal(controller.store.getSnapshot().lastError, null);
  controller.dispose();
});

test("an uncertain pin refreshes the directory without replaying or setting a display title", async () => {
  const writes = [];
  const entry = {session:"pinned",metadata:{title:"First prompt",pinned:true,archived:false},path:"/repo",location:{kind:"local"}};
  const controller = new WorkbenchController({
    onStatusChange: () => () => {},
    async call(path, request) {
      if (path.includes("/pin/")) {
        writes.push(request);
        throw new MuxCallError("outcome_unknown", "Reply lost");
      }
      return {pins:[{status:"available",entry}], entries:[], next:null, metadata_revision:"3"};
    },
  });
  await assert.rejects(controller.setSessionPin("pinned", true), /Reply lost/);
  assert.deepEqual(writes, [{session:"pinned",pinned:true}]);
  const [item] = controller.store.getSnapshot().sessions;
  assert.equal(item.pinned, true);
  assert.equal(item.title, "First prompt");
});

test("archiving confirms active work for its original target and archived search skips pins", async () => {
  const calls = [];
  const activity = [{kind:"turn"}, {kind:"schedule", items:[{id:"later",label:"Review notes"}]}];
  const controller = new WorkbenchController({
    onStatusChange: () => () => {},
    async call(path, req) {
      calls.push({path, req});
      if (path.includes("/archive/")) {
        if (req.action === "archive") throw new MuxCallError("domain", "Running", activity);
        return {session:req.session, metadata:{archived:req.action !== "restore", title:"Before", pinned:false}};
      }
      return {entries:[], next:null, metadata_revision:"5", can_archive:true};
    },
  });
  controller.store.setState(s => ({...s, activeSessionId:"A", activeSummary:{sessionId:"A",title:"Before"}}));
  assert.deepEqual(await controller.archiveSession("A","archive"), activity);
  assert.equal(calls.length, 1);
  controller.store.setState(s => ({...s, activeSessionId:"B", activeSummary:{sessionId:"B",title:"After"}}));
  assert.equal(await controller.archiveSession("A","stop_and_archive"), null);
  assert.equal(controller.store.getSnapshot().activeSessionId, "B");
  assert.deepEqual(calls[1].req, {session:"A", action:"stop_and_archive"});
  calls.length = 0;
  await controller.searchConversations("", null, new AbortController().signal, true);
  assert.equal(calls.length, 1);
  assert.equal(calls[0].req.filter.archived, true);
  await controller.archiveSession("A","restore");
  assert.deepEqual(calls[1].req, {session:"A", action:"restore"});
  assert.equal(controller.store.getSnapshot().activeSessionId, "B");
});

test("only a changed directory missing the active Session checks its exact archive state", async () => {
  const selected = {session:"A",metadata:{title:"Selected",archived:false,pinned:false},path:"/repo",location:{kind:"local"}};
  const late = Promise.withResolvers();
  const started = Promise.withResolvers();
  let entries = [selected], revision = "1", archived = false;
  const requests = [];
  const controller = new WorkbenchController({
    onStatusChange:() => () => {},
    async call(path, request) {
      if (path.includes("/query/")) return {entries, next:null, metadata_revision:revision, can_archive:true};
      assert.match(path,/summaries\/6\/read$/);
      requests.push(request.sessions);
      if (revision === "4") {
        started.resolve();
        await late.promise;
      }
      return {entries:[{...selected,metadata:{...selected.metadata, archived}}]};
    },
  });
  const refresh = () => controller.refreshRecentSessions();
  const state = () => controller.store.getSnapshot();
  controller.store.setState(s => ({...s,activeSessionId:"A"}));
  await refresh();
  entries = [];
  await refresh();
  assert.deepEqual(requests,[]);
  revision = "2";
  await refresh();
  assert.equal(state().activeSummary.archived,false);
  archived = true;
  revision = "3";
  await refresh();
  await refresh();
  assert.equal(state().activeSummary.archived,true);
  assert.deepEqual(state().sessions,[]);
  assert.deepEqual(requests,[["A"],["A"]]);
  revision = "4";
  const oldPage = refresh();
  await started.promise;
  const activeSummary = {sessionId:"B",title:"Next"};
  controller.store.setState(s => ({...s,activeSessionId:"B",activeSummary}));
  late.resolve();
  await oldPage;
  assert.equal(state().activeSummary,activeSummary);
});

test("only a definitive off-page absence closes its conversation and keeps its unsent draft for a later return", async t => {
  let revision = 0;
  let unavailable = null;
  const late = Promise.withResolvers();
  const waiting = Promise.withResolvers();
  const controller = new WorkbenchController({
    onStatusChange:() => () => {}, subscribe:() => () => {}, close(){},
    async call(path, {target,sessions}) {
      if (path.includes("/conversation-history/")) return {target,body:{
        durable_seq:1, durable_control_seq:0, running:false, is_root:true, entries:[],
      }};
      if (path.includes("/query/")) return {entries:[], next:null, metadata_revision:String(++revision), can_archive:true};
      if (!path.includes("/summaries/")) return {};
      if (revision === 1) throw Error("Disconnected");
      if (revision === 2) return {entries:[]};
      if (revision === 3) {
        waiting.resolve();
        await late.promise;
      }
      return {entries:sessions.map(session => session === unavailable ? null : {
        session, metadata:{title:session,archived:false},path:"/repo",location:{kind:"local"},
      })};
    },
  });
  t.after(() => controller.dispose());
  const state = () => controller.store.getSnapshot();
  const closed = [];
  await controller.selectSession("A");
  state().draft.text = "Saved for A";
  const side = controller.openSessionView(undefined,"side", id => {
    closed.push(id);
    side.dispose();
  });
  side.store.getSnapshot().draft.text = "Saved for side";
  await controller.refreshRecentSessions();
  await controller.refreshRecentSessions();
  assert.equal(state().activeSessionId,"A");
  assert.equal(state().lastError,null);
  assert.deepEqual(closed,[]);
  unavailable = "A";
  const superseded = controller.refreshRecentSessions();
  await waiting.promise;
  await controller.selectSession("B");
  late.resolve();
  await superseded;
  assert.equal(state().activeSessionId,"B");
  assert.equal(state().lastError,null);
  await controller.selectSession("A");
  await controller.refreshRecentSessions();
  assert.equal(state().activeSessionId,null);
  assert.equal(state().draft.text,"");
  assert.equal(state().activeSummary,undefined);
  assert.equal(state().lastError,"This conversation is unavailable. Choose a workspace to start a new one.");
  assert.deepEqual(closed,[]);
  unavailable = "side";
  await controller.refreshRecentSessions();
  assert.deepEqual(closed,["side"]);
  unavailable = null;
  await controller.selectSession("A");
  assert.equal(state().draft.text,"Saved for A");
  const reopened = controller.openSessionView(undefined,"side");
  assert.equal(reopened.store.getSnapshot().draft.text,"Saved for side");
});

test("off-page side chats and their children share one exact archive read per directory change", async t => {
  const entry = (session, archived = false) => ({
    session, metadata:{title:session, archived, pinned:false}, path:"/repo", location:{kind:"local"},
  });
  const reads = [];
  let entries = [entry("visible")], revision = "1", owner = true;
  const controller = new WorkbenchController({
    connected:true, subscribe:() => () => {}, onStatusChange:() => () => {}, close(){},
    async call(path, {target,sessions}) {
      if (path.includes("/conversation-history/")) return {target,body:{
        durable_seq:1, durable_control_seq:0, running:false, is_root:target === "side", entries:[],
      }};
      if (path.includes("/query/")) return {entries, next:null, metadata_revision:revision, can_archive:owner};
      assert.match(path,/summaries\/6\/read$/);
      reads.push(sessions);
      return {entries:sessions.map(id => entry(id,true))};
    },
  });
  t.after(() => controller.dispose());
  controller.store.setState(s => ({...s,activeSessionId:"main"}));
  const side = controller.openSessionView(undefined,"side");
  const child = controller.openSessionView("main",{sessionId:"child",continuable:true});
  const archiveRoot = view => view.store.getSnapshot().archivedBy?.sessionId;
  await controller.refreshRecentSessions();
  assert.equal(archiveRoot(side),"side");
  assert.equal(archiveRoot(child),"main");
  const sibling = controller.openSessionView("main",{sessionId:"sibling",continuable:true});
  assert.equal(archiveRoot(sibling),"main");
  assert.deepEqual(controller.store.getSnapshot().sessions.map(item => item.sessionId),["visible"]);
  owner = false;
  await controller.refreshRecentSessions();
  assert.equal(controller.hostOwner.getSnapshot(),false);
  assert.equal(archiveRoot(side),"side");
  revision = "2";
  entries = [entry("side"),entry("main")];
  await controller.refreshRecentSessions();
  assert.deepEqual(reads,[["main","side"]]);
  for (const view of [side,child,sibling]) assert.equal(archiveRoot(view),undefined);
});

test("a failed stop reads the archived identity before closing the selected session", async () => {
  const writes = [];
  const controller = new WorkbenchController({
    onStatusChange: () => () => {},
    async call(path, request) {
      if (path.includes("/archive/")) {
        writes.push(request);
        throw new MuxCallError("api", "Backend failure");
      }
      if (path.endsWith("/summaries/6/read")) {
        assert.deepEqual(request, {sessions:["A"]});
        return {metadata_revision:"7", entries:[{session:"A", metadata:{archived:true, title:"Saved", pinned:false}}]};
      }
      return {entries:[], next:null, metadata_revision:"7", can_archive:true};
    },
  });
  controller.store.setState(s => ({...s, activeSessionId:"A"}));
  await assert.rejects(controller.archiveSession("A","stop_and_archive"), {message:t("archive.stopUnknown")});
  assert.deepEqual(writes, [{session:"A", action:"stop_and_archive"}]);
  assert.equal(controller.store.getSnapshot().activeSessionId, null);
});

test("renaming a loaded pin compares only its displayed title and preserves selection", async () => {
  const calls = [];
  const entry = {session:"pinned",metadata:{title:"First prompt",pinned:true,archived:false},path:"/repo",location:{kind:"local"}};
  const controller = new WorkbenchController({
    onStatusChange:() => () => {},
    async call(path, request) {
      calls.push(path);
      if (path.includes("/query/")) return {metadata_revision:"5",pins:[{status:"available",entry}],entries:[],next:null};
      assert.deepEqual(request,{session:"pinned",expected_title:"First prompt",title:"Renamed"});
      return "applied";
    },
  });
  await controller.refreshRecentSessions();
  const signal = new AbortController().signal;
  const target = await controller.renameTarget("pinned",signal);
  controller.store.setState(s => ({...s,activeSessionId:"other",activeSummary:{sessionId:"other",title:"Other"}}));
  await controller.renameSession(target,"Renamed");
  assert.equal(calls.length,2);
  assert.match(calls[1],/rename\/1\/mutation$/);
  assert.equal(controller.store.getSnapshot().activeSummary.title,"Other");
  assert.deepEqual(await controller.renameTarget("pinned",signal),{session:"pinned",title:"Renamed"});
  assert.equal(calls.length,2);
});

test("a conversation outside the loaded pages uses exact metadata for renaming", async () => {
  const entry = {session:"older",metadata:{title:"Archived",pinned:false,archived:true}};
  const calls = [];
  const controller = new WorkbenchController({
    onStatusChange:() => () => {},
    async call(path, request) {
      calls.push({operation:path.split("/navigation/")[1],request});
      if (path.includes("/query/")) return {metadata_revision:"11",entries:[],next:{token:"next"}};
      return {metadata_revision:"11",entries:[entry]};
    },
  });
  assert.deepEqual(await controller.renameTarget("older",new AbortController().signal),
    {session:"older",title:"Archived"});
  assert.deepEqual(calls,[{operation:"summaries/6/read",request:{sessions:["older"]}}]);
});

test("reloading a peer's title updates the directory and heading without replaying a read", async () => {
  const signal = new AbortController().signal;
  const entry = {session:"A",metadata:{title:"Original",archived:false,pinned:false},path:"/repo",location:{kind:"local"}};
  let exactReads = 0;
  const late = Promise.withResolvers();
  const controller = new WorkbenchController({
    onStatusChange:() => () => {},
    async call(path) {
      if (path.includes("/query/")) return {metadata_revision:"1",entries:[entry],next:null};
      if (path.includes("/rename/")) return "applied";
      assert.match(path,/summaries\/6\/read$/);
      if (++exactReads === 2) await late.promise;
      return {metadata_revision:"2",entries:[{...entry,metadata:{...entry.metadata,title:"Peer"}}]};
    },
  });
  controller.store.setState(s => ({...s,activeSessionId:"A"}));
  await controller.refreshRecentSessions();
  const names = () => {
    const {sessions,activeSummary} = controller.store.getSnapshot();
    return [sessions[0].title,activeSummary.title];
  };
  const target = await controller.renameTarget("A",signal,true);
  assert.deepEqual(names(),["Peer","Peer"]);
  assert.deepEqual(await controller.renameTarget("A",signal),target);
  assert.equal(exactReads,1);
  const pending = controller.renameTarget("A",signal,true);
  await controller.renameSession(target,"Newer");
  late.resolve();
  assert.deepEqual(await pending,{session:"A",title:"Newer"});
  assert.deepEqual(names(),["Newer","Newer"]);
});

test("loading another page cannot bind an old pin to a newer navigation revision", async () => {
  const pin = {session:"pin",metadata:{title:"Old pin",pinned:true,archived:false},path:"/repo",location:{kind:"local"}};
  const current = {...pin.metadata,title:"Unpinned",pinned:false};
  const controller = new WorkbenchController({
    onStatusChange:() => () => {},
    async call(path, request) {
      if (path.endsWith("/summaries/6/read")) return {metadata_revision:"6",entries:[{...pin,metadata:current}]};
      return request.after ? {metadata_revision:"6",entries:[],next:null}
        : {metadata_revision:"5",pins:[{status:"available",entry:pin}],entries:[],next:{token:"second"}};
    },
  });
  await controller.refreshRecentSessions();
  await controller.refreshRecentSessions("next");
  assert.deepEqual(await controller.renameTarget("pin",new AbortController().signal),
    {session:"pin",title:"Unpinned"});
});

test("title search refreshes the saved directory once on a changed revision", async () => {
  let revision = "1";
  let fullReads = 0;
  let waitForRefresh;
  const renamed = {session:"s",metadata:{title:"Renamed",pinned:true},path:"/repo",location:{kind:"local"}};
  const controller = new WorkbenchController({
    onStatusChange:() => () => {},
    async call(path, request) {
      if (request.filter.query === "") {
        fullReads++;
        if (waitForRefresh) await waitForRefresh.promise;
      }
      return {metadata_revision:revision, next:null,
        pins:revision === "2" ? [{status:"available",entry:renamed}] : undefined,
        entries:revision === "1" ? [{...renamed,metadata:{title:"Original",pinned:false}}] : []};
    },
  });
  const query = (signal = new AbortController().signal) => controller.searchConversations("name", null, signal);
  await controller.refreshRecentSessions();
  await query();
  assert.equal(fullReads, 1);
  revision = "2";
  await query(AbortSignal.abort());
  assert.equal(fullReads, 1);
  waitForRefresh = Promise.withResolvers();
  await query();
  await query();
  assert.equal(fullReads, 2);
  const updated = Promise.withResolvers();
  const unsubscribe = controller.store.subscribe(updated.resolve);
  waitForRefresh.resolve();
  await updated.promise;
  unsubscribe();
  assert.deepEqual(controller.store.getSnapshot().sessions.map(row => [row.title,row.pinned]), [["Renamed",true]]);
  await query();
  assert.equal(fullReads, 2);
});

function navigationReads() {
  const reads = [];
  const observers = [];
  function page(metadata_revision, title = metadata_revision) {
    return {
      metadata_revision, next:{token:metadata_revision}, can_archive:true,
      entries:[{session:"s", blank:!title, metadata:{title}, path:"/repo", location:{kind:"local"}}],
    };
  }
  const controller = new WorkbenchController({
    onStatusChange: () => () => {},
    hostEpoch: "running",
    connected: true,
    subscribe(path, _, handlers) {
      if (path.endsWith("/session-surfaces/observe/1/stream")) return () => {};
      assert.match(path, /navigation\/observe\/2\/stream$/);
      observers.push(handlers);
      return () => {};
    },
    call(path, {after}, signal) {
      if (path.includes("/session/submit/")) return Promise.resolve({});
      assert.match(path, /navigation\/query\/6\/read$/);
      const reply = Promise.withResolvers();
      reads.push({after, signal, ...reply});
      return reply.promise;
    },
  });
  controller.store.setState(s => ({...s, connected:true}));
  return {
    controller, reads, observers,
    announce(revision, title) { observers.at(-1).onItem({host_epoch:"running", page:page(revision, title)}); },
    answer(revision) { reads.at(-1).resolve(page(revision)); },
  };
}

test("one navigation stream publishes a blank and its first turn without a revision or extra query", async () => {
  const {controller, reads, observers, announce} = navigationReads();
  const first = controller.refreshRecentSessions();
  assert.equal(observers.length, 1);
  announce("9007199254740992", null);
  await first;
  const row = () => controller.store.getSnapshot().sessions[0];
  assert.equal(row().draftKind, "shared");
  controller.store.setState(s => ({...s,activeSessionId:"s",activeSummary:row(),historyLoaded:true}));
  await controller.submitPrompt("First prompt");
  assert.equal(row().draftKind, "shared", "a queue receipt alone is not publication");
  const firstPage = controller.directorySnapshot;
  announce("9007199254740992", "First prompt");
  assert.notEqual(controller.directorySnapshot, firstPage);
  assert.equal(row().draftKind, undefined);
  assert.equal(row().title, "First prompt");
  announce("9007199254740993", "Peer edit");
  announce("9007199254740992", "Late title");
  assert.equal(row().title, "Peer edit");
  assert.equal(reads.length, 0);
});

test("a failed initial navigation subscription waits for the authorized finite reply", async () => {
  const {controller, reads, observers, answer} = navigationReads();
  const opening = controller.refreshRecentSessions().then(() => controller.directorySnapshot?.revision);
  observers[0].onError(Error("stream admission failed"));
  assert.equal(reads.length, 1);
  await Promise.resolve();
  answer("17");
  assert.equal(await opening, "17");
});

test("an observed page retires pending continuations and ignores results from a previous subscription", async () => {
  const {controller, reads, observers, announce, answer} = navigationReads();
  const first = controller.refreshRecentSessions();
  announce("11");
  await first;
  const next = controller.refreshRecentSessions("next");
  assert.deepEqual(reads[0].after, {token:"11"});
  announce("12");
  assert(reads[0].signal.aborted);
  reads[0].reject(Error("Cursor expired"));
  await next;
  assert.equal(controller.store.getSnapshot().sessions[0].title, "12");
  assert.equal(controller.store.getSnapshot().recentError, null);
  assert.equal(reads.length, 1);
  const refresh = controller.refreshRecentSessions();
  announce("13");
  answer("12");
  await refresh;
  assert.equal(controller.store.getSnapshot().sessions[0].title, "13");
  observers[0].onEnd();
  answer("14");
  await new Promise(resolve => setImmediate(resolve));
  assert.equal(controller.store.getSnapshot().sessions[0].title, "14");
  const again = controller.refreshRecentSessions();
  announce("15");
  await again;
  observers[0].onItem({host_epoch:"running", page:{entries:[],metadata_revision:"16"}});
  assert.equal(controller.store.getSnapshot().sessions[0].title, "15");
  assert.equal(reads.length, 3);
});

test("navigation paging releases superseded reads and recovers from expired cursors", async () => {
  const tail = Promise.withResolvers();
  const row = session => ({session, last_activity_ms:"42", path:"/project", location:{kind:"local"}, workspace:null, metadata:{title:session}});
  const cursor = {token:"first-cut"};
  let pageReads = 0;
  let tailSignal;
  const controller = new WorkbenchController({
    onStatusChange: () => () => {},
    call: async (path, {after}, signal) => {
      assert.match(path, /navigation\/query\/6\/read$/);
      pageReads++;
      if (after) {
        if (tailSignal) throw new Error("Cursor expired");
        tailSignal = signal;
        return tail.promise;
      }
      return {pins:[{status:"available",entry:row("pinned")}, {status:"missing"}],
        entries:pageReads === 1 ? [] : [row("current")], next:cursor};
    },
  });
  await controller.refreshRecentSessions();
  assert.deepEqual(controller.store.getSnapshot().sessions.map(s => s.sessionId), ["pinned"]);
  const pending = controller.refreshRecentSessions("next");
  await controller.refreshRecentSessions("next");
  assert.equal(pageReads, 2);
  await controller.refreshRecentSessions();
  assert.equal(tailSignal.aborted, true);
  tail.resolve({entries:[row("stale")],next:null});
  await pending;
  assert.deepEqual(controller.store.getSnapshot().sessions.map(s => s.sessionId), ["pinned","current"]);
  await controller.refreshRecentSessions("next");
  assert.equal(controller.store.getSnapshot().recentError, "Cursor expired");
  await controller.refreshRecentSessions();
  assert.equal(controller.store.getSnapshot().recentError, null);
});

test("one interaction subscription updates pending cards independently of tool facts", async () => {
  const calls = [];
  const streams = [];
  const receipt = Promise.withResolvers();
  const approval = owner => ({id:"same-request", subject:{session_id:owner, turn_id:"turn", effect_id:"effect"},
    action:"Read file", reason:"Inspect README.md", review:null});
  const question = {id:"q1", session_id:"root", turn_id:"turn", questions:[{id:"color",prompt:"Color?",options:["Teal"]}]};
  const controller = new WorkbenchController({
    connected:true, onStatusChange: () => () => {},
    subscribe(path, req, handlers) {
      const stream = {path, req, handlers, stopped:false};
      streams.push(stream);
      return () => { stream.stopped = true; };
    },
    async call(path, req) {
      calls.push({path, req});
      if (path.includes("/session/conversation-history/")) return {target:req.target, body:{entries:[], durable_control_seq:0, durable_seq:0, running:false}};
      if (path.includes("/answer-approval/")) return receipt.promise;
      return {body:[]};
    },
  });
  await controller.selectSession("root");
  const facts = streams.find(s => s.path.includes("/session/surface-observe/"));
  for (const [i, type] of ["tool_intent","tool_started","tool_result","turn_terminal"].entries()) {
    facts.handlers.onItem({source:"history",target:"root",body:{kind:"fact", durable_fact_seq:i+1, fact:{seq:i+1, body:{type}}}});
  }
  assert.equal(calls.filter(c => /\/session\/(approvals|questions)\//.test(c.path)).length, 0);
  const interactionStreams = streams.filter(s => s.path.includes("/surface-observe/") && s.req.input.chat);
  assert.equal(interactionStreams.length, 1);
  const source = interactionStreams[0];
  const publish = (stream, approvals, questions) =>
    stream.handlers.onItem({target:stream.req.target, source:"interactions", body:{approvals:approvals.map(waiting), questions:questions.map(waiting)}});
  const waiting = request => ({request, deadline_ms:Date.now()+30000});
  publish(source, [approval("a"), approval("b")], [question]);
  const state = controller.store.getSnapshot();
  assert.equal(state.questions[0].questions[0].prompt, "Color?");
  const answering = controller.answerApproval(state.approvals[1], false);
  assert.deepEqual(calls.at(-1).req.input, {owner:"b", id:"same-request", decision:"deny"});
  publish(source, [approval("a")], []);
  assert.deepEqual(controller.store.getSnapshot().questions, []);
  await controller.selectSession("other");
  assert.equal(source.stopped, true);
  const current = streams.find(s => s.path.includes("/surface-observe/") && s.req.target === "other");
  publish(current, [approval("other")], []);
  publish(source, [], []);
  receipt.resolve({target:"root",body:true});
  assert.equal(await answering, true);
  assert.equal(controller.store.getSnapshot().approvals.length, 1);
});

test("an unavailable approval receipt dismisses only the answered request and reports its status", async () => {
  const controller = new WorkbenchController({
    onStatusChange: () => () => {}, subscribe: () => () => {},
    call: async () => ({target:"root",body:false}),
  });
  const item = owner => ({subject:{session_id:owner}, id:"same", action:"Read", reason:"Check file"});
  const own = item("root"), sibling = item("child");
  controller.store.setState(s => ({...s, activeSessionId:"root", historyLoaded:true, approvals:[own, sibling]}));
  assert.equal(await controller.answerApproval(own, false), false);
  assert.deepEqual(controller.store.getSnapshot().approvals, [sibling]);
  assert.equal(controller.store.getSnapshot().lastError, t("interaction.unavailable"));
});

test("pending list reads preserve cards on a transient failure and clear revoked access", async () => {
  const pending = {id:"read", subject:{session_id:"root"}, action:"Read", reason:"Check the title"};
  const question = {session_id:"root", id:"q", turn_id:"turn", questions:[{id:"name", prompt:"Name?", options:[]}]};
  let mode = "initial";
  const controller = new WorkbenchController({
    connected:false, onStatusChange: () => () => {},
    async call(path, req) {
      if (path.includes("/conversation-history/")) return {target:req.target, body:{entries:[], durable_control_seq:0, durable_seq:0, running:false}};
      if (path.includes("/approvals/")) {
        if (mode === "revoked") throw new MuxCallError("api", "Permission withdrawn", {code:"unauthorized"});
        if (mode === "offline") throw new MuxCallError("disconnected", "Offline");
        return {target:req.target,body:[{request:pending,deadline_ms:null}]};
      }
      if (path.includes("/questions/")) return {target:req.target,body:mode === "initial" ? [{request:question,deadline_ms:null}] : []};
      return {body:[]};
    },
  });
  await controller.selectSession("root");
  await controller.refreshInteractions("root");
  assert.equal(controller.store.getSnapshot().questions.length, 1);
  mode = "offline";
  await controller.refreshInteractions("root");
  assert.deepEqual(controller.store.getSnapshot().approvals, [pending]);
  assert.deepEqual(controller.store.getSnapshot().questions, []);
  mode = "revoked";
  await controller.refreshInteractions("root");
  assert.deepEqual(controller.store.getSnapshot().approvals, []);
});

test("late submissions and completions belong to the conversation that requested them", async () => {
  const submission = Promise.withResolvers();
  const completion = Promise.withResolvers();
  const controller = new WorkbenchController({
    onStatusChange: () => () => {}, subscribe: () => () => {},
    call: async (path, request) => {
      if (path.includes("/session/submit/")) return submission.promise;
      if (path.includes("/files/complete-reference/")) return completion.promise;
      if (path.includes("/session/conversation-history/")) return {target:request.target, body:{entries:[],durable_control_seq:0, durable_seq:0, running:false}};
      return {};
    },
  });
  await controller.selectSession("a");
  const origin = controller.store.getSnapshot().draft;
  const file = {id: "file-a", name: "notes.txt", bytes: 5};
  origin.media.setState({files: [file], uploading: 0});
  const pending = controller.submitPrompt("Only for A");
  const suggestions = controller.completeFileReferenceItems("private-a");
  await controller.selectSession("b");
  const other = controller.store.getSnapshot().draft;
  other.text = "Only for B";
  controller.store.setState(s => ({...s, activeSessionRunning: true}));
  completion.resolve({body: {items: [{display_path:"private-a.txt"}]}});
  submission.reject(new Error("test submission refused"));
  const [, latePaths] = await Promise.all([pending, suggestions]);
  const visible = controller.store.getSnapshot();
  assert.equal(visible.activeSessionId, "b");
  assert.equal(visible.activeSessionRunning, true);
  assert.equal(visible.draft.text, "Only for B");
  assert.deepEqual(visible.draft.media.getSnapshot().files, []);
  assert.deepEqual(latePaths, []);
  assert.equal(visible.lastError, null);
  await controller.selectSession("a");
  const restored = controller.store.getSnapshot();
  assert.equal(restored.draft.text, "Only for A");
  assert.deepEqual(restored.draft.media.getSnapshot().files, [file]);
  assert.match(restored.lastError, /test submission refused/);
});

test("workspace selection distinguishes Host and SSH sessions with the same path", async () => {
  const locations = [{kind: "local"}, {kind: "ssh", target: "a"}, {kind: "ssh", target: "b"}];
  const workspaces = locations.map((location, index) => ({
    id: "ws" + index, name: "workspace", path: "/same", location,
  }));
  const controller = new WorkbenchController({
    onStatusChange: () => () => {},
    call: async () => ({entries: locations.map((location, index) => ({
      session:"session" + index, path:"/same", location, metadata:{title:null},
      working_directory:index === 0 ? "/moved" : undefined, last_activity_ms:"42", workspace:null,
    })), next:null}),
  });
  controller.store.setState(s => ({...s, workspaces, activeWorkspaceId: "ws0"}));
  await controller.refreshRecentSessions();
  const selections = [];
  controller.selectSession = async id => { selections.push(id); };
  controller.refreshWorkspacePlugins = async () => {};
  for (const {id} of workspaces) controller.selectWorkspace(id);
  assert.deepEqual(selections, ["session0", "session1", "session2"]);
  controller.selectWorkspace("ws0", "blank");
  controller.store.getSnapshot().draft.text = "Host draft";
  const visible = [];
  const stop = controller.store.subscribe(() => {
    const state = controller.store.getSnapshot();
    visible.push([state.activeWorkspaceId, state.draft.text]);
  });
  controller.selectWorkspace("ws1", "blank");
  stop();
  assert.deepEqual(visible, [["ws1", ""]]);
  controller.selectWorkspace("ws0", "blank");
  assert.equal(controller.store.getSnapshot().draft.text, "Host draft");
});

test("Session preset edits compare the observed generation and confirm the binding", async () => {
  const requests = [];
  let reply;
  const controller = new WorkbenchController({
    onStatusChange: () => () => {},
    async call(path, req, signal) {
      requests.push([path.split("/session/").pop(),req,signal]);
      return reply;
    },
  });
  const signal = new AbortController().signal;
  const target = "session-a";
  const draft = {kind:"draft",revision:3};
  reply = {target,body:{preset_id:"standard",revision:draft}};
  assert.deepEqual(await controller.sessionPreset(target,signal),reply.body);
  assert.deepEqual(requests.pop(),["preset-view/1/read",{target,input:null},signal]);
  reply = {target,body:{header:{session_id:target,agent_preset_id:"notes"},revision:4}};
  assert.deepEqual(await controller.selectSessionPreset(target,"notes",draft),{kind:"draft",revision:4});
  assert.deepEqual(requests.pop(),["select-preset/10/mutation",{target,input:{preset_id:"notes",expected_revision:3}},undefined]);
  for (const patch of [{revision:3},{revision:5},{header:{session_id:"other",agent_preset_id:"notes"}},
      {header:{session_id:target,agent_preset_id:"standard"}}]) {
    reply = {target,body:{revision:4,header:{session_id:target,agent_preset_id:"notes"},...patch}};
    await assert.rejects(controller.selectSessionPreset(target,"notes",draft), {message:t("preset.unknown")});
  }
  const published = {kind:"durable",control_seq:8};
  for (const body of [8,9]) {
    reply = {target,body};
    assert.deepEqual(await controller.selectSessionPreset(target,"notes",published),{kind:"durable",control_seq:body});
  }
  for (reply of [{target,body:7},{target,body:10},{target:"other",body:9}]) {
    await assert.rejects(controller.selectSessionPreset(target,"notes",published), {message:t("preset.unknown")});
  }
  for (reply of [{target:"other",body:{preset_id:"notes",revision:draft}},
      {target,body:{preset_id:"notes",revision:{kind:"draft",revision:-1}}}]) {
    await assert.rejects(controller.sessionPreset(target,signal), {message:t("preset.unknown")});
  }
});

test("a preset choice cannot cross publication or retry over another published selection", async () => {
  const target = "session-a";
  const sent = [];
  const published = {kind:"durable",control_seq:8};
  const actual = {kind:"durable",control_seq:9};
  const conflict = new MuxCallError("domain", "Preset changed", {code:"command_revision_conflict", actual});
  const controller = new WorkbenchController({
    onStatusChange: () => () => {},
    close() {},
    async call(path, {input}) {
      sent.push(input);
      if (input.control_seq === actual.control_seq) return {target,body:10};
      throw conflict;
    },
  });
  controller.store.setState(s => ({...s,activeSessionId:target}));
  try {
    controller.observeCommandRevision(target, actual);
    for (const expected of [published,{kind:"draft",revision:3}]) {
      await assert.rejects(controller.selectSessionPreset(target,"notes",expected), error => error === conflict);
    }
    assert.deepEqual(sent,[{preset_id:"notes",control_seq:8},{preset_id:"notes",expected_revision:3}]);
  } finally {
    controller.dispose();
  }
});

test("a draft retry rereads a missing predecessor only for the active Session", async () => {
  const target = "session-a";
  const revisions = [];
  let leave = false;
  const conflict = new MuxCallError("domain", "Preset changed", {code:"command_revision_conflict"});
  const controller = new WorkbenchController({
    onStatusChange: () => () => {},
    close() {},
    async call(path, {input}) {
      if (path.includes("/preset-view/")) {
        if (leave) controller.store.setState(s => ({...s,activeSessionId:"session-b"}));
        return {target,body:{preset_id:"standard",revision:{kind:"draft",revision:leave ? 6 : 3}}};
      }
      revisions.push(input.expected_revision);
      if (input.expected_revision !== 3) throw conflict;
      return {target,body:{header:{session_id:target,agent_preset_id:"notes"},revision:4}};
    },
  });
  controller.store.setState(s => ({...s,activeSessionId:target}));
  try {
    assert.deepEqual(await controller.selectSessionPreset(target,"notes",{kind:"draft",revision:1}),{kind:"draft",revision:4});
    leave = true;
    await assert.rejects(controller.selectSessionPreset(target,"chat",{kind:"draft",revision:4}), error => error === conflict);
    assert.deepEqual(revisions,[1,3,4]);
  } finally {
    controller.dispose();
  }
});

test("a preset-only workspace draft supplies exactly the requested Session creation", async () => {
  const creates = [];
  let accept = false;
  const controller = new WorkbenchController({
    onStatusChange: () => () => {},
    async call(path, req) {
      if (path.includes("/session/create/")) {
        creates.push(req);
        if (!accept) throw Error("Preset unavailable");
        return {creation:req, draft:{revision:0,header:{
          session_id:req.session_id, coordinates:{path:"/"+req.workspace_id},
          agent_preset_id:req.agent_preset_id ?? "default",
          fork_origin:req.fork ? {kind:"independent",history:{
            parent_session_id:req.fork.source_session_id, point:req.fork.point, requested_turns:req.fork.turns,
          }} : null,
        }}};
      }
      return {entries:[], next:null};
    },
  });
  const workspaces = ["a", "b"].map(id => ({id, name:id, path:"/" + id, location:{kind:"local"}}));
  controller.store.setState(s => ({...s,workspaces}));
  controller.refreshWorkspacePlugins = async () => {};
  controller.selectSession = async () => {};
  controller.selectWorkspace("a", "blank");
  const draft = controller.store.getSnapshot().draft;
  draft.preset = {id:"notes",name:null};
  controller.selectWorkspace("b", "blank");
  assert.equal(controller.store.getSnapshot().draft.preset, null);
  controller.selectWorkspace("a", "blank");
  assert.equal(controller.store.getSnapshot().draft, draft);
  assert.equal(await controller.createSession(), null);
  assert.equal(draft.preset.id, "notes");
  accept = true;
  await controller.createSession("b");
  await controller.createSession("a", {source_session_id:"source",point:{kind:"through_turn",turn_id:"turn"},turns:"all"});
  await controller.createSession();
  assert.deepEqual(creates.map(req => req.agent_preset_id), ["notes", null, null, "notes"]);
  assert.equal(draft.preset, null);
});

test("creating a draft keeps the requested identity and the Header's directory", async () => {
  let reply;
  const controller = new WorkbenchController({
    onStatusChange: () => () => {},
    async call(path, request) {
      assert.match(path,/session\/create\//);
      return reply(request);
    },
  });
  const selections = [];
  controller.selectSession = async id => selections.push(id);
  controller.refreshRecentSessions = async () => assert.fail("creating an unpublished draft reread the directory");
  controller.refreshWorkspacePlugins = async () => {};
  controller.store.setState(s => ({...s,workspaces:["origin","elsewhere"].map(id => ({
    id,name:id,path:"/"+id,location:{kind:"local"},
  }))}));
  controller.selectWorkspace("origin","blank");
  const fork = {source_session_id:"parent",point:{kind:"through_turn",turn_id:"last"},turns:"all"};
  function result(request) {
    return {creation:request,draft:{revision:0,header:{
      session_id:request.session_id, coordinates:{path:"/origin"},creation_cwd:"/origin/nested",
      fork_origin:{kind:"independent",history:{parent_session_id:"parent",point:fork.point,requested_turns:"all"}},
    }}};
  }
  for (const mutate of [
    response => { response.draft.header.session_id = "unrelated"; },
    response => { response.creation = {...response.creation,workspace_id:"elsewhere"}; },
    response => { response.draft.header.fork_origin.history.point = {kind:"before_turn",turn_id:"last"}; },
    response => { response.draft.header.fork_origin.history.parent_session_id = "different"; },
  ]) {
    reply = request => { const response = result(request); mutate(response); return response; };
    assert.equal(await controller.createSession("origin",fork),null);
    assert.deepEqual(controller.store.getSnapshot().sessions,[]);
    assert.deepEqual(selections,[]);
  }
  reply = request => {
    controller.selectWorkspace("elsewhere","blank");
    return result(request);
  };
  const created = await controller.createSession("origin",fork);
  assert.deepEqual(selections,[]);
  assert.equal(controller.store.getSnapshot().activeWorkspaceId,"elsewhere");
  const [row] = controller.store.getSnapshot().sessions;
  assert.equal(row.sessionId,created);
  assert.equal(row.draftKind,"local");
  assert.equal(row.workspaceId,"origin");
  assert.equal(row.cwd,"/origin/nested");
});

test("workspace selection reads one page without publishing an intermediate directory", async t => {
  const calls = [];
  const controller = new WorkbenchController({
    onStatusChange: () => () => {}, close() {},
    async call(path, request) {
      if (!path.includes("/conversation-history/")) return {body:null};
      calls.push(request);
      return {target:request.target, body:{
        durable_seq:1, durable_control_seq:0, running:false,
        entries:[{turn_id:"restored",role:"user",text:"hello",fact_seq:1}],
      }};
    },
  });
  t.after(() => controller.dispose());
  controller.refreshWorkspacePlugins = async () => {};
  const workspace = {id:"ws",name:"Selected",path:"/root",location:{kind:"local"}};
  const coordinates = {location:workspace.location,path:"/root/checkout"};
  controller.store.setState(s => ({...s,workspaces:[workspace], sessions:[{
    sessionId:"listed",title:null,cwd:"/root",workspaceId:"ws",workspaceCoordinates:coordinates,
  }]}));
  const selections = [];
  const stop = controller.store.subscribe(() => {
    const state = controller.store.getSnapshot();
    selections.push([state.activeSessionId,state.historyLoaded,controller.localSessionWorkspace]);
  });
  controller.selectWorkspace("ws");
  assert.deepEqual(selections, [["listed",false,"/root/checkout"]]);
  await new Promise(resolve => setImmediate(resolve));
  stop();
  assert.deepEqual(selections.at(-1), ["listed",true,"/root/checkout"]);
  assert(selections.every(([id,,path]) => id === "listed" && path === "/root/checkout"));
  assert.equal(controller.store.getSnapshot().entries[0].text, "hello");
  assert.equal(calls.length, 1);
  assert.equal("include_coordinates" in calls[0].input, false);
});

test("opening history rejects an unrelated reply before mounting data or subscribing", async () => {
  for (const returned of ["other", null, {session_id:"session"}]) {
    const requests = [];
    const controller = new WorkbenchController({
      connected:true, onStatusChange:() => () => {},
      async call(path) {
        requests.push(path);
        return {target:returned, body:{entries:[], durable_control_seq:0, durable_seq:0, running:false}};
      },
      subscribe() { assert.fail("mismatched history must not start a stream"); },
    });
    await controller.selectSession("session");
    assert.equal(requests.length, 1);
    assert.match(requests[0], /\/session\/conversation-history\/16\/read$/);
    assert.match(controller.store.getSnapshot().lastError, /history target mismatch/);
    assert.deepEqual(controller.store.getSnapshot().entries, []);
  }
});

test("forking the latest ended turn ignores unfinished attempts and stops on a session change", async () => {
  const terminal = (seq, id) => ({seq, body:{type:"turn_terminal",turn_id:id,outcome:{status:"completed"}}});
  const page = (session, entries, more, extra = {}) => ({target:session,
    body:{durable_control_seq:0, durable_seq:12, entries, next_before_seq:more ? 10 : null, running:false, ...extra}});
  const forks = [];
  const olderReads = [];
  let observe;
  let older = Promise.withResolvers();
  const controller = new WorkbenchController({
    connected:true, onStatusChange:() => () => {},
    subscribe(path, _, handlers) {
      if (path.includes("/session/surface-observe/")) observe = handlers.onItem;
      return () => {};
    },
    async call(path, req) {
      if (!path.includes("/session/conversation-history/")) return {entries:[]};
      if (req.input.before === null) return page(req.target, req.target === "parent" ? [
        {role:"user",turn_id:"running",fact_seq:10,text:"running"},
        {role:"assistant",turn_id:"running",effect_id:"e",fact_seq:11,text:"partial"},
      ] : [], req.target === "parent", {running:req.target === "parent", last_settled_seq:req.target === "parent" ? 11 : undefined});
      olderReads.push(req.input.before);
      return older.promise;
    },
  });
  controller.createSession = async (_, fork) => { forks.push(fork); return "child"; };
  await controller.selectSession("parent");
  const pending = controller.forkLatestTurn();
  let projected = 0;
  older.resolve(page("parent", [
    {role:"user",turn_id:"latest",fact_seq:4,get text() { projected++; return "prior"; }},
  ], false, {last_terminal_turn:"latest",turn_usage:{latest:{end:{status:"completed",at_ms:8}}}}));
  assert.equal(await pending,"child");
  assert.equal(projected,0,"a fork lookup reads the cursor without projecting unused messages");
  assert.deepEqual(forks[0],{source_session_id:"parent",point:{kind:"through_turn",turn_id:"latest"},turns:"all"});
  observe({source:"history",target:"parent",body:{kind:"fact",durable_fact_seq:13,fact:terminal(13,"running")}});
  await controller.forkLatestTurn();
  assert.equal(forks[1].point.turn_id,"running");
  assert.deepEqual(olderReads,[10]);

  older = Promise.withResolvers();
  await controller.selectSession("empty");
  await controller.selectSession("parent");
  const previous = controller.forkLatestTurn();
  assert.deepEqual(olderReads,[10,10]);
  await controller.selectSession("empty");
  older.resolve(page("parent",[],false,{last_terminal_turn:"previous-session"}));
  assert.equal(await previous,null);
  assert.equal(await controller.forkLatestTurn(),null);
  assert.equal(forks.length,2);
});

test("a sidebar fork reads its own latest completed turn without observing or selecting the parent", async () => {
  const reads = [];
  const controller = new WorkbenchController({
    connected:true, onStatusChange:() => () => {},
    async call(path, req) {
      assert.match(path, /conversation-history/);
      reads.push([req.target,req.input.before,req.input.include_inherited]);
      return {target:req.target,body:{entries:[],durable_seq:12,durable_control_seq:1,
        ...(req.input.before == null ? {next_before_seq:8} : {last_terminal_turn:"source-turn", turn_usage:{"source-turn":{end:{status:"cancelled"}}}})}};
    },
    subscribe() { assert.fail("unexpected parent subscription"); },
  });
  controller.store.setState(s => ({...s, activeSessionId:"active", activeWorkspaceId:"elsewhere", lastTerminalTurn:"other"}));
  controller.createSession = async (workspace, fork) => {
    assert.equal(workspace, "ws");
    assert.equal(controller.store.getSnapshot().activeSessionId,"active");
    assert.deepEqual(fork, {source_session_id:"inactive",point:{kind:"through_turn",turn_id:"source-turn"},turns:"all"});
    return "copy";
  };
  assert.equal(await controller.forkLatestTurn({sessionId:"inactive",workspaceId:"ws"}),"copy");
  assert.deepEqual(reads,[["inactive",null,false],["inactive",8,false]]);
  assert.equal(await controller.forkLatestTurn({sessionId:"orphan"}),null);
  assert.equal(reads.length,2);
});

test("selecting the attached conversation keeps its live streams and active summary", async () => {
  let histories = 0, subscriptions = 0, closes = 0;
  let observer, surfaces;
  const controller = new WorkbenchController({
    connected:true, onStatusChange:() => () => {},
    async call(path, req) {
      if (!path.includes("/session/conversation-history/")) return {body:[]};
      if (++histories === 1) throw Error("History unavailable");
      return {target:req.target,body:{entries:[],durable_control_seq:0, durable_seq:0, running:false}};
    },
    subscribe(path, req, handlers) {
      subscriptions++;
      if (path.includes("/session/surface-observe/")) observer = handlers;
      if (path.includes("/session-surfaces/observe/")) surfaces = handlers;
      return () => { closes++; };
    },
  });
  await controller.selectSession("root");
  assert.equal(controller.store.getSnapshot().lastError, "History unavailable");
  await controller.selectSession("root");
  const attached = subscriptions;
  assert(attached > 0);
  assert.equal(await controller.forkLatestTurn(), null);
  assert(controller.store.getSnapshot().lastError);
  await controller.selectSession({sessionId:"root", title:"Found in search"});
  assert.equal(controller.store.getSnapshot().activeSummary.title, "Found in search");
  assert.deepEqual([histories,subscriptions,closes], [2,attached,0]);
  for (let seq = 1; seq <= 6; seq++) {
    surfaces.onEnd();
    observer.onItem({source:"history",target:"root",body:{kind:"fact", durable_fact_seq:seq, fact:{seq, body:{type:"turn_terminal",turn_id:"turn-"+seq}}}});
  }
  assert.equal(subscriptions,attached+6);
  await controller.selectSession("root");
  assert.equal(histories,2);
  assert.equal(closes,0);
  assert.equal(controller.store.getSnapshot().historyLoaded,true);
  observer.onError({kind:"api", message:"Observation unavailable"});
  controller.clearError();
  await controller.selectSession("root");
  assert.equal(histories,3);
  observer.onEnd();
  await controller.selectSession("root");
  assert.equal(histories,4);
});

test("the first Fact retires the draft before settlement, even if a blank navigation reply arrives later", async t => {
  let publish;
  let queries = 0;
  const pending = Promise.withResolvers();
  const controller = new WorkbenchController({
    connected:true, onStatusChange:() => () => {}, close() {},
    subscribe(path, request, handlers) {
      if (path.includes("/session/surface-observe/")) publish = handlers.onItem;
      return () => {};
    },
    async call(path, req) {
      if (path.includes("/session/conversation-history/")) return {target:req.target,body:{
        durable_control_seq:2, durable_seq:req.target === "started" ? 1 : 0, entries:[], running:false,
      }};
      if (path.includes("/navigation/query/")) {
        queries++;
        return pending.promise;
      }
      return {entries:[]};
    },
  });
  t.after(() => controller.dispose());
  const sessions = ["first","started","next"].map(sessionId => ({sessionId, draftKind:"shared", title:null, cwd:"/w"}));
  controller.store.setState(s => ({...s,sessions}));
  const current = () => controller.store.getSnapshot();
  function check(id, expected) {
    assert.equal(current().activeSummary.draftKind, expected);
    assert.equal(current().sessions.find(s => s.sessionId === id).draftKind, expected);
  }
  await controller.selectSession("first");
  check("first", "shared");
  const late = controller.refreshRecentSessions();
  publish({source:"history",target:"first",body:{kind:"fact",fact:{seq:1,body:{type:"turn_accepted",turn_id:"first-turn"}}}});
  assert.equal(current().activeSessionRunning, true);
  check("first", undefined);
  pending.resolve({entries:sessions.map(row => ({session:row.sessionId, path:row.cwd, metadata:{title:null}, blank:true}))});
  await late;
  check("first", undefined);
  await controller.selectSession("started");
  check("started", undefined);
  await controller.selectSession("next");
  check("next", "shared");
  assert.equal(queries, 1);
});

test("human claims in one turn resolve only their own optimistic message", async () => {
  let publish;
  const controller = new WorkbenchController({
    connected:true, onStatusChange:() => () => {},
    async call(path, req) {
      if (path.includes("/session/conversation-history/")) return {target:req.target,body:{entries:[],durable_control_seq:0, durable_seq:0, running:false}};
      return {body:[]};
    },
    subscribe(path, req, handlers) {
      if (path.includes("/session/surface-observe/")) publish = handlers.onItem;
      return () => {};
    },
  });
  await controller.selectSession("root");
  controller.store.setState(s => ({...s,inbox:{...s.inbox,admitting:["alpha","beta"].map(id => ({
    message_id:id, preview:"the same text",
  }))}}));
  const claim = (seq, source, text) => publish({source:"history",target:"root",body:{kind:"fact", durable_fact_seq:seq, fact:{seq,
    type:"input_message_claimed", turn_id:"one-turn", source, content:[{type:"text",text}],
  }}});
  const ids = () => {
    const {entries, inbox} = controller.store.getSnapshot();
    return [...entries.filter(row => row.role === "user").map(e => e.id), ...inbox.admitting.map(row => row.message_id)];
  };
  const claimed = () => publish({source:"history",target:"root",body:{kind:"control", durable_control_seq:1,
    record:{type:"message_claimed",message_id:"alpha",claimed_fact_seq:2}}});
  claimed();
  assert(controller.store.getSnapshot().activeSessionRunning);
  claim(1, {type:"plugin_context",contribution_id:"fixture"}, "injected context");
  assert.deepEqual(ids(), ["alpha","beta"]);
  claim(2, {type:"human",message_id:"alpha"}, "the same text");
  assert.deepEqual(ids(), ["user-2","beta"]);
  claim(2, {type:"human",message_id:"alpha"}, "the same text");
  claim(3, {type:"human",message_id:"beta"}, "the same text");
  assert.deepEqual(ids(), ["user-2","user-3"]);
  const file = {type:"file", file:{name:"map.png", id:"a".repeat(64), bytes:12}};
  for (const [seq, content] of [[4, [file]], [5, [{type:"text",text:"left "}, file, {type:"text",text:"right"}]]]) {
    publish({source:"history",target:"root",body:{kind:"fact", durable_fact_seq:seq, fact:{seq, type:"input_message_claimed",
      turn_id:"one-turn", source:{type:"human",message_id:"mixed-"+seq}, content}}});
  }
  const all = controller.store.getSnapshot().entries;
  assert.deepEqual(all.filter(row => row.role === "system").map(row => [row.id,row.notice]), [["system-1",{kind:"context",source:"plugin_context"}]]);
  const rows = all.filter(row => row.role === "user");
  assert.equal(rows[0].files, undefined);
  assert.deepEqual(rows.slice(2).map(e => [e.text,e.promptText,e.files]), [
    ["[map.png]", "", [file.file]], ["left \n[map.png]\nright", "left right", [file.file]],
  ]);
  publish({source:"history",target:"root",body:{kind:"fact",fact:{seq:6,type:"turn_terminal",turn_id:"one-turn"}}});
  claimed();
  assert.equal(controller.store.getSnapshot().activeSessionRunning,false);
});

test("live tool results retain intent metadata from the opening and earlier history pages", async () => {
  let observe;
  const surface = {kind:"sandbox_esm",surfaceId:"preview", title:"Preview"};
  const controller = new WorkbenchController({
    connected:true, onStatusChange:() => () => {}, close() {},
    subscribe(path, request, handlers) {
      if (path.includes("/session/surface-observe/")) observe = handlers.onItem;
      return () => {};
    },
    async call(path, {target,input}) {
      if (!path.includes("/session/conversation-history/")) return {};
      const opening = input.before === null;
      return {target,body:{entries:[],durable_seq:3,durable_control_seq:0,running:true,
        next_before_seq:opening ? 2 : null, unmatched_tool_intents:opening
          ? [{turn_id:"t",intent_seq:3,effect_id:"mount",name:"ui_mount",historical_surface:surface}]
          : [{turn_id:"t",intent_seq:1,effect_id:"read",name:"read_file",subcall:{parent_effect_id:"parent",ordinal:7}}]}};
    },
  });
  await controller.selectSession("cross-cut");
  await controller.loadEarlierHistory();
  observe({source:"history",target:"cross-cut",body:{kind:"fact",fact:{seq:4,type:"tool_intent",effect_id:"read",turn_id:"other",name:"unrelated"}}});
  observe({source:"history",target:"cross-cut",body:{kind:"fact",fact:{seq:5,type:"turn_terminal",turn_id:"other",outcome:{status:"cancelled"}}}});
  for (const [seq,effect_id] of [[6,"read"],[7,"mount"]]) {
    observe({source:"history",target:"cross-cut",body:{kind:"fact", fact:{seq,type:"tool_result",effect_id,turn_id:"t",timestamp_ms:seq*10,
      result:{value:null,content:[],is_error:false}}}});
  }
  const [read,mount] = controller.store.getSnapshot().entries;
  assert.deepEqual([read.intentSeq,mount.intentSeq], [1,3]);
  assert.deepEqual([read.timestampMs,mount.timestampMs],[read.factSeq * 10, mount.factSeq * 10]);
  assert.deepEqual(read.subcall, {parent_effect_id:"parent", ordinal:7});
  assert.equal(read.toolName, "read_file");
  assert.equal(mount.toolName, "ui_mount");
  assert.deepEqual(mount.historicalSurface, surface);
  controller.dispose();
});

test("pending tool phases hand off a selected label to the settled result without another read", async () => {
  let observe;
  const controller = new WorkbenchController({
    connected:true, onStatusChange:() => () => {}, close() {},
    subscribe(path, request, handlers) {
      if (path.includes("/session/surface-observe/")) observe = handlers.onItem;
      return () => {};
    },
    async call(path, request) {
      if (path.includes("/session/conversation-history/")) return {target:request.target, body:{
        durable_seq:3,durable_control_seq:1,running:true,entries:[
          {role:"tool", turn_id:"turn", text:"", fact_seq:3, intent_seq:1, tool_name:"bash",tool_meta:{description:"Verify build"}},
        ],unmatched_tool_intents:[{turn_id:"t",effect_id:"root",name:"run_code",intent_seq:2,
          started:true,tool_meta:{description:"Probe"}}],
      }};
      return {};
    },
  });
  await controller.selectSession("first");
  const state = () => controller.store.getSnapshot();
  const send = (seq,type,body={}) => observe({source:"history",target:"first",body:{kind:"fact",fact:{seq,type,turn_id:"t",effect_id:"e",...body}}});
  assert.equal(state().liveEntries[0].toolPhase,"running");
  assert.equal(state().entries.at(0).toolMeta.description,"Verify build");
  send(4,"tool_intent",{name:"write",arguments:{file_path:"one.ts",content:"private body"},
    origin:{kind:"program",parent_effect_id:"root",ordinal:1}});
  const pending = state().liveEntries.at(-1);
  assert.equal(pending.toolPhase,"preparing");
  assert.deepEqual(pending.toolMeta,{path:"one.ts"});
  send(5,"tool_started");
  assert.equal(state().liveEntries.at(-1).toolPhase,"running");
  assert.equal(pending.toolPhase,"preparing");
  send(6,"tool_result",{result:{value:"ok"}});
  assert.deepEqual(state().liveEntries.map(entry=>entry.effectId),["root"]);
  assert.deepEqual(state().entries.at(-1).subcall,{parent_effect_id:"root",ordinal:1});
  assert.equal(state().entries.at(-1).toolMeta.path,"one.ts");
  send(7,"turn_terminal",{outcome:{status:"cancelled"}});
  assert.deepEqual(state().liveEntries,[]);
  controller.dispose();
});

test("earlier history joins split turns and tools without losing a concurrent live update", async () => {
  let finishEarlier;
  let reads = 0;
  const bound = "session";
  const controller = new WorkbenchController({
    onStatusChange: () => () => {},
    call: async (path, {target,input}) => {
      if (!path.includes("/session/conversation-history/")) return {};
      if (input.before === null) {
        assert.equal(target, "session");
        return {target:bound, body: {durable_control_seq:0, durable_seq: 6, next_before_seq: 4, running: false, last_terminal_turn: "turn-a",
          turn_usage: {"turn-a":{started:0,settled:0,end:{status:"cancelled"}}}, entries: [
          { role:"user", turn_id:"turn-a", fact_seq:4, message_id:"follow-up", text:"newer claim"},
          { role:"tool", turn_id:"turn-a", effect_id:"effect-a", fact_seq:5, text:"", tool_name:"tool", tool_result:{}},
        ]}};
      }
      assert.deepEqual(target,bound);
      assert.equal(input.before, 4);
      reads++;
      return new Promise(resolve => { finishEarlier = resolve; });
    },
  });
  await controller.selectSession("session");
  assert.equal(controller.store.getSnapshot().historyLoaded, true);
  const pending = controller.loadEarlierHistory();
  await controller.loadEarlierHistory();
  assert.equal(reads, 1);
  controller.store.setState(s => ({...s, activeSessionRunning:true, entries:[
    ...s.entries, {id:"new-turn", role:"user", turnId:"turn-b", text:"arrived during paging"},
    {id:"tool-9", role:"tool", turnId:"turn-b", effectId:"reused", toolName:"echo", intentSeq:8, text:""},
  ]}));
  finishEarlier({target:bound, body: {durable_control_seq:0, durable_seq:6, running:false, entries:[
    { role:"user", turn_id:"turn-a", fact_seq:1, text:"original prompt"},
  ], unmatched_tool_intents:[
    {turn_id:"turn-a",intent_seq:2,effect_id:"effect-a", name:"read_file", subcall:{parent_effect_id:"parent",ordinal:2}},
    {turn_id:"turn-a",intent_seq:3,effect_id:"reused",name:"ui_mount"},
  ]}});
  await pending;
  assert.deepEqual(controller.store.getSnapshot().entries.find(entry => entry.effectId === "effect-a").subcall, {parent_effect_id:"parent",ordinal:2});
  const state = controller.store.getSnapshot();
  assert.deepEqual(state.entries.map(e => e.id), ["user-1","user-4","tool-5","new-turn","tool-9"]);
  assert.equal(state.entries[4].intentSeq, 8);
  assert.equal(state.entries[1].text, "newer claim");
  assert.equal(state.entries[2].intentSeq, 2);
  assert.equal(state.entries[2].toolName, "read_file");
  assert.equal(state.activeSessionRunning, true);
  assert.equal(state.earlierHistoryBefore, null);
  assert.equal(state.loadingEarlierHistory, false);
});

test("a child pages immutable parent entries without taking the parent observation cursor or actions", async () => {
  let unblock;
  const observed = [];
  const controller = new WorkbenchController({
    connected:true, onStatusChange:() => () => {},
    close() {},
    subscribe(path, req) { if (path.includes("/session/surface-observe/")) observed.push(req); return () => {}; },
    async call(path, {target,input}) {
      if (path.includes("/session/conversation-history/")) return {target:target,
        has_inherited:target === "child", body:{entries:[],durable_control_seq:0, durable_seq:0,running:false}};
      if (path.includes("/session/inherited-history/")) {
        assert.deepEqual(target,"child");
        if (input.before === null) return {target,body:{source:"parent",earlier:{interval:0,before:8},
          messages:[{role:"assistant",seq:9,text:"retained answer"}]}};
        return new Promise(resolve => {unblock = () => resolve({target,body:{source:"parent",earlier:null,
          messages:[{role:"user",seq:3,text:"older prompt"}]}});});
      }
      return {};
    },
  });
  await controller.selectSession("child");
  const [entry] = controller.store.getSnapshot().inheritedEntries;
  assert.equal(entry.text, "retained answer");
  assert.equal(entry.factSeq, undefined);
  assert.equal(entry.turnId, undefined);
  assert.deepEqual(observed[0].input, {chat:{control_seq:0,fact_seq:0}});
  const paging = controller.loadEarlierHistory();
  await controller.selectSession("other");
  unblock();
  await paging;
  assert.deepEqual(controller.store.getSnapshot().inheritedEntries, []);
  controller.dispose();
});

test("New Session explains a missing default model", async () => {
  const mux = new MuxClient();
  mux.call = async () => {
    throw new MuxCallError("domain", "Domain operation failed: setup_required", {code: "setup_required"});
  };
  const controller = new WorkbenchController(mux);
  try {
    assert.equal(await controller.createSession("workspace-1"), null);
    assert.equal(controller.store.getSnapshot().lastError, t("session.setupRequired"));
  } finally {
    controller.dispose();
  }
});

test("SSH workspace captions load off the critical path and never become execution coordinates", async () => {
  const target = "a".repeat(32);
  const location = {kind:"ssh",target};
  const local = {id:"one",coordinates:{location:{kind:"local"},path:"/one"}};
  const remote = {id:"two",coordinates:{location,path:"/two"}};
  const records = [local];
  const catalog = Promise.withResolvers();
  let catalogs = 0;
  const mux = new MuxClient();
  mux.call = async (path, input) => {
    if (path.includes("/workspace/list/")) return {records,next:null};
    if (path.includes("/ssh-targets/catalog/")) { catalogs++; return catalog.promise; }
    if (path.includes("/workspace/update/")) {
      assert.deepEqual(input, {id:"two",name:"Docs"});
      return {...remote,name:input.name};
    }
    if (path.includes("/workspace/register/")) {
      assert.deepEqual(input,{location,path:"/two"});
      return remote;
    }
    return {};
  };
  const controller = new WorkbenchController(mux);
  try {
    await controller.refreshWorkspaces();
    assert.equal(catalogs,0);
    records.push(remote);
    await controller.refreshWorkspaces();
    assert.equal(catalogs,1);
    const row = () => controller.store.getSnapshot().workspaces.find(item => item.id === remote.id);
    assert.deepEqual(row().location, location);
    assert.equal(row().sshName, undefined);
    catalog.resolve({targets:[{
      candidate:{target,name:"Build",endpoint:{user:"operator",host:"ssh.test",port:22}},
      connected:false,permissions:{use_target:true},
    }]});
    await new Promise(resolve => setImmediate(resolve));
    assert.equal(row().sshName, "Build");
    assert.deepEqual(row().location, location);
    assert.equal((await controller.updateWorkspace(remote.id,{name:"Docs"})).sshName, "Build");
    await controller.registerWorkspace(location, "/two", "Renamed");
    assert.equal(row().sshName,"Renamed");
    assert.equal(catalogs,1);
  } finally {
    controller.dispose();
  }
});

test("review scopes use the Session location before its workspace is listed", async () => {
  const scopes = [];
  const coordinate = target => ({location:{kind:"ssh", target}, path:"/same"});
  const controller = new WorkbenchController({
    onStatusChange: () => () => {},
    async call(path, request) {
      if (path.includes("/workspace/list/")) return {
        records:[{id:"local", coordinates:{location:{kind:"local"}, path:"/same"}}], next:null,
      };
      if (path.includes("/conversation-history/")) {
        return {target:request.target,
          coordinates:request.input.include_coordinates ? coordinate("build") : undefined, body:{entries:[], durable_control_seq:0, durable_seq:0, running:false}};
      }
      if (path.includes("/workspace_review/latest/")) {
        scopes.push(request.scope);
        return {kind:"summaries", items:[]};
      }
      return {body:[]};
    },
  });
  await controller.selectSession("attached");
  await controller.refreshWorkspaces();
  assert.equal(controller.store.getSnapshot().activeWorkspaceId, null);
  await controller.loadDiffReview();
  controller.store.setState(s => ({...s, sessions:[{
    sessionId:"listed", title:null, cwd:"/moved", workspaceCoordinates:coordinate("deploy"),
  }]}));
  await controller.selectSession("listed");
  await controller.loadDiffReview();
  assert.deepEqual(scopes, [["attached","build"], ["listed","deploy"]].map(([id, target]) => ({
    conversation:{kind:"native", id},
    workspace:createHash("sha256").update("ssh\0" + target + "\0/same").digest("hex"),
  })));
});

test("review file paging keeps the chosen capture and pending reads return immediately", async () => {
  const calls = [];
  let pending = false;
  let interval = "interval";
  let resolveSlow;
  const mux = {
    onStatusChange: () => () => {},
    call: async (path, request) => {
      if (path.includes("/session/conversation-history/")) return {
        target:request.target, body:{entries:[], durable_control_seq:0, durable_seq:0, running:false},
        coordinates:{location:{kind:"local"}, path:"/workspace"},
      };
      if (!path.includes("/workspace_review/")) return {body:[]};
      calls.push([request.operation, request.id, request.offset, request.path]);
      if (request.operation === "latest") {
        return {kind:"summaries", items:[{id:interval,phase:pending ? "pending" : "complete",changed_files:3,omissions:[]}], next:null};
      }
      if (request.operation === "files") {
        return {kind:"files", files:(request.offset ? ["third"] : ["first","second"]).map(path=>({path,added:1,removed:0})),
          has_more:request.offset === 0};
      }
      if (request.operation === "diff") {
        if (request.path === "second") return new Promise(resolve => {resolveSlow = resolve;});
        return {kind:"diff",text:"@@ -0,0 +1 @@\n+"+request.path+"\n",has_more:false};
      }
      throw Error("unexpected "+request.operation);
    },
  };
  const controller = new WorkbenchController(mux);
  await controller.selectSession("source");
  await controller.loadDiffReview();
  const slow = controller.loadDiffReview({kind:"select",path:"second"});
  assert.equal(controller.store.getSnapshot().reviewStatus,"loading");
  const next = controller.loadDiffReview({kind:"page",direction:"next"});
  assert.equal(controller.store.getSnapshot().reviewStatus,"loading");
  await next;
  resolveSlow({kind:"diff",text:"@@ -0,0 +1 @@\n+stale\n",has_more:false});
  await slow;
  const current = controller.store.getSnapshot();
  assert.equal(current.reviewFile,"third");
  assert.equal(current.reviewHunks[0].lines[0].text,"third");
  await controller.loadDiffReview({kind:"page",direction:"previous"});
  assert.deepEqual(controller.store.getSnapshot().reviewFiles.map(file=>file.path),["first","second"]);
  assert.deepEqual(calls.map(([op])=>op),["latest","files","diff","diff","files","diff","files","diff"]);
  assert(calls.filter(([op])=>op!=="latest").every(([,id])=>id==="interval"));
  interval = "newer";
  await controller.loadDiffReview({kind:"open",path:"first"});
  assert.deepEqual(calls.slice(-3).map(([op,id])=>[op,id]),[["latest",undefined],["files","newer"],["diff","newer"]]);
  const {reviewHunks, reviewFiles} = controller.store.getSnapshot();
  const cancelled = controller.loadDiffReview({kind:"select",path:"second"});
  controller.cancelPendingReview();
  assert.equal(controller.store.getSnapshot().reviewStatus,"ready");
  resolveSlow({kind:"diff",text:"@@ -0,0 +1 @@\n+stale\n",has_more:false});
  await cancelled;
  assert.equal(controller.store.getSnapshot().reviewHunks, reviewHunks);
  assert.equal(controller.store.getSnapshot().reviewFiles, reviewFiles);
  calls.length = 0;
  await controller.loadDiffReview();
  assert.deepEqual(calls.map(([op])=>op), ["latest"]);
  assert.equal(controller.store.getSnapshot().reviewHunks, reviewHunks);
  assert.equal(controller.store.getSnapshot().reviewFiles, reviewFiles);
  calls.length = 0;
  await controller.loadDiffReview({kind:"open",path:"third"});
  assert.deepEqual(calls.map(([op])=>op), ["latest","diff"]);
  assert.equal(controller.store.getSnapshot().reviewFile,"third");
  assert.equal(controller.store.getSnapshot().reviewFiles, reviewFiles);
  calls.length = 0;
  interval = "running";
  pending = true;
  await controller.loadDiffReview();
  assert.equal(controller.store.getSnapshot().reviewStatus,"pending");
  assert.equal(controller.store.getSnapshot().reviewFiles.length,0);
  assert.deepEqual(calls.map(([op])=>op), ["latest"]);
});

test("a workspace change resumes only its pending review and preserves the requested file", async () => {
  const calls = [];
  let observe;
  const history = () => ({entries:[], durable_control_seq:0, durable_seq:0, running:false});
  const publish = turn_id => observe({source:"history",body:{kind:"control",durable_control_seq:7,
    record:{type:"domain_state_committed",commit:{source:{type:"workspace_changes_recorded", turn_id}}}}});
  let pending = true;
  let racing = false;
  const controller = new WorkbenchController({
    onStatusChange: () => () => {},
    connected:true,
    close() {},
    subscribe(path, {target}, {onItem}) {
      if (path.endsWith("/session/surface-observe/11/stream")) observe = item => onItem({target,...item});
      return () => {};
    },
    async call(path, request) {
      if (path.includes("/session/conversation-history/")) return {
        target:request.target, body:history(), coordinates:{location:{kind:"local"}, path:"/workspace"},
      };
      if (!path.includes("/workspace_review/")) return {body:[]};
      calls.push(request.operation);
      if (request.operation === "latest") {
        const phase = pending ? "pending" : "complete";
        if (racing) {
          racing = pending = false;
          publish("edited");
        }
        return {items:[{id:"capture",turn:"edited",phase,changed_files:2,omissions:[]}]};
      }
      if (request.operation === "files") return {kind:"files",files:[{path:"a"},{path:"b"}],has_more:false};
      return {kind:"diff",text:"@@ -0,0 +1 @@\n+"+request.path+"\n",has_more:false};
    },
  });
  await controller.selectSession("source");
  const open = () => controller.loadDiffReview({kind:"open",turn:"edited",path:"b"});
  await open();
  publish("elsewhere");
  assert.deepEqual(calls, ["latest"]);
  pending = false;
  publish("edited");
  await new Promise(resolve => setImmediate(resolve));
  assert.equal(controller.store.getSnapshot().reviewFile, "b");
  publish("edited");
  assert.deepEqual(calls, ["latest","latest","files","diff"]);

  calls.length = 0;
  racing = pending = true;
  await open();
  assert.equal(controller.store.getSnapshot().reviewFile, "b");
  assert.deepEqual(calls, ["latest","latest","files","diff"]);

  calls.length = 0;
  pending = true;
  await open();
  controller.cancelPendingReview();
  publish("edited");
  assert.equal(controller.store.getSnapshot().reviewStatus,"idle");
  assert.equal(controller.store.getSnapshot().reviewPage,undefined);
  assert.deepEqual(calls, ["latest"]);

  calls.length = 0;
  await open();
  const stale = observe;
  await controller.selectSession("new");
  stale({body:{kind:"control",durable_control_seq:8,record:{type:"domain_state_committed",commit:{source:{type:"workspace_changes_recorded",turn_id:"edited"}}}}});
  publish("edited");
  assert.deepEqual(calls, ["latest"]);
  controller.dispose();
});

test("a slow or failed turn comparison never shows the previous turn's files", async () => {
  const requests = [];
  let fail;
  const controller = new WorkbenchController({
    onStatusChange: () => () => {},
    async call(path, req) {
      if (path.includes("/session/conversation-history/")) return {
        target:req.target, body:{entries:[], durable_control_seq:0, durable_seq:0, running:false},
        coordinates:{location:{kind:"local"}, path:"/workspace"},
      };
      if (!path.includes("/workspace_review/")) return {body:[]};
      if (req.operation === "latest") {
        requests.push(req.turn);
        if (requests.length === 2) return new Promise((_, reject) => {fail = reject;});
        return {kind:"summaries", items:[{id:"capture",turn:req.turn,phase:"complete",
          changed_files:1,added_lines:1,removed_lines:0,omissions:[]}]};
      }
      if (req.operation === "files") return {kind:"files",files:[{path:"one.txt",added:1,removed:0}],has_more:false};
      return {kind:"diff",text:"@@ -0,0 +1 @@\n+one\n",has_more:false};
    },
  });
  await controller.selectSession("source");
  await controller.loadDiffReview({kind:"open",turn:"first"});
  assert.equal(controller.store.getSnapshot().reviewFile, "one.txt");
  const second = controller.loadDiffReview({kind:"open",turn:"second"});
  for (const status of ["loading", "failed"]) {
    const state = controller.store.getSnapshot();
    assert.equal(state.reviewStatus, status);
    assert.equal(state.reviewTurn, "second");
    assert.equal(state.reviewPage, undefined);
    assert.equal(state.reviewFile, null);
    assert.deepEqual(state.reviewFiles, []);
    assert.deepEqual(state.reviewHunks, []);
    if (status === "loading") {
      fail(new Error("lost connection"));
      await second;
    }
  }
  await controller.loadDiffReview({kind:"refresh"});
  assert.equal(controller.store.getSnapshot().reviewPage.turn, "second");
  assert.deepEqual(requests, ["first", "second", "second"]);
});

test("live history and reattachment retain notice addresses, with one read for a selected summary", async t => {
  const {historyText} = await import("../src/features/conversation/recorded-notice.ts");
  let publish;
  let page = [];
  let reads = 0;
  const attempt = {v:2,records:[{k:"text",i:0,s:["## Summary"]}]};
  const settlement = {type:"model_attempt_settled",effect_id:"shorten",purpose:"context_compaction",attempt};
  const controller = new WorkbenchController({
    connected:true, onStatusChange:()=>()=>{}, close() {},
    subscribe(path, request, handlers) {
      if (path.includes("/session/surface-observe/")) publish = handlers.onItem;
      return () => {};
    },
    async call(path, req) {
      if (path.includes("/session/conversation-history/")) return {target:req.target,body:{
        durable_control_seq:0, durable_seq:page.at(-1)?.fact_seq ?? 0, entries:page, running:false,
      }};
      if (path.endsWith("/session/history/12/read")) {
        assert.deepEqual(req.input,{before:4,limit:1});
        reads++;
        return {target:"first",body:{facts:[{seq:3,...settlement}]}};
      }
      return {entries:[]};
    },
  });
  t.after(() => controller.dispose());
  await controller.selectSession("first");
  const facts = [
    {type:"turn_accepted",turn_id:"t"},
    {type:"step_prepared",turn_id:"t",prompt:{sections:[{text:"system"}]}},
    {...settlement,turn_id:"t"},
    {type:"context_compaction_installed",turn_id:"t",settlement_seq:3},
    {type:"step_inputs_prepared",turn_id:"t",decision:{messages:[
      {kind:"claimed"}, {kind:"added",message:{content:[{type:"text",text:"addition"}]}},
    ]}},
    {type:"model_attempt_settled",turn_id:"t",purpose:"conversation",effect_id:"retry",
      attempt:{...attempt,records:[...attempt.records,{k:"event",t:5,e:{type:"failed",error:{kind:"timeout"}}}],scheduled_retry:{number:2,delay_ms:750}}},
    {type:"step_ended",turn_id:"t",outcome:{status:"max_tokens"}},
    {type:"manual_compaction",event:{stage:"settled",attempt}},
  ];
  facts.forEach((body, i) => publish({source:"history",target:"first",body:{kind:"fact",fact:{seq:i+1,body}}}));
  const entries = () => controller.store.getSnapshot().entries;
  const expected = entries().map(row => row.notice);
  assert.deepEqual(expected.map(item => item.kind), ["system_prompt","compaction","context","retry","max_tokens","compact_command"]);
  assert.equal(entries().at(-1).turnId, undefined);
  assert.equal(historyText("context",facts[4]), "addition");
  assert.equal(historyText("compact_command",facts[7]), "## Summary");
  assert.equal(historyText("compaction",facts[5]), undefined);
  page = entries().map(({role,notice,factSeq,text,turnId}) => ({role,notice,fact_seq:factSeq,text,turn_id:turnId}));
  await controller.selectSession("second");
  await controller.selectSession("first");
  assert.deepEqual(entries().map(row=>row.notice), expected);
  assert.equal(reads,0);
  const source = await controller.recordedFact(expected[1].summary_seq,new AbortController().signal);
  assert.equal(historyText("compaction",source), "## Summary");
  assert.equal(reads,1);
});

test("recorded terminal colors survive arbitrary input splits without exposing control strings", () => {
  const source = "\x1b]52;c;secret\x1b\\\x9b1;31mHi\x1b[0m\r\nok\x90private\x9c.";
  for (let i=0;i<=source.length;i++) {
    const ansi = new AnsiText();
    let out = "";
    const emit = (text, classes) => {
      if (text.includes("H") || text.includes("i")) {
        assert.match(classes,/rsi-term-ink-1\b/);
        assert.match(classes,/rsi-term-bold/);
      } else assert.equal(classes, "");
      out += text;
    };
    ansi.write(source.slice(0,i),emit);
    ansi.write(source.slice(i),emit);
    assert.equal(out, "Hi\nok.");
  }
  const data = new AnsiText();
  const runs = [];
  data.write("\x1b]0;" + "x".repeat(128*1024), text=>runs.push(text));
  data.write("hidden\x07shown", text=>runs.push(text));
  assert.deepEqual(runs, ["shown"]);
});

test("task progress uses the shared stream and only successful predecessors in loaded history", async () => {
  const {todoChanges, previousTodos} = await import("../src/features/composer/todo-dock.ts");
  let stream;
  const observed = observeSession({observeCommandRevision() {}, mux:{subscribe(path, request, handlers) {
    stream = handlers; return () => {};
  }}},"session");
  observed.setScope("published");
  const emit = value => stream.onItem({target:"session",source:"projections",body:{
    cursor:{kind:"durable",control_seq:3,fact_seq:2},
    entries:[{producer:"rsi.todo.view",content:{kind:"value",value}}],
  }});
  const pending = {content:"build",status:"pending"};
  const end = {...pending,status:"completed"};
  const prior = [pending,pending,{content:"publish",status:"pending"}];
  const current = [end,pending,{content:"release",status:"in_progress"}];
  emit(prior);
  assert.equal(observed.todos.getSnapshot(),prior);
  emit(structuredClone(prior));
  assert.equal(observed.todos.getSnapshot(),prior);
  emit(current);
  const row = todos => ({toolName:"todo_write",toolResult:{value:{todos}}});
  const last = row(current);
  assert.equal(previousTodos(last,{entries:[last],earlierHistoryBefore:5}),null);
  assert.equal(previousTodos(last,{entries:[row(prior),{...row([]),isError:true},last]}),prior);
  const {changes,same} = todoChanges(prior,current);
  assert.deepEqual(changes.map(item=>item.change),["update","add","remove"]);
  assert.deepEqual(same,[pending]);
  assert.equal(changes[0].before.status,"pending");
  emit([]);
  assert.equal(observed.todos.getSnapshot(),null);
  emit(current);
  observed.dispose();
  assert.equal(observed.todos.getSnapshot(),null);
});

test("child replies isolate drafts and use the original message after a lost acknowledgement", async () => {
  const calls = [];
  let original;
  const controller = new WorkbenchController({
    connected: true, subscribe: () => () => {},
    onStatusChange: () => () => {},
    close() {},
    async call(path, {target, input}) {
      if (path.includes("/conversation-history/")) return {target,body:{
        durable_seq:3,durable_control_seq:1,running:true,is_root:false,
        entries:[{turn_id:"turn-3",role:"user",text:"Unfinished",fact_seq:3}],
      }};
      calls.push([target, path.split("/").at(-3)]);
      if (path.includes("/submit/")) {
        if (!original) {
          original = input;
          throw new MuxCallError("outcome_unknown", "Lost");
        }
        assert.equal(original, input);
      } else if (path.includes("/message-status/")) {
        return {body:{session_id:"other",message_id:input}};
      } else {
        assert.deepEqual(input, {target:{kind:"turn",id:"turn-3"},reason:"user"});
      }
    },
  });
  const parent = controller.store.getSnapshot();
  const open = async sessionId => {
    const view = controller.openSessionView("parent", {sessionId, continuable:true});
    await new Promise(resolve => setImmediate(resolve));
    return view;
  };
  const first = await open("first");
  first.store.getSnapshot().draft.text = "Run the checks";
  first.store.getSnapshot().draft.messageModel = {deployment:"lab",model:"reader"};
  assert(controller.hasUnsentDrafts());
  const request = first.send();
  const sibling = await open("second");
  assert.equal(sibling.store.getSnapshot().draft.text, "");
  assert.equal(await request, false);
  assert.equal(first.store.getSnapshot().draft.error, "Lost");
  first.dispose();
  const reopened = await open("first");
  const {draft} = reopened.store.getSnapshot();
  assert.equal(draft.text, "Run the checks");
  assert.equal(await reopened.send(), true);
  assert.deepEqual(original.model, {deployment:"lab",model:"reader"});
  assert.deepEqual(original.content, [{kind:"text",text:"Run the checks"}]);
  assert.equal(draft.messageModel, null);
  assert.equal(draft.text, "");
  assert(!controller.hasUnsentDrafts());
  await reopened.stop();
  assert.deepEqual(calls,[["first","submit"],["first","message-status"],["first","submit"],["first","cancel"]]);
  assert.equal(controller.store.getSnapshot(), parent);
  controller.dispose();
});

test("an oversized file becomes a removable refusal before bootstrap or upload", async t => {
  const controller = new WorkbenchController({
    onStatusChange() {}, close() {},
    bootstrapIdentity() { assert.fail("unexpected identity lookup"); },
    peekBootstrapIdentity() { assert.fail("unexpected upload preparation"); },
  });
  t.after(() => controller.dispose());
  const media = controller.store.getSnapshot().draft.media;
  const states = [];
  media.subscribe(() => states.push(media.getSnapshot()));
  const file = {name:"large.jpg",type:"image/jpeg",size:32 * 1024 * 1024 + 1};
  assert.equal(await controller.attachFile(file),null);
  assert.equal(states.length,1);
  assert.equal(states[0].uploading,0);
  const [refusal] = states[0].files;
  assert.match(refusal.error,/32 MiB/);
  assert.equal(refusal.name,file.name);
  assert.equal(refusal.source,undefined);
  controller.removePendingAttachment(refusal);
  assert.deepEqual(media.getSnapshot().files,[]);
});

test("one file selection stages in order and shares identity without sharing cancellation", async t => {
  const identity = Promise.withResolvers();
  const requests = [];
  let lookups = 0;
  mockUpload(t, (_, {body}) => {
    requests.push(body);
    return Response.json({id:"a".repeat(64), name:body.name, bytes:body.size});
  });
  const controller = new WorkbenchController({
    onStatusChange() {}, close() {},
    bootstrapIdentity() { lookups++; return identity.promise; },
  });
  t.after(() => controller.dispose());
  const media = controller.store.getSnapshot().draft.media;
  const settled = Promise.withResolvers();
  const states = [];
  media.subscribe(() => {
    const state = media.getSnapshot();
    states.push(state);
    if (!state.uploading) settled.resolve();
  });
  const first = new File(["abc"], "first.txt");
  const large = {name:"large.jpg", size:32 * 1024 * 1024 + 1};
  const last = new File(["xyz"], "last.txt");
  controller.attachFiles([first,large,last]);
  assert.equal(states.length,1);
  assert.equal(states[0].uploading,2);
  assert.deepEqual(states[0].files.map(file => file.name),[first.name,large.name,last.name]);
  assert.match(states[0].files[1].error,/32 MiB/);
  assert.equal(lookups,1);
  controller.removePendingAttachment(states[0].files[0]);
  identity.resolve({hostEpoch:"fixture",deviceId:"device"});
  await settled.promise;
  assert.equal(requests.length,1);
  assert.equal(requests[0],last);
  assert.deepEqual(media.getSnapshot().files.map(file => file.name),[large.name,last.name]);
  assert.equal(media.getSnapshot().files[1].id,"a".repeat(64));
});

test("attachment progress stays off the draft store and failed items retain order until resolved", async t => {
  const sent = [], requests = [];
  mockUpload(t, (_, {body}, xhr) => {
    const response = Promise.withResolvers();
    requests.push({body, xhr, resolve:response.resolve});
    return response.promise;
  });
  const controller = new WorkbenchController({
    bootstrapIdentity:async () => ({hostEpoch:"fixture",deviceId:"device"}),onStatusChange() {},close() {},
    async call(path, request) {
      if (path.includes("/session/submit/")) sent.push(request.input.content);
      return {};
    },
  });
  t.after(() => controller.dispose());
  controller.store.setState(s => ({...s,activeSessionId:"test",historyLoaded:true}));
  const media = controller.store.getSnapshot().draft.media;
  const attach = name => controller.attachFile(new File(["abc"],name));
  const first = attach("one.txt"), second = attach("two.txt"), third = attach("three.txt");
  const start = media.getSnapshot();
  assert.equal(start.uploading,3);
  await Promise.resolve();
  assert.equal(requests.length,2);
  let progress;
  start.files[0].report = loaded => progress = loaded;
  requests[0].xhr.upload.onprogress({loaded:2});
  assert.equal(progress,2);
  assert.equal(media.getSnapshot(),start);
  const success = index => requests[index].resolve(Response.json({
    id:String(index).repeat(64),name:requests[index].body.name,bytes:3,
  }));
  success(1);
  await second;
  assert.equal(requests.length,3);
  assert.equal(requests[2].body.name,"three.txt");
  requests[0].resolve(new Response(null,{status:503}));
  requests[2].resolve(new Response(null,{status:413}));
  await Promise.all([first,third]);
  const {files,uploading} = media.getSnapshot();
  assert.equal(uploading,0);
  assert.equal(files[1].id,"1".repeat(64));
  assert.equal(files[0].source,requests[0].body);
  assert.match(files[0].error,/503/);
  assert.match(files[2].error,/413/);
  assert.equal(files[2].source,undefined);
  controller.removePendingAttachment(files[2]);
  assert.equal((await controller.submitPrompt("held")).restoreText,"held");
  assert.deepEqual(sent,[]);
  const retry = controller.attachFile(files[0].source,files[0]);
  const cancelled = attach("cancel.txt");
  await Promise.resolve();
  controller.removePendingAttachment(media.getSnapshot().files.at(-1));
  assert.ok(requests[4].xhr.aborted);
  success(4);
  success(3);
  await Promise.all([retry,cancelled]);
  await controller.submitPrompt("send");
  assert.deepEqual(sent[0].slice(1).map(item => item.file.name),["one.txt","two.txt"]);
});

test("saved approvals submit only the reviewed choice and command predecessor to the owner", async () => {
  const review = {can_remember:true, arguments:{command:"cat README"}, cwd:"/w/dir", sandbox:"read-only",
    request_sha256:"a".repeat(64), execution:{binding:{location:{kind:"ssh",target:"build"},target_revision:22},workspace:"/w"}};
  const item = {subject:{session_id:"child"}, id:"same", action:"run tool bash", review};
  for (const [response, accepted, error] of [
    ["non-owner",true], ["unavailable",false,"interaction.unavailable"], ["saved",true],
    ["changed",true,"approval.changed"], ["failed",true,"approval.unsaved"],
    ["unknown",true,"approval.unconfirmed"], ["lost",false,"approval.lost"], ["recovered",true],
  ]) {
    const calls = [];
    const controller = new WorkbenchController({
      onStatusChange:() => () => {}, subscribe:() => () => {},
      async call(path, req) {
        calls.push({path,req});
        if (path.endsWith("/answer-approval/1/mutation")) return {target:req.target,body:true};
        if (path.endsWith("/commands/2/read")) return {target:req.target,body:{revision:{kind:"durable",control_seq:19}}};
        if (path.endsWith("/answer-and-remember/1/mutation")) {
          if (response === "lost" || response === "recovered") throw new MuxCallError("outcome_unknown","lost reply");
          return {target:req.target,body:{status:response,control_seq:20}};
        }
        if (path.endsWith("/command-status/1/read")) return {target:req.target,body:response === "recovered"
          ? {command:"rsi.permission.remember",request_id:req.input,outcome:{kind:"committed",control_seq:20}} : null};
        assert.fail(path);
      },
    });
    controller.hostOwner.setState(response !== "non-owner");
    controller.store.setState(s => ({...s,activeSessionId:"parent",approvals:[item]}));
    assert.equal(await controller.answerApproval(item,false,true),accepted,response);
    const state = controller.store.getSnapshot();
    assert.deepEqual(state.approvals, response === "lost" ? [item] : []);
    if (error) assert.equal(state.lastError,t(error),response);
    else assert.ok(!state.lastError);
    if (response === "non-owner") {
      assert.equal(calls.length,1);
      assert.deepEqual(calls[0].req,{target:"parent",input:{owner:"child",id:"same",decision:"deny"}});
      continue;
    }
    assert(calls[0].path.endsWith("/commands/2/read"));
    assert.equal(calls[0].req.target,"child");
    assert(calls[1].path.endsWith("/answer-and-remember/1/mutation"));
    const {request_id} = calls[1].req.input;
    assert(request_id);
    assert.deepEqual(calls[1].req,{target:"child",input:{id:"same",decision:"deny",
      request_sha256:review.request_sha256,control_seq:19,request_id}});
    if (["lost","recovered","unknown"].includes(response)) {
      assert.equal(calls.length,3);
      assert(calls[2].path.endsWith("/command-status/1/read"));
      assert.deepEqual(calls[2].req,{target:"child",input:request_id});
    } else assert.equal(calls.length,2);
  }
});

test("a delayed approval receipt never saves to a newly selected Session", async () => {
  const answer = Promise.withResolvers();
  const writes = [];
  const controller = new WorkbenchController({
    onStatusChange:() => () => {}, subscribe:() => () => {},
    async call(path, req) {
      if (path.endsWith("/commands/2/read")) return {target:req.target,body:{revision:{kind:"durable",control_seq:12}}};
      assert(path.endsWith("/answer-and-remember/1/mutation"));
      writes.push(req);
      return answer.promise;
    },
  });
  const item = {subject:{session_id:"first"},id:"p",action:"run tool read_file",review:{
    can_remember:true,cwd:"/repo",sandbox:"workspace-write",request_sha256:"1".repeat(64),arguments:{path:"test"}}};
  controller.hostOwner.setState(true);
  controller.store.setState(s => ({...s,activeSessionId:"first",approvals:[item]}));
  const sent = controller.answerApproval(item,true,true);
  controller.store.setState(s => ({...s,activeSessionId:"next",approvals:[]}));
  answer.resolve({target:"first",body:{status:"saved",control_seq:13}});
  assert(await sent);
  assert.equal(writes.length,1);
  assert.equal(writes[0].target,"first");
  assert.equal(writes[0].input.decision,"allow_once");
  assert.equal(controller.store.getSnapshot().activeSessionId,"next");
});

test("shared options write only changes and remove the override when restored", async () => {
  let settings = {web:{submit_key:"enter",busy_submit:"queue"}};
  const snapshot = revision => ({scope_id:"device",revision,value:settings});
  const calls = [];
  const prefs = clientPreferences({async call(path, req) {
    calls.push([path.split("/settings/")[1], req.expected.revision, req.fields]);
    settings = {...settings};
    if (Array.isArray(req.fields)) for (const field of req.fields) delete settings[field];
    else Object.assign(settings,req.fields);
    return snapshot(req.expected.revision + 1);
  }}, assert.fail, snapshot(0));
  await prefs.setOption("desktop_tray",false);
  await prefs.setOption("desktop_tray",true);
  assert.equal(prefs.store.getSnapshot().desktop_tray, true);
  await prefs.setOption("desktop_tray",true);
  await prefs.setOption("desktop_tray",false);
  assert.equal(prefs.store.getSnapshot().desktop_tray, undefined);
  await prefs.setOption("link_opening","sidebar");
  await Promise.all([
    prefs.setOption("coding_tools", false),
    prefs.setOption("link_opening","new-tab"),
    prefs.setOption("action_cards_enabled", false),
  ]);
  assert.equal(prefs.store.getSnapshot().action_cards_enabled, false);
  await prefs.setOption("coding_tools", true);
  assert.equal(prefs.store.getSnapshot().coding_tools, undefined);
  assert.equal(prefs.store.getSnapshot().link_opening, "new-tab");
  await prefs.setOption("link_opening","sidebar");
  await prefs.setOption("action_cards_enabled",true);
  assert.deepEqual(calls, [
    ["set_fields/2/mutation",0,{desktop_tray:true}],
    ["reset_fields/1/mutation",1,["desktop_tray"]],
    ["set_fields/2/mutation",2,{coding_tools:false}],
    ["set_fields/2/mutation",3,{link_opening:"new-tab"}],
    ["set_fields/2/mutation",4,{action_cards_enabled:false}],
    ["reset_fields/1/mutation",5,["coding_tools"]],
    ["reset_fields/1/mutation",6,["link_opening"]],
    ["reset_fields/1/mutation",7,["action_cards_enabled"]],
  ]);
});

test("New Session lets the Host resolve shared blanks without a mode after reload", async () => {
  const workspace = {id:"ws", name:"Notes", location:{kind:"local"}, path:"/notes", extraPaths:[]};
  const workspaceCoordinates = {location:workspace.location, path:workspace.path};
  const shared = {sessionId:"shared", title:null, draftKind:"shared", cwd:workspace.path, workspaceId:workspace.id, workspaceCoordinates};
  const requests = [];
  const reply = Promise.withResolvers();
  const controller = new WorkbenchController({
    connected:true,
    onStatusChange: () => () => {},
    subscribe() { return () => {}; },
    close() {},
    async call(path, req) {
      if (path.endsWith("/session/workspace-conversation/1/mutation")) {
        requests.push(req);
        return {session_id:await reply.promise, coordinates:workspaceCoordinates, agent_preset_id:req.agent_preset_id ?? "chat"};
      }
      if (path.includes("/session/conversation-history/")) {
        return {target:req.target, body:{durable_control_seq:1, durable_seq:0, running:false, entries:[]}};
      }
      if (path.includes("/session/create/")) assert.fail("an unresolved shared blank is not a missing workspace");
      return {body:null};
    },
  });
  try {
    controller.setup.presetRoster.setState({default:"chat"});
    controller.store.setState(s => ({...s, sessions:[shared], workspaces:[workspace], activeWorkspaceId:workspace.id,
      activeWorkspace:workspaceCoordinates}));
    const draft = controller.store.getSnapshot().draft;
    draft.text = "keep this draft";
    const open = controller.startNewSession("ws");
    const join = controller.startNewSession("ws");
    reply.resolve("shared");
    await Promise.all([open, join]);
    assert.equal(requests.length, 1);
    assert.equal(requests[0].workspace_id, "ws");
    assert.equal(requests[0].agent_preset_id, null);
    const state = controller.store.getSnapshot();
    assert.equal(state.activeSessionId, "shared");
    assert.equal(state.draft, draft);
    assert.equal(state.sessions.length, 1);
    assert.equal(state.activeSummary.agentPresetId, "chat");
    assert.equal(state.activeSummary.draftKind, "shared");

    // A stale row can lead to a different Host-selected blank.
    controller.store.setState(s => ({...s, sessions:[{...shared,sessionId:"old"}], activeSessionId:null}));
    await controller.startNewSession("ws", {agentPreset:"ptc"});
    assert.equal(requests.length, 2);
    assert.equal(requests[1].agent_preset_id, "ptc");
    assert.equal(controller.store.getSnapshot().activeSessionId, "shared");
  } finally { controller.dispose(); }
});

test("New Session reuses an eligible workspace blank, coalesces concurrent clicks, and hides non-current blanks", async () => {
  const created = [];
  const started = new Set();
  const expired = new Set();
  let pendingCreate;
  const controller = new WorkbenchController({
    connected: true,
    onStatusChange: () => () => {},
    subscribe() { return () => {}; },
    close() {},
    async call(path, req) {
      if (path.includes("/session/create/")) {
        created.push(req);
        if (pendingCreate) await pendingCreate.promise;
        return {
          creation: { workspace_id: req.workspace_id, session_id: req.session_id },
          draft: {
            revision: 0,
            header: {
              session_id: req.session_id,
              coordinates: { location: { kind: "local" }, path: "/" + req.workspace_id },
              agent_preset_id: req.agent_preset_id ?? controller.setup.presetRoster.getSnapshot()?.default ?? "ptc",
              fork_origin: req.fork ? {
                kind: "independent",
                history: { parent_session_id: req.fork.source_session_id, point: req.fork.point, requested_turns: req.fork.turns },
              } : null,
            },
          },
        };
      }
      if (path.includes("/session/conversation-history/")) {
        if (expired.has(req.target)) {
          throw new MuxCallError("domain", "Session not found", { code: "not_found" });
        }
        const published = started.has(req.target);
        return {
          target: req.target,
          body: {
            durable_control_seq: published ? 1 : 0,
            durable_seq: published ? 1 : 0,
            running: false,
            entries: published ? [{ turn_id: "t1", role: "user", text: "Started elsewhere", fact_seq: 1 }] : [],
          },
        };
      }
      return { body: null };
    },
  });
  controller.refreshWorkspacePlugins = async () => {};
  try {
    const wsA = { id: "a", name: "Alpha", path: "/a", location: { kind: "local" } };
    const wsB = { id: "b", name: "Beta", path: "/b", location: { kind: "local" } };
    const realA = { sessionId: "real_a", title: "Saved chat", cwd: "/a", workspaceId: "a", lastActivityMs: 100 };
    controller.store.setState(s => ({
      ...s,
      workspaces: [wsA, wsB],
      sessions: [realA],
      activeWorkspaceId: "a",
      activeWorkspace: wsA,
    }));

    // 1. Concurrent New Session calls coalesce into one creation.
    pendingCreate = Promise.withResolvers();
    const c1 = controller.startNewSession("a");
    const c2 = controller.startNewSession("a");
    assert.equal(created.length, 1);
    pendingCreate.resolve();
    pendingCreate = undefined;
    await Promise.all([c1, c2]);
    const blankA = controller.store.getSnapshot().activeSessionId;
    assert.ok(blankA);
    assert.equal(created.length, 1);

    // 2. Clicking New Session repeatedly on the same blank reuses it and preserves its unsent draft.
    controller.store.getSnapshot().draft.text = "Keep this unsent draft";
    await controller.startNewSession("a");
    await controller.startNewSession("a");
    assert.equal(created.length, 1);
    assert.equal(controller.store.getSnapshot().activeSessionId, blankA);
    assert.equal(controller.store.getSnapshot().draft.text, "Keep this unsent draft");

    // 3. Switching to a real conversation and clicking New Session returns to the SAME blank with its draft.
    await controller.selectSession("real_a");
    assert.equal(controller.store.getSnapshot().activeSessionId, "real_a");
    await controller.startNewSession("a");
    assert.equal(created.length, 1);
    assert.equal(controller.store.getSnapshot().activeSessionId, blankA);
    assert.equal(controller.store.getSnapshot().draft.text, "Keep this unsent draft");

    // 4. Explicit preset mismatch skips blanks with a different preset; matching preset reuses.
    await controller.startNewSession("a", { agentPreset: "chat" });
    assert.equal(created.length, 2);
    const chatBlankA = controller.store.getSnapshot().activeSessionId;
    assert.notEqual(chatBlankA, blankA);
    await controller.selectSession("real_a");
    await controller.startNewSession("a", { agentPreset: "chat" });
    assert.equal(created.length, 2);
    assert.equal(controller.store.getSnapshot().activeSessionId, chatBlankA);

    controller.setup.presetRoster.setState({default:"ptc"});
    await controller.startNewSession("a");
    assert.equal(controller.store.getSnapshot().activeSessionId, blankA);
    controller.setup.presetRoster.setState({default:"chat"});
    await controller.startNewSession("a");
    assert.equal(controller.store.getSnapshot().activeSessionId, chatBlankA);
    assert.equal(created.length, 2);

    // 5. Declined blank (started elsewhere on Host) falls back to creating a fresh blank.
    started.add(blankA);
    started.add(chatBlankA);
    await controller.selectSession("real_a");
    await controller.startNewSession("a");
    assert.equal(created.length, 3);
    const freshA = controller.store.getSnapshot().activeSessionId;
    assert.notEqual(freshA, blankA);
    assert.notEqual(freshA, chatBlankA);

    // 6. Expired blank (not_found on Host) drops stale row and creates a fresh blank.
    expired.add(freshA);
    await controller.selectSession("real_a");
    await controller.startNewSession("a");
    assert.equal(created.length, 4);
    assert.equal(controller.store.getSnapshot().sessions.some(s => s.sessionId === freshA), false);

    // 7. Manual fork draft is never reused as a blank New Session.
    const forked = await controller.createSession("b", {
      source_session_id: "real_a",
      point: { kind: "through_turn", turn_id: "t1" },
      turns: "all",
    });
    assert.ok(forked);
    assert.equal(created.length, 5);
    await controller.startNewSession("b");
    assert.equal(created.length, 6);
    assert.notEqual(controller.store.getSnapshot().activeSessionId, forked);

    controller.setup.presetRoster.setState({default:"notes"});
    await controller.startNewSession("b");
    const custom = controller.store.getSnapshot().activeSessionId;
    assert.equal(created.at(-1).agent_preset_id,null,"the Host resolves the current custom default");
    await controller.startNewSession("b",{agentPreset:"ptc"});
    assert.notEqual(controller.store.getSnapshot().activeSessionId, custom);
    assert.equal(created.at(-1).agent_preset_id,"ptc");
    await controller.startNewSession("b");
    assert.equal(controller.store.getSnapshot().activeSessionId, custom);
    assert.equal(created.length,8);
  } finally {
    controller.dispose();
  }
});

test("WorkbenchController updateWorkspace and deleteWorkspace update store state via workspace/7 RPCs", async () => {
  const calls = [];
  const wsA = { id: "ws_a", name: "alpha", coordinates: { location: { kind: "local" }, path: "/repo/alpha" } };
  const wsB = { id: "ws_b", name: "beta", coordinates: { location: { kind: "local" }, path: "/repo/beta" } };
  const mux = {
    connected: true,
    onStatusChange: () => () => {},
    async connect() {},
    close() {},
    async ensureHostEpoch() { return "ep_ws"; },
    async call(path, req) {
      calls.push({ path, req });
      if (path.endsWith("/workspace/update/7/mutation")) {
        return { ...wsA, name: req.name };
      }
      if (path.endsWith("/workspace/delete/7/mutation")) {
        return true;
      }
      return {};
    },
    subscribe: () => () => {},
  };
  const controller = new WorkbenchController(mux);
  try {
    controller.store.setState(s => ({
      ...s,
      workspaces: [
        { id: "ws_a", name: "alpha", location: { kind: "local" }, path: "/repo/alpha" },
        { id: "ws_b", name: "beta", location: { kind: "local" }, path: "/repo/beta" },
      ],
      activeWorkspaceId: "ws_a",
      activeWorkspace: { id: "ws_a", name: "alpha", location: { kind: "local" }, path: "/repo/alpha" },
    }));

    const renamed = await controller.updateWorkspace("ws_a", {name: "alpha-renamed"});
    assert.equal(renamed.name, "alpha-renamed");
    assert.equal(controller.store.getSnapshot().workspaces[0].name, "alpha-renamed");
    assert.equal(controller.store.getSnapshot().activeWorkspace?.name, "alpha-renamed");

    const deleted = await controller.deleteWorkspace("ws_a");
    assert.equal(deleted, true);
    assert.deepEqual(controller.store.getSnapshot().workspaces.map(w => w.id), ["ws_b"]);
    assert.equal(controller.store.getSnapshot().activeWorkspaceId, "ws_b");
    assert.deepEqual(
      calls.map(c => [c.path.split("/").slice(-3).join("/"), c.req]),
      [
        ["update/7/mutation", { id: "ws_a", name: "alpha-renamed" }],
        ["delete/7/mutation", { id: "ws_a" }],
      ],
    );
  } finally {
    controller.dispose();
  }
});
