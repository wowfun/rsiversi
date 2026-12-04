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

test("Peer RightDockTab ordering, 24-char truncation, and manual vs auto-open unmount fallback", () => {
  assert.equal(truncateDockTabTitle("Short Tab", 24), "Short Tab");
  const longTitle = "123456789012345678901234567890";
  const truncated = truncateDockTabTitle(longTitle, 24);
  assert.equal(Array.from(truncated).length, 24);
  assert.ok(truncated.endsWith("…"));

  const compactDock = createDockStore(390);
  assert.equal(compactDock.store.getSnapshot().isCompactViewport, true);
  assert.equal(compactDock.store.getSnapshot().leftOpen, false);
  assert.equal("leftWidthPx" in compactDock.store.getSnapshot(), false);
  assert.equal("rightWidthPx" in compactDock.store.getSnapshot(), false);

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
