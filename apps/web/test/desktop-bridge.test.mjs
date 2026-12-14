import test from "node:test";
import assert from "node:assert/strict";
import {
  DESKTOP_BRIDGE_PROTOCOL,
  DesktopBridgeClient,
  shouldInitiateTitlebarDrag,
} from "../src/kernel/desktop-bridge.ts";

import descriptor from "../../../crates/rsi/desktop-bridge/wire-contract.json" with { type: "json" };

test("the native client declares the shared bridge version", () => {
  assert.deepEqual(DESKTOP_BRIDGE_PROTOCOL, descriptor);
});

test("copying requires an actual clipboard write", async ctx => {
  ctx.mock.getter(globalThis, "navigator", () => ({}));
  const bridge = new DesktopBridgeClient();
  assert.equal(bridge.isDesktop, false);
  await assert.rejects(bridge.copyText("example"), TypeError);
});

function fakeElement(tagName, attrs = {}, parentNode = null) {
  const map = new Map(Object.entries(attrs));
  return {
    tagName: tagName.toUpperCase(),
    parentNode,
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

test("shouldInitiateTitlebarDrag accepts empty drag region and avoids interactive controls", () => {
  const topbar = fakeElement("header", { "data-rsi-drag-region": "deep" });
  const titleSpan = fakeElement("span", {}, topbar);
  const button = fakeElement("button", {}, topbar);
  const buttonIcon = fakeElement("svg", {}, button);
  const input = fakeElement("input", {}, topbar);
  const roleTab = fakeElement("div", { role: "tab" }, topbar);
  const noDrag = fakeElement("div", { "data-rsi-no-drag": "" }, topbar);
  const noDragChild = fakeElement("span", {}, noDrag);
  const disabledRegion = fakeElement("div", { "data-rsi-drag-region": "false" }, topbar);
  const directOnly = fakeElement("div", { "data-rsi-drag-region": "true" });
  const directChild = fakeElement("span", {}, directOnly);

  assert.equal(shouldInitiateTitlebarDrag(topbar), true);
  assert.equal(shouldInitiateTitlebarDrag(titleSpan), true);
  assert.equal(shouldInitiateTitlebarDrag(button), false);
  assert.equal(shouldInitiateTitlebarDrag(buttonIcon), false);
  assert.equal(shouldInitiateTitlebarDrag(input), false);
  assert.equal(shouldInitiateTitlebarDrag(roleTab), false);
  assert.equal(shouldInitiateTitlebarDrag(noDragChild), false);
  assert.equal(shouldInitiateTitlebarDrag(disabledRegion), false);
  assert.equal(shouldInitiateTitlebarDrag(directOnly), true);
  assert.equal(shouldInitiateTitlebarDrag(directChild), false);
});
