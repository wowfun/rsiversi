import assert from "node:assert/strict";
import test from "node:test";
import {
  DEFAULT_RIGHT_DOCK_TAB,
  SIDEBAR_AUTO_COLLAPSE,
  SIDEBAR_COLLAPSED,
  SIDEBAR_DEFAULT,
  SIDEBAR_DRAWER_BREAKPOINT,
  createDockStore,
  maxInspectorWidth,
  pluginDockKey,
  rightDockTabEquals,
  truncateDockTabTitle,
} from "../src/kernel/dockkit.ts";
import { SlotRegistry } from "../src/kernel/slots.ts";

test("Peer RightDockTab ordering, 24-char truncation, and manual vs auto-open unmount fallback", () => {
  assert.equal(truncateDockTabTitle("Short Tab"), "Short Tab");
  const prefix = "🌐".repeat(23);
  assert.equal(truncateDockTabTitle(prefix + "📂"),prefix + "📂");
  assert.equal(truncateDockTabTitle(prefix + "📂x"),prefix + "…");
  assert.equal(truncateDockTabTitle("📂".repeat(16)),"📂".repeat(16));
  const longTitle = "123456789012345678901234567890";
  const truncated = truncateDockTabTitle(longTitle);
  assert.equal(Array.from(truncated).length, 24);
  assert.ok(truncated.endsWith("…"));

  const compactDock = createDockStore(390);
  assert.equal(compactDock.store.getSnapshot().isCompactViewport, true);
  assert.equal(compactDock.store.getSnapshot().leftOpen, false);
  assert.equal("leftWidthPx" in compactDock.store.getSnapshot(), false);
  assert.equal("rightWidthPx" in compactDock.store.getSnapshot(), false);

  compactDock.syncViewportWidth(1024);
  compactDock.autoOpenPluginTab("pkg.alpha:surface");
  compactDock.syncViewportWidth(390);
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
    "manually opened dock must stay open and fall back to Start when plugin tab unmounts",
  );
  assert.ok(rightDockTabEquals(compactDock.store.getSnapshot().rightTab, DEFAULT_RIGHT_DOCK_TAB));
});

test("SlotRegistry orders peer contributions deterministically, isolates generations, and invalidates stale session action tokens", () => {
  const slots = new SlotRegistry();
  slots.setActiveSession("sess-initial");

  const disposeBeta = slots.forGeneration("pkg.beta@1", "pkg.beta").register({
    id: "inspector",
    slot: "sidebar.right.tab",
    order: 20,
    title: "Beta Inspector",
    render() {},
  });
  const disposeAlpha = slots.forGeneration("pkg.alpha@1", "pkg.alpha").register({
    id: "metrics",
    slot: "sidebar.right.tab",
    order: 10,
    title: "Alpha Metrics",
    render(_el, ctx) {
      seenTokens.push(ctx);
    },
  });

  const seenTokens = [];
  const ordered = slots.contributionsFor("sidebar.right.tab");
  assert.deepEqual(
    ordered.map(c => pluginDockKey(c.pluginId, c.id)),
    [pluginDockKey("pkg.alpha", "metrics"), pluginDockKey("pkg.beta", "inspector")],
  );

  const container = { replaceChildren() {}, appendChild() {} };
  const unmountAlpha = slots.mountContribution(ordered[0], container, "right-tab:alpha");
  assert.equal(seenTokens.length, 1);
  assert.equal(seenTokens[0].sessionId, "sess-initial");
  assert.equal(seenTokens[0].isActionValid(), true);

  slots.setActiveSession("sess-next");
  assert.equal(seenTokens[0].isActionValid(), false, "session switch invalidates prior mount token");
  unmountAlpha();

  slots.discardGeneration("pkg.beta@1");
  assert.deepEqual(
    slots.contributionsFor("sidebar.right.tab").map(c => c.pluginId),
    ["pkg.alpha"],
  );
  disposeAlpha();
  disposeBeta();
});

test("a stale slot disposer preserves the replacement registration and its mounted content", () => {
  const slots = new SlotRegistry();
  const registrar = slots.forGeneration("notes@1", "notes");
  const host = { textContent: "", replaceChildren() { this.textContent = ""; } };
  let cleanups = 0;
  const contribution = {
    id: "notes", slot: "sidebar.right.tab", order: 1,
    render(el) { el.textContent = "First"; return () => { cleanups++; }; },
  };
  const removeFirst = registrar.register(contribution);
  const unmountFirst = slots.mountContribution(slots.contributionsFor(contribution.slot)[0], host, "notes");
  const removeNext = registrar.register({ ...contribution, render(el) { el.textContent = "Second"; } });
  unmountFirst();
  const next = slots.contributionsFor(contribution.slot)[0];
  const unmountNext = slots.mountContribution(next, host, "notes");
  removeFirst();
  assert.deepEqual(slots.contributionsFor(contribution.slot), [next]);
  unmountFirst();
  assert.equal(cleanups, 1);
  assert.equal(host.textContent, "Second");
  removeNext();
  unmountNext();
  assert.equal(host.textContent, "");
  assert.deepEqual(slots.contributionsFor(contribution.slot), []);
});

test("moving and discarding contributions publish the affected slots together", () => {
  const slots = new SlotRegistry();
  const composer = "conversation.composer.toolbar";
  const inspector = "sidebar.right.tab";
  const registrar = slots.forGeneration("notes@1", "notes");
  const entry = {id: "editor", slot: composer, order: 1, render() {}};
  const removeEditor = registrar.register(entry);
  const original = slots.contributionsFor(composer);
  const observed = [];
  const watch = slot => slots.subscribe(slot, () => observed.push([
    slot, slots.contributionsFor(composer).length, slots.contributionsFor(inspector).length,
  ]));
  const unwatchComposer = watch(composer);
  const unwatchInspector = watch(inspector);
  const removeInspector = registrar.register({...entry, slot: inspector});
  removeEditor();
  assert.deepEqual(observed, [[composer, 0, 1], [inspector, 0, 1]]);
  assert.equal(original.length, 1);
  registrar.register({...entry, id: "stamp"});
  observed.length = 0;
  slots.discardGeneration("notes@1");
  removeInspector();
  assert.deepEqual(observed, [[composer, 0, 0], [inspector, 0, 0]]);
  unwatchComposer();
  unwatchInspector();
  registrar.register(entry);
  assert.equal(observed.length, 2);
});

test("out-of-order replacements and late cleanup keep the current generation intact", () => {
  const slots = new SlotRegistry();
  const name = "sidebar.footer.action";
  const one = slots.forGeneration("page@1", "page");
  const two = slots.forGeneration("page@2", "page");
  const entry = (id, order) => ({slot:name, id, order, render() {}});
  const oldB = one.register(entry("b", 5));
  one.register(entry("z", 9));
  one.register(entry("a", 5));
  one.register(entry("c", 5));
  two.register(entry("b", 5));
  const before = slots.contributionsFor(name);
  const keys = () => slots.contributionsFor(name).map(item => item.id + item.pluginGenerationId.at(-1));
  assert.deepEqual(keys(), ["a1","b1","b2","c1","z1"]);
  const latest = one.register(entry("b", 10));
  oldB();
  assert.deepEqual(keys(), ["a1","b2","c1","z1","b1"]);
  assert.equal(before[1].order, 5);
  const stop = slots.subscribe(name, () => {
    stop();
    one.register(entry("b", 3));
  });
  slots.discardGeneration("page@1");
  latest();
  assert.deepEqual(keys(), ["b1","b2"]);
  slots.discardGeneration("page@1");
  assert.deepEqual(keys(), ["b2"]);
});

test("unchanged drawer and tab selections do not publish a layout", () => {
  const dock = createDockStore(390);
  let changes = 0;
  dock.store.subscribe(() => { changes++; });
  dock.closeCompactDrawers();
  assert.equal(changes, 0);
  dock.autoOpenPluginTab("search");
  dock.autoOpenPluginTab("search");
  assert.equal(changes, 1);
  dock.selectRightTab({kind:"plugin", key:"search"});
  dock.selectRightTab({kind:"plugin", key:"search"});
  assert.equal(changes, 2);
  dock.reconcilePluginTabs(new Set());
  assert.equal(dock.store.getSnapshot().rightOpen,true);
  assert.equal(changes, 3);
  dock.closeCompactDrawers();
  dock.closeCompactDrawers();
  assert.equal(changes, 4);
});

test("swapping a fullscreen inspector for navigation retires its placement", () => {
  const dock = createDockStore(1024);
  dock.toggleLeft();
  dock.autoOpenPluginTab("mail");
  dock.toggleFullscreen();
  dock.syncViewportWidth(767);
  dock.toggleLeft();
  const layout = dock.store.getSnapshot();
  assert.equal(layout.leftOpen, true);
  assert.equal(layout.rightOpen, false);
  assert.equal(layout.fullscreen, false);
  assert.equal(layout.rightAutoOpenedByPlugin, false);
  dock.syncViewportWidth(768);
  assert.equal(dock.store.getSnapshot().leftOpen, false);
  dock.toggleLeft();
  dock.syncViewportWidth(1024);
  assert.equal(dock.store.getSnapshot().leftOpen, false);
});

test("a window menu keeps inline navigation independent of the compact inspector", () => {
  const dock = createDockStore(1024, true);
  const current = dock.store.getSnapshot;
  assert.equal(current().leftOpen, true);
  dock.syncViewportWidth(1023);
  assert.equal(current().leftOpen, false);
  dock.toggleLeft();
  for (const width of [768, 767, 520]) {
    dock.syncViewportWidth(width);
    assert.equal(current().sidebarMode, "narrow");
    assert.equal(current().isCompactViewport, width < 768);
    const before = current();
    dock.closeCompactDrawers();
    assert.equal(current(), before);
    assert.equal(current().leftOpen, true);
  }
  dock.toggleRight();
  assert.equal(current().leftOpen, false);
  dock.toggleLeft();
  assert.equal(current().rightOpen, false);
  dock.syncViewportWidth(519);
  assert.equal(current().sidebarMode, "drawer");
  assert.equal(current().leftOpen, false);
  dock.toggleLeft();
  dock.closeCompactDrawers();
  assert.equal(current().leftOpen, false);
  dock.syncViewportWidth(1024);
  assert.equal(current().leftOpen, true);
});

test("the inspector reserves the conversation column only while sharing its row", () => {
  assert.equal(maxInspectorWidth(1099, SIDEBAR_DEFAULT), 769);
  assert.equal(maxInspectorWidth(1100, SIDEBAR_DEFAULT), 420);
  assert.equal(maxInspectorWidth(1100, SIDEBAR_COLLAPSED), 644);
  assert.equal(maxInspectorWidth(1100, 0), 700);
  assert.equal(maxInspectorWidth(1440, 0), 1008);
});

test("Web navigation collapses below 1024px and becomes a drawer below 768px", () => {
  assert.equal(SIDEBAR_AUTO_COLLAPSE, 1024);
  assert.equal(SIDEBAR_DRAWER_BREAKPOINT, 768);

  const dock = createDockStore(1440);
  assert.equal(dock.store.getSnapshot().leftOpen, true);
  assert.equal(dock.store.getSnapshot().sidebarMode, "wide");
  assert.equal(dock.store.getSnapshot().isCompactViewport, false);

  // Crossing 1025 -> 1023 auto-collapses left sidebar to 56px rail while preserving wide pref
  dock.syncViewportWidth(1025);
  assert.equal(dock.store.getSnapshot().leftOpen, true);
  dock.syncViewportWidth(1023);
  assert.equal(dock.store.getSnapshot().sidebarMode, "narrow");
  assert.equal(dock.store.getSnapshot().leftOpen, false);

  // Opening the inspector clears a temporary expansion.
  dock.toggleLeft();
  assert.equal(dock.store.getSnapshot().leftOpen, true);
  dock.selectRightTab({ kind: "builtin", tab: "files" });
  assert.equal(dock.store.getSnapshot().leftOpen, false);

  dock.toggleLeft();
  dock.selectRightTab({kind:"builtin",tab:"tasks"});
  assert.equal(dock.store.getSnapshot().leftOpen, true, "switching tabs retains a later user expansion");
  dock.selectRightTab({kind:"builtin",tab:"files"});

  // The current inspector becomes the drawer at compact widths.
  dock.syncViewportWidth(769);
  assert.equal(dock.store.getSnapshot().sidebarMode, "narrow");
  assert.equal(dock.store.getSnapshot().isCompactViewport, false);
  dock.syncViewportWidth(767);
  assert.equal(dock.store.getSnapshot().isCompactViewport, true);
  assert.equal(dock.store.getSnapshot().leftOpen, false);
  assert.equal(dock.store.getSnapshot().rightOpen, true);
  assert.deepEqual(dock.store.getSnapshot().rightTab, {kind:"builtin",tab:"files"});

  // 390 opens drawer on toggleLeft and closes on closeCompactDrawers
  dock.syncViewportWidth(390);
  dock.toggleLeft();
  assert.equal(dock.store.getSnapshot().rightOpen, false);
  assert.equal(dock.store.getSnapshot().leftOpen, true);
  dock.closeCompactDrawers();
  assert.equal(dock.store.getSnapshot().leftOpen, false);

  // Returning to 1440 restores wide preference (expanded)
  dock.syncViewportWidth(1440);
  assert.equal(dock.store.getSnapshot().leftOpen, true);
  assert.equal(dock.store.getSnapshot().sidebarMode, "wide");
  assert.equal(dock.store.getSnapshot().isCompactViewport, false);
});

test("each live shell is a split / floating tab and only Host-confirmed closure retires it", () => {
  const dock = createDockStore(1440);
  const a = {kind:"terminal",id:"one"}, b = {kind:"terminal",id:"two"};
  const read = () => dock.store.getSnapshot();
  dock.selectSession("abc");
  dock.syncTerminalTabs(["one"],"one");
  dock.syncTerminalTabs(["one","two"],"two");
  assert.deepEqual(read().openTabs,[a,b]);
  assert.deepEqual(read().rightTab,b);
  dock.openInSplit(a);
  assert.deepEqual(read().secondaryTab,a);
  dock.floatTab(a);
  assert.deepEqual(read().floating[0].tab,a);
  dock.closeOtherTabs(b);
  assert.deepEqual(read().openTabs,[a,b]);
  dock.syncTerminalTabs(["two"]);
  assert.equal(read().floating.length,0);
  assert.deepEqual(read().openTabs,[b]);
  dock.selectSession("def");
  assert(!read().openTabs.some(tab => tab.kind === "terminal"));
  dock.selectSession("abc");
  assert.deepEqual(read().openTabs,[b]);
  dock.syncTerminalTabs([]);
  assert.deepEqual(read().rightTab,DEFAULT_RIGHT_DOCK_TAB);
});
