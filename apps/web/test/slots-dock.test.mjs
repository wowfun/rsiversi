import assert from "node:assert/strict";
import test from "node:test";
import {
  DEFAULT_RIGHT_DOCK_TAB,
  createDockStore,
  pluginDockKey,
  rightDockTabEquals,
  truncateDockTabTitle,
} from "../src/kernel/dockkit.ts";
import { SlotRegistry } from "../src/kernel/slots.ts";
import { WorkbenchController } from "../src/models/session-store.ts";
import { mountWorkbenchApp } from "../src/plugins/workbench-view.ts";

function makeFakeDocument() {
  const createEl = tag => {
    const el = {
      tagName: String(tag).toUpperCase(),
      className: "",
      id: "",
      title: "",
      textContent: "",
      value: "",
      type: "",
      name: "",
      rows: 0,
      width: 0,
      height: 0,
      src: "",
      alt: "",
      placeholder: "",
      selected: false,
      hidden: false,
      open: false,
      dataset: {},
      attributes: new Map(),
      listeners: new Map(),
      children: [],
      parentElement: null,
      ownerDocument: null,
      scrollHeight: 0,
      scrollTop: 0,
      clientHeight: 0,
      setAttribute(k, v) {
        this.attributes.set(k, String(v));
      },
      getAttribute(k) {
        return this.attributes.get(k) ?? null;
      },
      addEventListener(type, fn) {
        const arr = this.listeners.get(type) ?? [];
        arr.push(fn);
        this.listeners.set(type, arr);
      },
      removeEventListener(type, fn) {
        const arr = this.listeners.get(type) ?? [];
        this.listeners.set(
          type,
          arr.filter(f => f !== fn),
        );
      },
      dispatch(type, ev = {}) {
        for (const fn of this.listeners.get(type) ?? []) {
          fn({ preventDefault() {}, ...ev });
        }
      },
      appendChild(child) {
        if (child.parentElement) child.remove();
        child.parentElement = this;
        this.children.push(child);
        return child;
      },
      prepend(child) {
        if (child.parentElement) child.remove();
        child.parentElement = this;
        this.children.unshift(child);
      },
      append(...nodes) {
        for (const n of nodes) this.appendChild(n);
      },
      insertBefore(node, ref) {
        if (node.parentElement) node.remove();
        node.parentElement = this;
        const idx = ref ? this.children.indexOf(ref) : -1;
        if (idx >= 0) this.children.splice(idx, 0, node);
        else this.children.push(node);
        return node;
      },
      remove() {
        if (!this.parentElement) return;
        const idx = this.parentElement.children.indexOf(this);
        if (idx >= 0) this.parentElement.children.splice(idx, 1);
        this.parentElement = null;
      },
      replaceChildren(...nodes) {
        for (const c of this.children) c.parentElement = null;
        this.children = [];
        this.append(...nodes);
      },
      querySelector() {
        return null;
      },
      get firstChild() {
        return this.children[0] ?? null;
      },
      get nextSibling() {
        if (!this.parentElement) return null;
        const idx = this.parentElement.children.indexOf(this);
        return idx >= 0 ? (this.parentElement.children[idx + 1] ?? null) : null;
      },
      focus() {},
      click() {
        this.dispatch("click");
      },
      requestSubmit() {
        this.dispatch("submit");
      },
    };
    return el;
  };

  const doc = {
    documentElement: { lang: "en" },
    createElement(tag) {
      const el = createEl(tag);
      el.ownerDocument = doc;
      return el;
    },
  };
  const root = doc.createElement("div");
  return { doc, root };
}

function findAll(node, predicate, out = []) {
  if (predicate(node)) out.push(node);
  for (const child of node.children ?? []) {
    findAll(child, predicate, out);
  }
  return out;
}

test("Peer RightDockTab ordering, 24-char truncation, multi-contributor container isolation, and unmount fallback", () => {
  assert.equal(truncateDockTabTitle("Short Tab", 24), "Short Tab");
  const longTitle = "123456789012345678901234567890";
  const truncated = truncateDockTabTitle(longTitle, 24);
  assert.equal(Array.from(truncated).length, 24);
  assert.ok(truncated.endsWith("…"));

  // Check createDockStore manual vs auto-open unmount fallback at narrow 390x844 viewport!
  const compactDock = createDockStore(390);
  assert.equal(compactDock.store.getSnapshot().isCompactViewport, true);
  assert.equal(compactDock.store.getSnapshot().leftOpen, false);

  compactDock.autoOpenPluginTab("pkg.alpha:surface");
  assert.equal(compactDock.store.getSnapshot().rightOpen, true);
  assert.equal(compactDock.store.getSnapshot().rightAutoOpenedByPlugin, true);
  compactDock.reconcilePluginTabs(new Set());
  assert.equal(
    compactDock.store.getSnapshot().rightOpen,
    false,
    "auto-opened plugin tab must close the right dock on unmount",
  );
  assert.ok(rightDockTabEquals(compactDock.store.getSnapshot().rightTab, DEFAULT_RIGHT_DOCK_TAB));

  compactDock.selectRightTab({ kind: "plugin", key: "pkg.alpha:surface" });
  assert.equal(compactDock.store.getSnapshot().rightOpen, true);
  assert.equal(compactDock.store.getSnapshot().rightAutoOpenedByPlugin, false);
  compactDock.reconcilePluginTabs(new Set());
  assert.equal(
    compactDock.store.getSnapshot().rightOpen,
    true,
    "manually opened dock must stay open and fall back to 'files' when plugin tab unmounts",
  );
  assert.ok(rightDockTabEquals(compactDock.store.getSnapshot().rightTab, DEFAULT_RIGHT_DOCK_TAB));
});

test("Central store subscription fences activeSessionId across all switch paths and isolates peer plugin tabs", () => {
  const { root } = makeFakeDocument();
  const controller = new WorkbenchController();
  controller.store.setState(s => ({ ...s, activeSessionId: "sess-initial" }));
  const slots = new SlotRegistry();

  const seenMounts = [];
  const disposeBeta = slots.forGeneration("pkg.beta@1", "pkg.beta").register({
    id: "inspector",
    slot: "sidebar.right.tab",
    order: 20,
    title: "Beta Inspector With Very Long Title Beyond Twenty Four Chars",
    render(container, ctx) {
      container.dataset.renderedBy = "beta";
      seenMounts.push({ who: "beta", sessionId: ctx.sessionId, check: ctx.isActionValid });
    },
  });
  const disposeAlpha = slots.forGeneration("pkg.alpha@1", "pkg.alpha").register({
    id: "metrics",
    slot: "sidebar.right.tab",
    order: 10,
    title: "Alpha Metrics",
    render(container, ctx) {
      container.dataset.renderedBy = "alpha";
      seenMounts.push({ who: "alpha", sessionId: ctx.sessionId, check: ctx.isActionValid });
    },
  });

  const mounted = mountWorkbenchApp(root, { controller, slots });
  try {
    assert.equal(slots.activeSessionId, "sess-initial");

    // Verify peer tab button order: built-ins first, then plugin tabs sorted by (order, pluginId, id)!
    const tabButtons = findAll(root, n => typeof n.dataset?.dockTab === "string");
    assert.deepEqual(
      tabButtons.map(b => b.dataset.dockTab),
      [
        "files",
        "review",
        "terminal",
        "tasks",
        `plugin:${pluginDockKey("pkg.alpha", "metrics")}`,
        `plugin:${pluginDockKey("pkg.beta", "inspector")}`,
      ],
    );
    const betaBtn = tabButtons[5];
    assert.equal(Array.from(betaBtn.textContent).length, 24);
    assert.equal(betaBtn.title, "Beta Inspector With Very Long Title Beyond Twenty Four Chars");

    // Select Alpha tab: ONLY Alpha renders into its isolated container; Beta does NOT render!
    mounted.dock.selectRightTab({ kind: "plugin", key: pluginDockKey("pkg.alpha", "metrics") });
    assert.equal(seenMounts.length, 1);
    assert.equal(seenMounts[0].who, "alpha");
    assert.equal(seenMounts[0].sessionId, "sess-initial");
    assert.equal(seenMounts[0].check(), true);

    const containers = findAll(root, n => n.className === "rsi-plugin-dock-container");
    assert.equal(containers.length, 1);
    assert.equal(containers[0].dataset.renderedBy, "alpha");

    // Simulate non-click session switches (createSession / workspace switch / fork) directly via store state!
    controller.store.setState(s => ({ ...s, activeSessionId: "sess-created" }));
    assert.equal(slots.activeSessionId, "sess-created");
    assert.equal(seenMounts[0].check(), false, "previous session action token must invalidate immediately");
    assert.equal(seenMounts.length, 2, "active plugin tab must remount with fresh sessionId");
    assert.equal(seenMounts[1].sessionId, "sess-created");
    assert.equal(seenMounts[1].check(), true);

    controller.store.setState(s => ({ ...s, activeSessionId: null }));
    assert.equal(slots.activeSessionId, null);
    assert.equal(seenMounts[1].check(), false);
    assert.equal(seenMounts[2].sessionId, null);

    // Unmounting Alpha while manually selected falls back cleanly to built-in 'files'!
    disposeAlpha();
    assert.ok(rightDockTabEquals(mounted.dock.store.getSnapshot().rightTab, DEFAULT_RIGHT_DOCK_TAB));
    disposeBeta();
  } finally {
    mounted.dispose();
  }
});
