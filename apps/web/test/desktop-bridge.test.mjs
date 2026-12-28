import test from "node:test";
import {readFile} from "node:fs/promises";
import {verifyDesktopDocument} from "../../devtools/wire-descriptors.mjs";
import assert from "node:assert/strict";
import {
  DESKTOP_BRIDGE_PROTOCOL,
  DesktopBridgeClient,
  shouldInitiateTitlebarDrag,
} from "../src/kernel/desktop-bridge.ts";

import descriptor from "../../../crates/rsi/desktop-bridge/wire-contract.json" with { type: "json" };

test("the launcher and workbench agree with the native client before packaging", async () => {
  assert.deepEqual(DESKTOP_BRIDGE_PROTOCOL, descriptor);
  const html = await readFile(new URL("../index.html", import.meta.url), "utf8");
  verifyDesktopDocument(html);
  const tag = `${descriptor.name}/${descriptor.version}`;
  assert.throws(() => verifyDesktopDocument(html.replace(tag, `${descriptor.name}/${descriptor.version - 1}`)));
  assert.throws(() => verifyDesktopDocument(html + html));
});

test("copying requires an actual clipboard write", async ctx => {
  ctx.mock.getter(globalThis, "navigator", () => ({}));
  const bridge = new DesktopBridgeClient();
  assert.equal(bridge.isDesktop, false);
  await assert.rejects(bridge.copyText("example"), TypeError);
});

test("Desktop release identity comes from the existing native greeting", async t => {
  const previous = globalThis.window;
  t.after(() => { globalThis.window = previous; });
  const calls = [];
  const desktop = {version:"1.2",package:{name:"desktop",digest:"1".repeat(64)}};
  globalThis.window = {
    addEventListener() {}, removeEventListener() {},
    async __RSI_DESKTOP_INVOKE__(request) {
      calls.push(JSON.parse(request).operation.kind);
      return {reopen:false, desktop};
    },
  };
  const bridge = new DesktopBridgeClient();
  const unbind = bridge.bindLifecycle();
  assert.deepEqual(await bridge.release,desktop);
  assert.deepEqual(await bridge.release,desktop);
  assert.deepEqual(calls,["hello"]);
  unbind();

  const launched = new DesktopBridgeClient();
  const reply = {desktop:{version:"managed",package:null},reopen:true};
  const dispose = launched.bindLifecycle(Promise.resolve(reply));
  assert.deepEqual(await launched.release,reply.desktop);
  assert.deepEqual(calls,["hello"],"a launched document already sent its greeting");
  dispose();
});

function fakeElement(tagName, attrs = {}) {
  const map = new Map(Object.entries(attrs));
  return {
    tagName: tagName.toUpperCase(),
    hasAttribute(name) {
      return map.has(name);
    },
    getAttribute(name) {
      return map.has(name) ? map.get(name) : null;
    },
  };
}

test("DesktopBridgeClient supports pickDirectory, readClipboardImage, window drag, native drops, and refuses child frames", async () => {
  const origWindow = globalThis.window;
  const listeners = new Map();
  const invoked = [];
  const samplePngBase64 = Buffer.from([0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a]).toString("base64");

  try {
    const topWin = {
      addEventListener(type, fn) {
        if (!listeners.has(type)) listeners.set(type, new Set());
        listeners.get(type).add(fn);
      },
      removeEventListener(type, fn) {
        listeners.get(type)?.delete(fn);
      },
      dispatchEvent(ev) {
        for (const fn of listeners.get(ev.type) ?? []) fn(ev);
        return true;
      },
      __RSI_DESKTOP_INVOKE__: async raw => {
        const parsed = JSON.parse(raw);
        assert.deepEqual(parsed.protocol, DESKTOP_BRIDGE_PROTOCOL);
        invoked.push(parsed.operation);
        if (parsed.operation.kind === "pick_directory") {
          return invoked.length === 1 ? { path: null } : { path: "/tmp/workspace-a" };
        }
        if (parsed.operation.kind === "read_clipboard_image") {
          return { media_type: "image/png", base64: samplePngBase64, width: 2, height: 2 };
        }
        if (parsed.operation.kind === "start_window_drag" || parsed.operation.kind === "toggle_maximize") {
          return { ok: true };
        }
        return null;
      },
    };
    topWin.top = topWin;
    globalThis.window = topWin;

    const bridge = new DesktopBridgeClient();
    assert.equal(bridge.isDesktop, true);

    assert.equal(await bridge.pickDirectory(), null);
    assert.equal(await bridge.pickDirectory(), "/tmp/workspace-a");

    const img = await bridge.readClipboardImage();
    assert.ok(img);
    assert.equal(img.mediaType, "image/png");
    assert.equal(img.width, 2);
    assert.equal(img.height, 2);
    assert.deepEqual([...img.bytes], [0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a]);

    assert.equal(await bridge.startWindowDrag(), true);
    assert.equal(await bridge.toggleMaximize(), true);
    const beforeSync = invoked.length;
    await bridge.syncPresentation("dark", true, "en", assert.fail);
    await bridge.syncPresentation("dark", true, "en", assert.fail);
    await bridge.syncPresentation("dark", true, "zh-CN", assert.fail);
    await bridge.syncPresentation("system", false, "zh-CN", assert.fail);
    assert.deepEqual(invoked.slice(beforeSync), [
      {kind:"set_theme", theme:"dark"},
      {kind:"set_tray", enabled:true, locale:"en"},
      {kind:"set_tray", enabled:true, locale:"zh-CN"},
      {kind:"set_theme", theme:"system"},
      {kind:"set_tray", enabled:false, locale:"zh-CN"},
    ]);

    const beforeSwitch = invoked.length;
    const opening = bridge.syncPresentation("system", true, "en", assert.fail);
    const closing = bridge.syncPresentation("system", false, "en", assert.fail);
    await Promise.all([opening, closing]);
    assert.deepEqual(invoked.slice(beforeSwitch), [{kind:"set_tray", enabled:false, locale:"en"}]);

    const drops = [];
    const unsub = bridge.onNativeFileDrop(detail => drops.push(detail));
    topWin.dispatchEvent({
      type: "rsi-native-file-drop",
      detail: {
        phase: "drop",
        position: { x: 40, y: 80 },
        entries: [
          { path: "/tmp/workspace-a/readme.md", name: "readme.md", is_directory: false },
          { path: "/tmp/workspace-a/src", name: "src", is_directory: true },
        ],
      },
    });
    assert.equal(drops.length, 1);
    assert.equal(drops[0].phase, "drop");
    assert.equal(drops[0].entries.length, 2);
    assert.equal(drops[0].entries[1].isDirectory, true);
    unsub();

    // Child frame (`window !== window.top`) must refuse all bridge calls.
    globalThis.window = {
      top: topWin,
      __RSI_DESKTOP_INVOKE__: async () => {
        throw new Error("child frame must never invoke native bridge");
      },
    };
    const childBridge = new DesktopBridgeClient();
    assert.equal(childBridge.isDesktop, false);
    assert.equal(await childBridge.pickDirectory(), null);
    assert.equal(await childBridge.readClipboardImage(), null);
    assert.equal(await childBridge.startWindowDrag(), false);
  } finally {
    globalThis.window = origWindow;
  }
});

test("titlebar clicks leave room for a double click and a drag requests one native move", t => {
  const previous = globalThis.window;
  t.after(() => { globalThis.window = previous; });
  const calls = [];
  const win = globalThis.window = Object.assign(new EventTarget(),{
    async __RSI_DESKTOP_INVOKE__(request) {
      calls.push(JSON.parse(request).operation.kind);
      return {ok:true};
    },
  });
  const bar = Object.assign(new EventTarget(),fakeElement("header",{"data-rsi-drag-region":"deep"}));
  const unbind = new DesktopBridgeClient().bindTitlebarDrag(bar);
  const press = (detail=1) => bar.dispatchEvent(Object.assign(new Event("mousedown"),{
    detail,button:0,buttons:1,screenX:10,screenY:10,
  }));
  const move = (x) => win.dispatchEvent(Object.assign(new Event("mousemove"),{
    screenX:x,screenY:10,buttons:1,
  }));
  press();
  move(10);
  win.dispatchEvent(new Event("mouseup"));
  move(11);
  assert.deepEqual(calls,[]);
  press(2);
  assert.deepEqual(calls,["toggle_maximize"]);
  press();
  win.dispatchEvent(new Event("blur"));
  move(15);
  press();
  move(24);
  move(37);
  press();
  unbind();
  move(42);
  assert.deepEqual(calls,["toggle_maximize","start_window_drag"]);
});

test("shouldInitiateTitlebarDrag accepts empty drag region and avoids interactive controls", () => {
  const topbar = fakeElement("header", { "data-rsi-drag-region": "deep" });
  const title = fakeElement("span");
  const button = fakeElement("button");
  const direct = fakeElement("div", { "data-rsi-drag-region": "true" });

  assert.equal(shouldInitiateTitlebarDrag([topbar]), true);
  assert.equal(shouldInitiateTitlebarDrag([title,topbar]), true);
  assert.equal(shouldInitiateTitlebarDrag([button,topbar]), false);
  assert.equal(shouldInitiateTitlebarDrag([fakeElement("svg"),button,topbar]), false);
  assert.equal(shouldInitiateTitlebarDrag([fakeElement("input"),topbar]), false);
  assert.equal(shouldInitiateTitlebarDrag([fakeElement("div",{role:"tab"}),topbar]), false);
  assert.equal(shouldInitiateTitlebarDrag([title,fakeElement("div",{"data-rsi-no-drag":""}),topbar]), false);
  assert.equal(shouldInitiateTitlebarDrag([fakeElement("div",{"data-rsi-drag-region":"false"}),topbar]), false);
  assert.equal(shouldInitiateTitlebarDrag([direct]), true);
  assert.equal(shouldInitiateTitlebarDrag([title,direct]), false);
});

test("the client transmits the host's valid operations without byte attachments", async t => {
  const examples = JSON.parse(await readFile(new URL("../../../crates/rsi/desktop-bridge/conformance.json", import.meta.url)));
  const previous = globalThis.window;
  t.after(() => { globalThis.window = previous; });
  let sent;
  globalThis.window = {__RSI_DESKTOP_INVOKE__: async (header, body) => {
    sent = {header:JSON.parse(header), body};
  }};
  const bridge = new DesktopBridgeClient();
  for (const {name, operation, valid} of examples) {
    if (!valid) continue;
    await bridge.invoke(operation);
    assert.deepEqual(sent, {header:{protocol:descriptor, operation}, body:undefined}, name);
  }
});

test("Save As, Download and Drag send only pinned references and native selection can cancel", async t => {
  const previous = globalThis.window;
  t.after(() => { globalThis.window = previous; });
  const calls = [];
  let result = {status:"cancelled",path:null};
  globalThis.window = {__RSI_DESKTOP_INVOKE__: async (header,...extra) => {
    assert.equal(extra.length,0);
    calls.push(JSON.parse(header).operation);
    return result;
  }};
  const bridge = new DesktopBridgeClient();
  const name = "表.txt";
  const source = {target:"session",path:"66",device:"a".repeat(32),location:{kind:"ssh",target:"test"}};
  assert.deepEqual(await bridge.saveFile(name,"save_as",source),result);
  result = {status:"saved",path:"/destination/file.txt"};
  assert.deepEqual(await bridge.saveFile(name,"download",source),result);
  result = true;
  assert.equal(await bridge.dragFile(name,source),true);
  result = [];
  assert.deepEqual(await bridge.pickLocalFiles(),[]);
  result = [{name:"file",path:"/tmp/file",is_directory:false}];
  assert.deepEqual(await bridge.pickLocalFiles(),[{name:"file",path:"/tmp/file",isDirectory:false}]);
  assert.deepEqual(calls,[
    {kind:"file_save",name,mode:"save_as",source},
    {kind:"file_save",name,mode:"download",source},
    {kind:"file_drag_out",name,source},
    {kind:"pick_local_files"},
    {kind:"pick_local_files"},
  ]);
});
