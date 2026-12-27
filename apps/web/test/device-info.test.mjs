import assert from "node:assert/strict";
import test from "node:test";
import { getClientInfo } from "../src/kernel/device-info.ts";

test("browser descriptions keep reduced versions and unavailable fields distinct", () => {
  const win = getClientInfo({userAgent:"Windows NT 10.0 Chrome/153.0.0.0 Safari/537.36 Edg/153.0.0.0"});
  assert.equal(win.browserName,"Edge");
  assert.equal(win.browserVersion,"153");
  assert.equal(win.platform,"Windows");
  assert.equal(win.missing.osVersion,"unavailable");
  const reduced = getClientInfo({userAgent:"(Linux; Android 10; K) AppleWebKit/537.36 Chrome/153.0.0.0 Mobile"});
  assert.equal(reduced.formFactor,"mobile");
  assert.equal(reduced.missing.osVersion,"unavailable");
  assert.equal(reduced.missing.model,"unavailable");
  const browser = getClientInfo({userAgent:"(Linux; Android 14; Device Build/2) Firefox/141.0 Mobile"});
  assert.equal(browser.model,"Device");
  assert.equal(browser.osVersion,"14");
  assert.equal(browser.evidence.osVersion,"user-agent");
});

test("desktop-mode tablets require matching browser features", () => {
  const nav = {userAgent:"(Macintosh; Intel Mac OS X 10_15_7) Version/18.1 Safari/604.1", platform:"MacIntel",maxTouchPoints:5};
  assert.equal(getClientInfo(nav).platform,"macOS");
  const tablet = getClientInfo({...nav,standalone:false});
  assert.equal(tablet.evidence.platform,"browser-feature");
  assert.equal(tablet.formFactor,"tablet");
  assert.equal(tablet.browserName,"Safari");
  assert.equal(tablet.missing.osVersion,"unavailable");
});

test("browser family recognizes Chrome on iOS and headless installations", () => {
  const phone = getClientInfo({userAgent:"iPhone OS 18_5 like Mac OS X CriOS/137.0.7151.79 Mobile/15E148 Safari/604.1"});
  assert.equal(phone.browserName, "Chrome");
  assert.equal(phone.platform, "iOS");
  const desktop = getClientInfo({userAgent:"Linux x86_64 HeadlessChrome/153.0.0.0 Safari/537.36"});
  assert.equal(desktop.browserName, "Chrome");
  assert.equal(desktop.browserVersion, "153");
  assert.equal(desktop.evidence.browserName, "user-agent");
});
