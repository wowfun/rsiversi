import cases from "../../../crates/rsi/desktop-bridge/guest-addresses.json" with {type:"json"};
import assert from "node:assert/strict";
import test from "node:test";
import {
  isSidebarBrowserEnabled,
  MAX_BROWSER_URL_LENGTH,
  parseBrowserAddress,
  SIDEBAR_BROWSER_SHORTCUT_DEFAULTS,
  writeWebSidebarBrowserEnabled,
} from "../src/features/sidebar-browser/url.ts";
import {
  BROWSER_CHECKPOINT_STORAGE_KEY,
  BrowserNavigation,
  loadBrowserCheckpoints,
  MAX_BROWSER_CHECKPOINTS,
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
  assert.deepEqual(parseBrowserAddress("https://[broken", appOrigin), { ok: false, reason: "invalid" });
  assert.deepEqual(parseBrowserAddress("http://localhost:5173", "null"), {
    ok: false, reason: "application-origin",
  });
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
  assert.equal(nav.status, "empty");
  assert.equal(nav.canGoBack, false);
  assert.equal(nav.canGoForward, false);

  const r1 = nav.navigate({ kind: "https", url: "https://one.example/", title: "one.example" });
  assert.equal(nav.status, "loading");
  assert.equal(r1.replaceFrame, false);
  nav.frameLoaded();
  assert.equal(nav.status, "known");

  nav.navigate({ kind: "https", url: "https://two.example/", title: "two.example" });
  nav.frameLoaded();
  assert.equal(nav.canGoBack, true);
  assert.equal(nav.canGoForward, false);

  // Second load on same revision signals cross-origin navigation to unreadable URL.
  nav.frameLoaded();
  assert.equal(nav.status, "unknown");
  assert.equal(nav.canGoBack, false);
  assert.equal(nav.canGoForward, false);

  // Reload returns to the last controlled URL.
  const r3 = nav.reload();
  assert.equal(r3?.target.url, "https://two.example/");
  nav.frameLoaded();
  assert.equal(nav.status, "known");
  assert.equal(nav.canGoBack, true);

  const backReq = nav.back();
  assert.equal(backReq?.target.url, "https://one.example/");
  nav.frameLoaded();
  assert.equal(nav.canGoForward, true);

  for (let i = 0; i < MAX_BROWSER_HISTORY + 15; i++) {
    nav.navigate({ kind: "https", url: `https://page-${i}.example/`, title: `page-${i}.example` });
  }
  assert.equal(nav.canGoForward, false);
  for (let i = 1; i < MAX_BROWSER_HISTORY; i++) assert.ok(nav.back());
  assert.equal(nav.current.url, "https://page-15.example/");
  assert.equal(nav.back(), undefined);
});

test("A later navigation supersedes exactly the frame whose load is still pending", () => {
  const nav = new BrowserNavigation();
  const target = {kind:"https",url:"https://one.example/first",title:"one.example"};
  assert.equal(nav.navigate(target).replaceFrame,false);
  assert.equal(nav.reload().replaceFrame,true);
  nav.frameLoaded();
  assert.equal(nav.navigate({...target,url:"https://one.example/second"}).replaceFrame,false);
  assert.equal(nav.back().replaceFrame,true);
  assert.equal(nav.current,target);
  nav.frameLoaded();
  nav.navigate(target);
  assert.equal(nav.canGoBack,false);
  assert.equal(nav.canGoForward,true);
});

test("Web browser fragments load a document even on Reload and history traversal", () => {
  const nav = new BrowserNavigation();
  const page = {kind:"https",url:"https://one.example/a%23b",title:"one.example"};
  const anchor = {...page,url:page.url + "#notes"};
  nav.navigate(page);
  nav.frameLoaded();
  assert.equal(nav.navigate(anchor).replaceFrame,true);
  nav.frameLoaded();
  assert.equal(nav.reload().replaceFrame,true);
  nav.frameLoaded();
  assert.equal(nav.back().replaceFrame,false);
  nav.frameLoaded();
  assert.deepEqual(nav.forward(),{target:anchor,replaceFrame:true});
});

test("Sidebar Browser platform defaults, shortcut bindings, and restart checkpoints", () => {
  const storage = memoryStorage();
  assert.equal(isSidebarBrowserEnabled(false, storage), true);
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

  const target = parseBrowserAddress("https://example.com/docs").target;
  const blank = {id:"blank"};
  const saved = [{id:"first", target}, blank];
  saveBrowserCheckpoints([blank, blank], saved, storage);
  assert.deepEqual(JSON.parse(storage.getItem(BROWSER_CHECKPOINT_STORAGE_KEY)), [target.url]);
  storage.setItem(BROWSER_CHECKPOINT_STORAGE_KEY, JSON.stringify([
    target.url, "file:///etc/passwd", "http://127.0.0.1:8787/", null, {url:target.url,title:"Unverified label"},
  ]));
  assert.deepEqual(loadBrowserCheckpoints("http://127.0.0.1:8787", storage), [target]);
  saveBrowserCheckpoints(saved, [blank], storage);
  assert.equal(storage.getItem(BROWSER_CHECKPOINT_STORAGE_KEY), null);
});

test("browser checkpoints retain only the latest 24 saved addresses, in tab order", () => {
  const storage = memoryStorage();
  const tabs = Array.from({length: MAX_BROWSER_CHECKPOINTS + 3}, (_, i) => ({
    id: String(i), target: parseBrowserAddress(`https://example.com/${i}`).target,
  }));
  const latest = tabs.slice(-MAX_BROWSER_CHECKPOINTS).map(tab => tab.target);
  saveBrowserCheckpoints([], [...tabs, {id:"blank"}], storage);
  assert.deepEqual(JSON.parse(storage.getItem(BROWSER_CHECKPOINT_STORAGE_KEY)), latest.map(tab => tab.url));
  let writes = 0;
  const recorder = {setItem() { writes++; }, removeItem() { writes++; }};
  saveBrowserCheckpoints([...tabs, {id:"blank"}], tabs, recorder);
  saveBrowserCheckpoints(tabs, tabs.slice(2), recorder);
  assert.equal(writes,0);
  saveBrowserCheckpoints(tabs, tabs.slice(0,-2), recorder);
  assert.equal(writes,1);
  storage.setItem(BROWSER_CHECKPOINT_STORAGE_KEY, JSON.stringify(tabs.map(tab => tab.target.url)));
  assert.deepEqual(loadBrowserCheckpoints(undefined, storage), latest);
});

test("browser checkpoints fit every escaped address and ignore oversized records intact", () => {
  const storage = memoryStorage();
  const url = "https://example.com/#".padEnd(MAX_BROWSER_URL_LENGTH, "\\");
  const {target} = parseBrowserAddress(url);
  const tabs = Array.from({length:MAX_BROWSER_CHECKPOINTS}, (_, i) => ({id:String(i), target}));
  saveBrowserCheckpoints([], tabs, storage);
  assert.deepEqual(loadBrowserCheckpoints(undefined, storage), tabs.map(tab => tab.target));

  const oversized = JSON.stringify(["x".repeat(MAX_BROWSER_CHECKPOINTS * 2 * MAX_BROWSER_URL_LENGTH), target.url]);
  storage.setItem(BROWSER_CHECKPOINT_STORAGE_KEY, oversized);
  assert.deepEqual(loadBrowserCheckpoints(undefined, storage), []);
  assert.equal(storage.getItem(BROWSER_CHECKPOINT_STORAGE_KEY), oversized);
});

test("blocked Web storage leaves the optional browser usable without persistence", () => {
  const previous = Object.getOwnPropertyDescriptor(globalThis, "localStorage");
  Object.defineProperty(globalThis, "localStorage", {configurable:true, get() { throw new Error("blocked"); }});
  try {
    assert.equal(isSidebarBrowserEnabled(false), true);
    assert.equal(isSidebarBrowserEnabled(true), true);
    writeWebSidebarBrowserEnabled(true);
    assert.deepEqual(loadBrowserCheckpoints(), []);
    saveBrowserCheckpoints([{id:"first",target:{url:"https://example.com/"}}], []);
  } finally {
    if (previous) Object.defineProperty(globalThis, "localStorage", previous);
    else delete globalThis.localStorage;
  }
});

test("guest addresses obey the same origin, link-local and byte rules as Desktop", () => {
  for (const url of cases.allowed) assert.equal(parseBrowserAddress(url,cases.origin).ok,true,url);
  for (const url of cases.blocked) assert.equal(parseBrowserAddress(url,cases.origin).ok,false,url);
  for (const [input,url] of cases.entered) {
    const parsed = parseBrowserAddress(input,cases.origin);
    assert.equal(parsed.target?.url,url);
    assert.equal(parsed.target.title,new URL(url).hostname);
  }
  const max = "https://example.com/".padEnd(16 * 1024,"a");
  assert.equal(parseBrowserAddress(max,cases.origin).ok,true);
  for (const input of [max+"a", max.slice(0,-2)+" x", max.slice(0,-8)+"中"]) {
    assert.deepEqual(parseBrowserAddress(input,cases.origin),{ok:false,reason:"too-long"});
  }
});
