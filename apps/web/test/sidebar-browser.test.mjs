import assert from "node:assert/strict";
import test from "node:test";
import {
  isSidebarBrowserEnabled,
  parseBrowserAddress,
  SIDEBAR_BROWSER_SHORTCUT_DEFAULTS,
  writeWebSidebarBrowserEnabled,
} from "../src/features/sidebar-browser/url.ts";
import {
  BrowserNavigation,
  loadBrowserCheckpoints,
  MAX_BROWSER_HISTORY,
  saveBrowserCheckpoints,
} from "../src/features/sidebar-browser/navigation.ts";

function memoryStorage() {
  const map = new Map();
  return {
    getItem: key => (map.has(key) ? map.get(key) : null),
    setItem: (key, value) => map.set(key, String(value)),
    removeItem: key => map.delete(key),
  };
}

test("parseBrowserAddress enforces HTTP(S) allowlist, rejects credentials/schemes/applicationOrigin", () => {
  const appOrigin = "http://127.0.0.1:8787";

  const bare = parseBrowserAddress("example.com/docs?q=1", appOrigin);
  assert.equal(bare.ok, true);
  assert.equal(bare.target.kind, "https");
  assert.equal(bare.target.url, "https://example.com/docs?q=1");
  assert.equal(bare.target.title, "example.com");

  const loopback = parseBrowserAddress("http://127.0.0.1:5173/app", appOrigin);
  assert.equal(loopback.ok, true);
  assert.equal(loopback.target.kind, "http");
  assert.equal(loopback.target.url, "http://127.0.0.1:5173/app");

  assert.deepEqual(parseBrowserAddress("   ", appOrigin), { ok: false, reason: "empty" });
  assert.deepEqual(parseBrowserAddress("file:///etc/passwd", appOrigin), { ok: false, reason: "protocol" });
  assert.deepEqual(parseBrowserAddress("javascript:alert(1)", appOrigin), { ok: false, reason: "protocol" });
  assert.deepEqual(parseBrowserAddress("data:text/html,hi", appOrigin), { ok: false, reason: "protocol" });
  assert.deepEqual(parseBrowserAddress("blob:https://example.com/1", appOrigin), { ok: false, reason: "protocol" });
  assert.deepEqual(parseBrowserAddress("https://user:pass@example.com/", appOrigin), { ok: false, reason: "credentials" });
  assert.deepEqual(parseBrowserAddress("http://127.0.0.1:8787/document/", appOrigin), {
    ok: false,
    reason: "application-origin",
  });
});

test("BrowserNavigation transitions loading -> known -> unknown and bounds history", () => {
  const nav = new BrowserNavigation();
  assert.equal(nav.snapshot.navigation.status, "empty");
  assert.equal(nav.canGoBack, false);
  assert.equal(nav.canGoForward, false);

  const r1 = nav.navigate({ kind: "https", url: "https://one.example/", title: "one.example" });
  assert.equal(nav.snapshot.navigation.status, "loading");
  nav.frameLoaded(r1.revision);
  assert.equal(nav.snapshot.navigation.status, "known");

  const r2 = nav.navigate({ kind: "https", url: "https://two.example/", title: "two.example" });
  nav.frameLoaded(r2.revision);
  assert.equal(nav.canGoBack, true);
  assert.equal(nav.canGoForward, false);

  // Second load on same revision signals cross-origin navigation to unreadable URL.
  nav.frameLoaded(r2.revision);
  assert.equal(nav.snapshot.navigation.status, "unknown");
  assert.equal(nav.canGoBack, false);
  assert.equal(nav.canGoForward, false);

  // Reload returns to the last controlled URL.
  const r3 = nav.reload();
  assert.equal(r3?.target.url, "https://two.example/");
  nav.frameLoaded(r3.revision);
  assert.equal(nav.snapshot.navigation.status, "known");
  assert.equal(nav.canGoBack, true);

  const backReq = nav.back();
  assert.equal(backReq?.target.url, "https://one.example/");
  nav.frameLoaded(backReq.revision);
  assert.equal(nav.canGoForward, true);

  for (let i = 0; i < MAX_BROWSER_HISTORY + 15; i++) {
    nav.navigate({ kind: "https", url: `https://page-${i}.example/`, title: `page-${i}.example` });
  }
  assert.equal(nav.snapshot.entries.length, MAX_BROWSER_HISTORY);
});

test("Sidebar Browser platform defaults, shortcut bindings, and restart checkpoints", () => {
  const storage = memoryStorage();
  assert.equal(isSidebarBrowserEnabled(false, storage), false);
  assert.equal(isSidebarBrowserEnabled(true, storage), true);

  writeWebSidebarBrowserEnabled(true, storage);
  assert.equal(isSidebarBrowserEnabled(false, storage), true);
  writeWebSidebarBrowserEnabled(false, storage);
  assert.equal(isSidebarBrowserEnabled(false, storage), false);

  assert.equal(SIDEBAR_BROWSER_SHORTCUT_DEFAULTS["desktop:macos"], "Mod+KeyT");
  assert.equal(SIDEBAR_BROWSER_SHORTCUT_DEFAULTS["desktop:windows"], "Mod+KeyT");
  assert.equal(SIDEBAR_BROWSER_SHORTCUT_DEFAULTS["desktop:linux"], "Mod+KeyT");
  assert.equal(SIDEBAR_BROWSER_SHORTCUT_DEFAULTS["web:macos"], "Mod+Alt+KeyT");
  assert.equal(SIDEBAR_BROWSER_SHORTCUT_DEFAULTS["web:windows"], "Mod+Alt+KeyT");
  assert.equal(SIDEBAR_BROWSER_SHORTCUT_DEFAULTS["web:linux"], "");

  saveBrowserCheckpoints(
    [
      { id: "b1", title: "Example Docs", url: "https://example.com/docs" },
      { id: "bad", title: "Bad", url: "file:///etc/passwd" },
      { id: "self", title: "Self", url: "http://127.0.0.1:8787/" },
    ],
    storage,
  );
  const restored = loadBrowserCheckpoints("http://127.0.0.1:8787", storage);
  assert.deepEqual(restored, [
    { id: "b1", title: "Example Docs", url: "https://example.com/docs" },
  ]);
});
