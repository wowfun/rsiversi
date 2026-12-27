import assert from 'node:assert/strict';
import { createHash } from 'node:crypto';
import http from 'node:http';
import { mkdir, writeFile } from 'node:fs/promises';
import { join } from 'node:path';
import test from 'node:test';
import { chromium } from 'playwright';
import { localPreviewDocument } from '../../../apps/web/scripts/build-workbench.mjs';
import { serveWorkbenchAsset } from './workbench-assets.mjs';
import { openSidebarSettings, emulateTheme, openComposerFileChooser, chooseConversationAction, selectBlankWorkspace, colorContrast, launchBrowserOptions } from './workbench-browser.mjs';
import { checkServiceExtensions } from './service-extensions-browser.mjs';
import { checkTurnOutline } from './turn-outline-browser.mjs';
import { checkActionCards } from './action-cards-browser.mjs';

const previewHtmlBytes = await localPreviewDocument();

for (const locale of ['en', 'zh-CN']) {
  test(`Chromium workbench interactions (${locale})`, () => checkWorkbench(locale));
}

async function checkImageTransfer(page, menu) {
  await page.evaluate(() => {
    const mock = window.__E2E__;
    mock.order = [];
    window.showSaveFilePicker = async () => {
      mock.order.push("pick");
      throw new DOMException("canceled", "AbortError");
    };
    mock.controller.mux.callRaw = async route => {
      mock.order.push(route.split("/").at(-3));
      await new Promise(resolve => { mock.finishImage = resolve; });
      const canvas = document.createElement("canvas");
      canvas.width = 3;
      canvas.height = 2;
      const blob = await new Promise(resolve => canvas.toBlob(resolve,"image/jpeg"));
      return {binaryBytes:new Uint8Array(await blob.arrayBuffer()),jsonText:JSON.stringify(blob.type)};
    };
    Object.defineProperty(navigator,"clipboard",{value:{
      async write([item]) {
        mock.order.push("clipboard");
        const png = await item.getType("image/png");
        const bitmap = await createImageBitmap(png);
        mock.result = [png.type, bitmap.width, bitmap.height];
        bitmap.close();
      },
    }});
  });
  await menu('save-as');
  await menu('copy-image');
  assert.deepEqual(await page.evaluate(() => window.__E2E__.order),['pick','workspace-image','clipboard']);
  await page.evaluate(() => window.__E2E__.finishImage());
  await page.waitForFunction(() => window.__E2E__.result);
  assert.deepEqual(await page.evaluate(() => window.__E2E__.result),['image/png',3,2]);
}

async function checkFilePrompts(browser, origin, locale) {
  const page = await browser.newPage({locale, hasTouch:true, viewport:{width:320,height:844}});
  try {
    await page.goto(origin + '/workbench');
    await page.waitForFunction(() => window.__E2E__?.controller.store.getSnapshot().activeSessionId);
    const path = 'docs/$&' + 'x'.repeat(131) + '.jpg';
    await page.evaluate(path => {
      const mock = window.__E2E__;
      const mux = mock.controller.mux;
      const call = mux.call.bind(mux);
      mock.changes = [];
      mux.call = async (route, request, ...args) => {
        if (route.endsWith('/files/tree/1/read') && request.input.path) {
          const name = path.slice(5);
          const key = Array.from(new TextEncoder().encode(path), b => b.toString(16).padStart(2,'0')).join('');
          return {body:{entries:[{kind:'file', name, path:key}], total:1, truncated:false}};
        }
        if (!route.includes('/files/') || !route.endsWith('/mutation')) return call(route, request, ...args);
        const {target, input} = request;
        mock.changes.push(input.path ?? input.to);
        if (route.endsWith('/delete/2/mutation')) await new Promise(resolve => { mock.finishDelete = resolve; });
        if (route.endsWith('/rename/2/mutation')) return {target, body:{...input, to:'other.txt'}};
        return {target, body:{...input, bytes:0, version:'v1'}};
      };
    }, path);
    await chooseConversationAction(page, 'button[data-dock-tab="files"]');
    const folder = page.locator('.rsi-file-dir-summary').filter({hasText:'docs'});
    await folder.press('Enter');
    assert.equal(await folder.getAttribute('aria-expanded'), 'true');
    const label = locale === 'en' ? 'File actions' : '文件操作';
    const folderMenu = page.getByRole('button', {name:label + ': docs', exact:true});
    const opener = page.getByRole('button', {name:label + ': ' + path.slice(5), exact:true});
    await opener.waitFor();
    await page.keyboard.press('Tab');
    assert(await folderMenu.evaluate(el => document.activeElement === el));
    assert.equal((await opener.boundingBox()).x, (await folderMenu.boundingBox()).x);
    const nested = page.getByRole('button', {name:path.slice(5), exact:true});
    assert.equal((await nested.boundingBox()).height, (await folder.boundingBox()).height);
    assert.equal(await nested.getAttribute('title'), path.slice(5));
    const actions = page.locator(".rsi-context-menu:not(.rsi-submenu)");
    const focused = control => control.evaluate(el => el === document.activeElement);
    const newAction = actions.locator('[data-menu-action=new]');
    const child = page.locator('.rsi-submenu');
    const back = child.locator('[data-menu-back]');
    const first = child.locator('[data-menu-action=new-file]');
    await opener.tap();
    await newAction.tap();
    await first.waitFor();
    assert(await actions.isHidden() && await back.isVisible() && await focused(first));
    if (process.env.RSI_WEB_REPORT) await page.screenshot({path:join(process.env.RSI_WEB_REPORT,"file-subpage-"+locale+".png")});
    await back.tap();
    assert(await focused(newAction));
    await page.keyboard.press('ArrowRight');
    await page.keyboard.press('End');
    assert(await focused(child.locator('[data-menu-action=new-folder]')));
    await page.keyboard.press('ArrowLeft');
    assert(await focused(newAction));
    await page.keyboard.press('Enter');
    assert(await focused(first));
    await page.setViewportSize({width:1340,height:800});
    await actions.waitFor();
    assert(await focused(first) && await back.isHidden());
    const mainRect = await actions.boundingBox();
    const subRect = await child.boundingBox();
    assert(subRect.x+subRect.width <= mainRect.x || subRect.x >= mainRect.x+mainRect.width);
    const openerRect = await opener.boundingBox();
    assert(openerRect.x >= mainRect.x && openerRect.x <= mainRect.x+mainRect.width);
    if (process.env.RSI_WEB_REPORT) await page.screenshot({path:join(process.env.RSI_WEB_REPORT,"file-submenu-"+locale+".png")});
    await page.keyboard.press("Escape");
    assert(await focused(newAction));
    if (await page.evaluate(() => matchMedia("(any-hover: hover)").matches)) await newAction.hover();
    else await newAction.tap();
    await child.waitFor();
    await first.click();
    const createField = page.locator('.rsi-file-inline-form').getByRole('textbox');
    assert.equal(await createField.inputValue(),'docs/');
    await createField.press('Escape');
    await page.setViewportSize({width:320,height:240});
    await opener.click();
    await page.keyboard.press("End");
    const last = actions.getByRole("menuitem").last();
    assert(await focused(last));
    if (process.env.RSI_WEB_REPORT) await page.screenshot({path:join(process.env.RSI_WEB_REPORT,"file-menu-"+locale+".png")});
    const bounds = await actions.boundingBox();
    assert(bounds.y >= 0 && bounds.y + bounds.height <= 240, "the full menu must fit a short viewport");
    assert(await last.evaluate(el => el.getBoundingClientRect().bottom <= innerHeight));
    assert.equal(await opener.getAttribute("aria-expanded"), "true");
    await page.keyboard.press("ArrowDown");
    assert(await focused(actions.getByRole("menuitem").first()));
    await page.keyboard.press("Escape");
    assert(await focused(opener));
    assert.equal(await opener.getAttribute("aria-expanded"), "false");
    await page.setViewportSize({width:320,height:844});
    await nested.press("Shift+F10");
    const resize=await actions.evaluate(menu=>{
      const focused=document.activeElement;
      window.dispatchEvent(new Event("resize"));
      return [menu.matches(":popover-open"),focused===document.activeElement,menu.contains(document.activeElement)];
    });
    console.info("resize during menu",JSON.stringify(resize));
    assert.deepEqual(resize,[true,true,true]);
    await page.keyboard.press("End");
    await page.setViewportSize({width:320,height:240});
    await page.waitForFunction(()=>document.activeElement?.getAttribute("role")==="menuitem" &&
      document.activeElement.getBoundingClientRect().bottom<=innerHeight);
    const end=await last.boundingBox();
    assert(end && end.y>=0 && end.y+end.height<=240 && await focused(last),JSON.stringify(end));
    console.info("focused menu end",JSON.stringify(end));
    if (process.env.RSI_WEB_REPORT) await page.screenshot({path:join(process.env.RSI_WEB_REPORT,"menu-resize-"+locale+".png")});
    await page.keyboard.press("Escape");
    await page.setViewportSize({width:320,height:844});
    for (const key of ["Shift+F10", "ContextMenu"]) {
      await nested.press(key);
      await actions.waitFor({timeout:1900});
      await page.keyboard.press("Escape");
      assert(await focused(opener));
    }
    await nested.click({button:"right"});
    await actions.waitFor();
    await page.keyboard.press("Tab");
    assert(await actions.isHidden());
    await opener.click();
    const closedAction = await actions.getByRole("menuitem").last().elementHandle();
    await opener.click();
    assert(await actions.isHidden(), "pressing the same trigger toggles the menu");
    await opener.click();
    await closedAction.evaluate(action => action.click());
    assert(await actions.isVisible());
    await folderMenu.click();
    assert.equal(await opener.getAttribute("aria-expanded"), "false");
    assert.equal(await folderMenu.getAttribute("aria-expanded"), "true");
    await folder.click();
    assert(await actions.isHidden());
    await folder.click();
    const form = page.locator('.rsi-file-inline-form');
    const create = page.locator('[data-file-toolbar-action="new-file"]');
    const field = form.getByRole('textbox');
    const changes = () => page.evaluate(() => window.__E2E__.changes);
    const menu = async action => {
      await opener.click();
      await page.locator('[data-menu-action="' + action + '"]').click();
    };
    await checkImageTransfer(page, menu);
    await menu('delete');
    assert((await form.textContent()).includes(path));
    const retired = await form.elementHandle();
    assert(await form.evaluate(f => {
      const nav = f.closest('nav');
      return document.activeElement === f.querySelector('[type=button]') && nav.scrollWidth === nav.clientWidth
        && [...f.querySelectorAll('button')].every(b => b.offsetHeight >= 44);
    }));
    await page.keyboard.press('Escape');
    assert(await opener.evaluate(b => b === document.activeElement));
    const resubmit = f => f.dispatchEvent(new Event('submit', {bubbles:true, cancelable:true}));
    await retired.evaluate(resubmit);
    assert.deepEqual(await changes(), []);

    await menu('delete');
    await form.evaluate(f => { f.requestSubmit(); f.requestSubmit(); });
    await create.click();
    const name = ' space.txt ';
    await field.fill(name);
    await page.evaluate(() => window.__E2E__.finishDelete());
    assert.equal(await field.inputValue(),name);
    await field.press('Enter');
    assert.deepEqual(await changes(),[path,name]);
    assert(await create.evaluate(b => b === document.activeElement));

    await menu('rename');
    await field.fill('docs/new.txt');
    await field.press('Enter');
    await form.waitFor({state:'hidden'});
    const status = page.locator('.rsi-file-action-status');
    assert.match(await status.textContent(), /Check the current file|请先检查当前文件/);
    await create.click();
    await field.fill('retired');
    const inactive = await form.elementHandle();
    await page.locator('#rsi-inspector [data-action="close-inspector"]').click();
    await inactive.evaluate(resubmit);
    assert.deepEqual(await changes(),[path,name,'docs/new.txt']);
  } finally {
    await page.close();
  }
}

async function checkLocalFrameIsolation(context, origin, locale) {
  const page = await context.newPage();
  try {
    let network = 0;
    await page.route("**/preview-local.html",async route => {
      const response = await route.fetch();
      await route.fulfill({response,headers:{...response.headers(),
        "content-security-policy":"sandbox allow-scripts; default-src 'none'; script-src 'unsafe-inline' blob:; style-src 'unsafe-inline' blob:; img-src data: blob:; font-src blob: data:; connect-src 'none'; worker-src blob:; frame-src 'none'; base-uri 'none'; object-src 'none'; frame-ancestors "+origin+"; form-action 'none'",
      }});
    });
    await page.route("**/blocked-by-preview",route => { network++; return route.abort(); });
    await page.goto(origin + "/workbench");
    await page.setContent('<iframe sandbox="allow-scripts" src="/preview-local.html"></iframe>');
    await page.evaluate(locale => {
      window.__TAURI_INTERNALS__ = {invoke(){ throw Error("Native IPC must be inaccessible"); }};
      const html = '<h1>Quarterly</h1><link rel="stylesheet" href="local.css"><script src="local.js"></script>' +
        '<script>document.querySelector("h1").textContent = window.local; ' +
        'fetch("/blocked-by-preview").catch(()=>document.body.dataset.blocked="true");</script>' +
        '<iframe src="/blocked-by-preview"></iframe><a href="/blocked-by-preview">Blocked</a>';
      document.querySelector("iframe").contentWindow.postMessage({
        name:"report.html",mime:"text/html",bytes:new TextEncoder().encode(html),locale,assets:new Map([
          ["local.js",{kind:"script",data:'window.local="Executed";'}],
          ["local.css",{kind:"stylesheet",data:"h1{color:rgb(11,93,83)}"}],
        ]),
      },"*");
    },locale);
    const outer = page.frameLocator("iframe");
    const inner = outer.frameLocator("iframe.html-sandbox-host");
    const staticTitle = inner.getByRole("heading",{name:"Quarterly"});
    await staticTitle.waitFor();
    assert.equal(await outer.locator("iframe").getAttribute("sandbox"),"");
    assert.equal(await inner.locator("script, iframe, [href]").count(),0);
    await outer.locator(".preview-bar button").nth(1).click();
    const title = inner.getByRole("heading",{name:"Executed"});
    await title.waitFor();
    await inner.locator('body[data-blocked="true"]').waitFor();
    assert.equal(await title.evaluate(el=>getComputedStyle(el).color),"rgb(11, 93, 83)");
    assert.equal(await outer.locator("iframe").getAttribute("sandbox"),"allow-scripts");
    const refused = el => {
      if (window.origin !== "null" || window.__TAURI_INTERNALS__) return false;
      try { window.top.__TAURI_INTERNALS__.invoke(); }
      catch (error) { return error.name === "SecurityError"; }
      return false;
    };
    assert.equal(await title.evaluate(refused),true);
    assert.equal(await outer.locator("body").evaluate(refused),true);
    await outer.locator(".preview-bar button").nth(2).click();
    await outer.locator("pre").waitFor();
    assert.equal(await outer.locator("iframe").count(),0);
    await outer.locator(".preview-bar button").first().click();
    await staticTitle.waitFor();
    assert.equal(network,0);
  } finally { await page.close(); }
}

async function checkImageViewer(context, origin, locale) {
  const page = await context.newPage();
  try {
    await page.setContent('<style>body{margin:0}</style><iframe width="390" height="460" sandbox="allow-scripts" src="' + origin + '/preview-local.html"></iframe>');
    const frame = page.frames().find(frame => frame.url().endsWith('/preview-local.html'));
    const send = content => page.evaluate(([content,locale]) => {
      const bytes = new TextEncoder().encode(content);
      document.querySelector("iframe").contentWindow.postMessage({
        name:"sample.svg", mime:"image/svg+xml", bytes, locale,
      }, "*");
    }, [content, locale]);
    await send('<svg xmlns="http://www.w3.org/2000/svg" width="800" height="600"/>');
    await frame.waitForFunction(() => document.querySelector("img")?.naturalWidth === 800);
    const image = frame.locator("img");
    const stage = frame.locator(".img-stage");
    const size = () => image.evaluate(el => Math.round(el.getBoundingClientRect().width));
    const buttons = frame.locator(".preview-bar button");
    const fit = await size();
    assert.ok(fit > 300 && fit < 390);
    const plus = frame.getByRole("button", {name: locale === "en" ? "Zoom in" : "放大"});
    const initialX = (await plus.boundingBox()).x;
    await plus.click();
    assert.equal(await size(), fit + 200, "zoom steps start at the fitted scale");
    await frame.getByRole("button", {name: locale === "en" ? "Actual size" : "原始尺寸"}).click();
    await plus.click();
    assert.equal((await plus.boundingBox()).x, initialX);
    assert.equal(await size(), 1000);
    assert.equal(await frame.locator(".meta-pill").textContent(), "125%");
    const edges = await stage.evaluate(el => {
      const image = el.querySelector("img");
      el.scrollLeft = el.scrollWidth;
      const right = image.getBoundingClientRect().right;
      el.scrollLeft = 0;
      return [image.getBoundingClientRect().left,el.clientWidth-right];
    });
    assert.ok(edges.every(value => value >= 0), JSON.stringify(edges));
    await stage.evaluate(el => el.addEventListener("pointerdown", event => {
      el.dataset.dragPointer = event.pointerId;
    }, {once:true}));
    await page.mouse.move(232,210);
    await page.mouse.down();
    await page.mouse.move(126,210);
    assert.ok(await stage.evaluate(el => el.scrollLeft > 0));
    const pointerId = Number(await stage.getAttribute("data-drag-pointer"));
    await stage.dispatchEvent("pointercancel", {pointerId:pointerId+1});
    assert.equal(await stage.evaluate(el => el.classList.contains("is-panning")), true);
    await stage.dispatchEvent("pointercancel", {pointerId});
    assert.equal(await stage.evaluate(el => el.classList.contains("is-panning")), false);
    await page.mouse.up();
    const anchor = await stage.evaluate(el => {
      const image = el.querySelector("img");
      const x = 140;
      const fraction = () => (x - image.getBoundingClientRect().left) / image.getBoundingClientRect().width;
      const before = fraction();
      el.dispatchEvent(new WheelEvent("wheel", {deltaY:-10, ctrlKey:true, clientX:x, clientY:175}));
      return { drift:Math.abs(fraction()-before)*image.getBoundingClientRect().width, width:image.width };
    });
    assert.ok(anchor.width > 1000 && anchor.drift <= 1, JSON.stringify(anchor));
    await buttons.first().click();
    assert.equal(await size(),fit);
    await page.locator("iframe").evaluate(el => { el.width = "275"; });
    await frame.waitForFunction(() => {
      const width = document.querySelector("img").getBoundingClientRect().width;
      return width < 275 && document.querySelector(".meta-pill").textContent === Math.round(width / 8) + "%";
    });
    await send('<svg xmlns="http://www.w3.org/2000/svg" width="2000" height="500"/>');
    await frame.waitForFunction(() => document.querySelector("img")?.naturalWidth === 2000
      && document.querySelector(".meta-pill")?.textContent);
    assert.equal(await buttons.nth(1).isDisabled(),true);
    const smallFit = await size();
    await stage.dispatchEvent("wheel", {ctrlKey:true, deltaY:40});
    assert.equal(await size(),smallFit);
    await send("invalid");
    await frame.getByRole("status").filter({hasText: locale === "en" ? "could not be read" : "无法"}).waitFor();
    assert.equal(await image.count(),0);
  } finally { await page.close(); }
}

async function checkPreviewRace(browser, origin, locale) {
  const page = await browser.newPage({locale,hasTouch:true,viewport:{width:390,height:844}});
  try {
    await page.goto(origin + '/workbench');
    await page.evaluate(() => {
      const env = window.__E2E__;
      env.reads = 0;
      env.nextPreview = () => {
        env.reads++;
        return {version:"v"+env.reads,body:"Draft "+env.reads};
      };
      env.app.dock.selectRightTab({kind:"builtin",tab:"files"});
    });
    const nav = page.locator('#rsi-file-navigator');
    await nav.locator('.rsi-file-dir-summary').click();
    await nav.getByRole('button',{name:'notes.txt',exact:true}).click();
    const preview = page.locator('.rsi-file-viewer');
    const status = preview.getByRole("status");
    const frame = preview.locator(".rsi-inline-preview");
    await frame.getByText("Draft 3").waitFor();
    assert.match(await status.innerText(),locale==="en" ? /keeps changing/ : /持续变更/);
    assert.equal(await page.evaluate(()=>window.__E2E__.reads),3);
    assert(await preview.evaluate(el=>el.scrollHeight<=el.clientHeight+1));
    if (process.env.RSI_WEB_REPORT) await page.screenshot({path:join(process.env.RSI_WEB_REPORT,"changing-"+locale+".png")});
    await page.evaluate(()=>{
      const env=window.__E2E__;
      [...env.fileWatches].find(w=>w.input.path==="docs/notes.txt").invalidate();
    });
    await frame.getByText("Draft 4").waitFor();
    assert(await status.isHidden());
    assert.equal(await page.evaluate(()=>window.__E2E__.reads),4);
    console.info("changing file", JSON.stringify({initial:3,afterInvalidation:4,noticeCleared:true}));
  } finally { await page.close(); }
}

async function checkPreviewDeadline(browser, origin, locale, stall) {
  const page = await browser.newPage({locale, hasTouch:true, viewport:{width:1440,height:900}});
  await page.clock.install();
  await page.goto(origin + '/workbench');
  await page.waitForFunction(() => window.__E2E__?.controller.store.getSnapshot().activeSessionId);
  const useHtmlFrame = stall !== 'watch';
  const entryName = useHtmlFrame ? 'notes.html' : 'notes.txt';
  const entryPath = 'docs/' + entryName;
  if (useHtmlFrame) await page.evaluate(() => { window.__E2E__.htmlPreviewEntry = true; });
  await chooseConversationAction(page, 'button[data-dock-tab="files"]');
  await page.locator('.rsi-file-dir-summary').filter({hasText:'docs'}).click();
  const reads = () => page.evaluate(() =>
    window.__E2E__.rpcLog.filter(call => call.path.endsWith('/files/read-lines/1/read')).length);
  const watches = () => page.evaluate(() => Array.from(window.__E2E__.fileWatches, w => w.input.path).sort());
  const frame = Promise.withResolvers();
  if (stall === 'watch') await page.evaluate(p => { window.__E2E__.stallWatch = p; }, entryPath);
  else await page.route('**/preview-local.html', route => frame.resolve(route), {times:1});
  await page.getByRole('button', {name:entryName, exact:true}).click();
  assert.deepEqual(await watches(), ['', 'docs', entryPath]);
  if (stall !== 'watch') {
    await frame.promise;
    assert.equal(await reads(), 1);
  }
  await page.clock.fastForward(15_000);
  const status = page.locator('.rsi-file-viewer [role="status"]');
  assert.match(await status.innerText(), locale === 'en' ? /timed out/ : /超时/);
  if (stall === 'watch') {
    assert.deepEqual(await watches(), ['', 'docs']);
    assert.equal(await reads(), 1, "the body starts before watch readiness");
    await page.evaluate(() => { delete window.__E2E__.stallWatch; });
  } else {
    assert.equal(await page.locator('.rsi-file-viewer iframe').count(), 0);
    await (await frame.promise).abort();
    if (stall === 'changed') await page.evaluate(p => {
      const mock = window.__E2E__;
      mock.fileBody = 'Replaced after the timeout';
      [...mock.fileWatches].find(w => w.input.path === p).disconnect();
    }, entryPath);
  }
  const retry = status.getByRole('button', {name:locale === 'en' ? 'Try again' : '重试'});
  const box = await retry.boundingBox();
  assert(box.width >= 44 && box.height >= 44);
  if (process.env.RSI_WEB_REPORT && stall === 'frame') {
    await page.screenshot({path:join(process.env.RSI_WEB_REPORT,'viewer-retry-'+locale+'.png')});
  }
  await retry.press('Enter');
  if (useHtmlFrame) {
    const host = page.frameLocator('.rsi-file-preview iframe').locator('.html-sandbox-host');
    await host.waitFor();
    if (stall === 'changed') {
      assert.equal((await host.contentFrame().locator('body').innerText()).trim(), 'Replaced after the timeout');
    }
  } else {
    const body = page.locator('.rsi-file-preview .rsi-inline-preview pre');
    await body.waitFor();
    if (stall === 'changed') assert.equal(await body.innerText(), 'Replaced after the timeout');
  }
  assert.equal(await reads(), stall === 'frame' ? 1 : 2, 'retry should reuse only a still watched read');
  assert.deepEqual(await watches(), ['', 'docs', entryPath]);
  assert(await status.isHidden());
  assert(await page.evaluate(() => document.activeElement.closest('.rsi-file-preview > header') !== null));
  await page.close();
}

async function checkFloatingBrowserDrag(page, frame) {
  const toggle = page.locator('[data-dock-action="float"]');
  await toggle.click();
  const grip = page.locator(".rsi-dock-grip");
  const hitsFrame = () => frame.evaluate(el => {
    const r = el.getBoundingClientRect();
    return document.elementFromPoint(r.x + r.width / 2, r.y + r.height / 2) === el;
  });
  const start = await grip.boundingBox();
  assert.equal(await hitsFrame(), true);
  await grip.evaluate(el => {
    el.addEventListener("gotpointercapture", event => el.releasePointerCapture(event.pointerId), {once:true});
  });
  await page.mouse.move(start.x + 10, start.y + 10);
  await page.mouse.down();
  try {
    assert.equal(await hitsFrame(), false);
    await page.mouse.move(start.x + 12, start.y + 12);
    const target = await frame.boundingBox();
    await page.mouse.move(target.x + 20, target.y + 20);
  } finally {
    await page.mouse.up();
  }
  assert.equal(await hitsFrame(), true);
  const moved = await grip.boundingBox();
  assert(moved.y - start.y > 50);
  await page.mouse.move(moved.x + 10, moved.y + 10);
  await page.mouse.down();
  await page.evaluate(() => window.dispatchEvent(new Event("blur")));
  await page.mouse.move(moved.x - 30, moved.y - 36);
  await page.mouse.up();
  assert.deepEqual(await grip.boundingBox(), moved);
  assert.equal(await hitsFrame(), true);
  await page.locator('[data-dock-action="dock"]').click();
}

async function checkSidebarBrowser(browser, origin, locale) {
  const page = await browser.newPage({ locale, hasTouch:true });
  const failures = [];
  page.on("pageerror", error => failures.push(error.message));
  await page.setViewportSize({width:1440, height:900});
  await page.addInitScript(() => {
    window.checkpoints = [];
    for (const key of ["setItem", "removeItem"]) {
      const op = Storage.prototype[key];
      Storage.prototype[key] = function(name, ...args) {
        if (name === "rsi.sidebarBrowser.tabs.v1") window.checkpoints.push(key);
        return op.call(this, name, ...args);
      };
    }
  });
  const requests = [];
  await page.route("https://*.example/**", route => {
    const host = new URL(route.request().url()).hostname;
    requests.push(host);
    return route.fulfill({contentType:"text/html",body:"<p>Local fixture</p>",
      headers:host === "blocked.example" ? {"X-Frame-Options":"DENY"} : {}});
  });
  const action = name => page.locator(`#rsi-inspector-content [data-browser-action="${name}"]`);
  const columns = page.locator('[data-dock-strip-tab^="browser:"]');
  const address = page.locator("#rsi-inspector-content .rsi-browser-address");
  const writes = () => page.evaluate(() => window.checkpoints);
  const open = () => chooseConversationAction(page,'[data-action="new-browser-tab"]');
  const toggle = () => chooseConversationAction(page,'[data-action="toggle-web-browser"]');
  try {
    await page.goto(origin + "/workbench");
    await page.waitForFunction(() => Boolean(window.__E2E__));
    assert.equal(await page.locator('[data-action="new-browser-tab"]').count(), 0);
    await toggle();
    await open();
    assert.equal(await address.evaluate(el => el === document.activeElement), true);
    for (const site of ["one.example","blocked.example"]) {
      await address.fill(site);
      await address.press("Enter");
      await page.waitForSelector(`iframe[title="${site}"]`);
      assert.equal(await page.locator(".rsi-dock-header [aria-selected=true]").textContent(), site);
      if (site === "one.example") await checkFloatingBrowserDrag(page, page.locator('iframe[title="one.example"]'));
    }
    await page.locator(".rsi-browser-guidance").waitFor();
    assert.ok(await page.locator(".rsi-browser-guidance").textContent());
    for (const name of ["back","forward","reload","sandbox","sandbox"]) await action(name).click();
    assert.equal(await address.inputValue(),"https://blocked.example/");
    assert.deepEqual(await writes(),Array(4).fill("setItem"));
    for (const site of ["two.example","three.example"]) {
      await open();
      await address.fill(site);
      await address.press("Enter");
    }
    await page.locator("[data-close-browser-tab]").nth(1).click();
    await page.setViewportSize({width:320, height:640});
    await page.reload();
    await page.waitForFunction(() => Boolean(window.__E2E__));
    const before = requests.length;
    await open();
    assert.equal(await columns.count(),3);
    assert.equal(await address.inputValue(),"");
    await page.locator("[data-close-browser-tab]").last().click();
    await action("restore").waitFor();
    assert.equal(await page.locator(".rsi-browser-frame").count(),0);
    assert.equal(requests.length,before);
    assert.deepEqual(await writes(),[]);
    const geometry = await page.evaluate(() => {
      const rect = selector => document.querySelector(selector).getBoundingClientRect();
      const strip = rect(".rsi-dock-tablist");
      const active = rect('[data-dock-strip-tab][aria-selected="true"]');
      return {
        address:rect("#rsi-inspector-content .rsi-browser-address").width,
        visible:active.right <= strip.right + 1 && active.left >= strip.left - 1,
        small:[...document.querySelectorAll(".rsi-browser-toolbar button, .rsi-dock-header button")].filter(el => {
          const box = el.getBoundingClientRect();
          return box.width > 0 && (box.width < 44 || box.height < 44);
        }).map(el => el.className),
        scroll:document.querySelector("#rsi-inspector").scrollWidth,
      };
    });
    assert.ok(geometry.address >= 128 && geometry.visible && !geometry.small.length && geometry.scroll <= 320, JSON.stringify(geometry));
    for (const action of ["split", "float", "fullscreen"]) {
      assert.equal(await page.locator(`[data-dock-action="${action}"]`).isVisible(),false);
    }
    assert.equal((await page.locator("#rsi-inspector").boundingBox()).width,320);
    if (process.env.RSI_WEB_REPORT) await page.screenshot({path:join(process.env.RSI_WEB_REPORT,`browser-restore-${locale}.png`)});
    await action("restore").click();
    await page.frameLocator(".rsi-browser-frame").getByText("Local fixture").waitFor();
    assert.deepEqual(requests.slice(before),["three.example"]);
    assert.deepEqual(await writes(),[]);
    await page.evaluate(() => {
      window.__E2E__.app.dock.store.setState(s => ({
        ...s,
        openTabs: [
          { kind: "builtin", tab: "guide" },
          { kind: "builtin", tab: "files" },
          { kind: "builtin", tab: "review" },
          { kind: "builtin", tab: "terminal" },
          ...s.openTabs,
          { kind: "plugin", key: "ext.notes:scratchpad" },
        ],
      }));
    });
    const selected = page.locator(".rsi-dock-tab[aria-selected=true]");
    const focusedTab = () => page.locator(".rsi-dock-tab:focus").getAttribute("data-dock-strip-tab");
    await selected.focus();
    for (const [key, id] of [["Home","guide"],["ArrowRight","files"],["ArrowRight","review"],["ArrowRight","terminal"],["ArrowLeft","review"]]) {
      await page.keyboard.press(key);
      assert.equal(await focusedTab(),id);
      assert.equal(await selected.textContent(),"three.example");
    }
    await page.keyboard.press("End");
    assert.equal(await focusedTab(),"plugin:ext.notes:scratchpad");
    await page.keyboard.press("ArrowRight");
    assert.equal(await focusedTab(),"guide");
    await page.keyboard.press("ArrowRight");
    assert.equal(await focusedTab(),"files");
    assert.deepEqual(requests.slice(before),["three.example"]);
    assert.deepEqual(await writes(),[]);
    await page.keyboard.press("Enter");
    assert.equal(await focusedTab(),"files");
    assert.equal(await selected.getAttribute("data-dock-strip-tab"),"files");
    for (const width of [320,390]) {
      await page.setViewportSize({width,height:740});
      const metrics = await page.locator(".rsi-dock-tablist").evaluate(list => {
        const area = list.getBoundingClientRect();
        const activeEl = list.querySelector('[aria-selected="true"]');
        const r = activeEl.getBoundingClientRect();
        return {
          count: list.querySelectorAll(".rsi-dock-tab").length,
          activeVisible: r.left >= area.left - 1 && r.right <= area.right + 1,
          inspectorScrollWidth: document.querySelector("#rsi-inspector").scrollWidth,
        };
      });
      assert.ok(metrics.count >= 4 && metrics.activeVisible && metrics.inspectorScrollWidth <= width, JSON.stringify(metrics));
      for (const control of await page.locator(".rsi-file-nav-header button:visible, .rsi-file-row-menu:visible").all()) {
        const box = await control.boundingBox();
        assert.ok(box.width >= 44 && box.height >= 44 && box.x + box.width <= width,JSON.stringify(box));
      }
      if (process.env.RSI_WEB_REPORT) await page.screenshot({path:join(process.env.RSI_WEB_REPORT,`inspector-${locale}-${width}.png`)});
    }
    await columns.last().press("Space");
    assert.equal(await selected.textContent(),"three.example");
    assert.equal(await focusedTab(),await selected.getAttribute("data-dock-strip-tab"));
    await page.setViewportSize({width:1440, height:900});
    await page.locator('[data-action="close-inspector"]').click();
    await toggle();
    assert.equal(await page.locator(".rsi-browser-frame").count(),0);
    assert.equal(await columns.count(),0);
    await toggle();
    await open();
    assert.equal(await columns.count(),3);
    for (let i=0;i<3;i++) await page.locator("[data-close-browser-tab]").last().click();
    assert.deepEqual(await writes(),["setItem","removeItem"]);
    assert.deepEqual(failures,[]);
    await toggle();
  } finally {
    await page.close();
  }
}

async function checkPermissionLifetime(page) {
  const result = await page.evaluate(async () => {
    const {createPermissionPresets} = await import('/document/assets/features/composer/permission-presets.js');
    const writes = [];
    const picker = createPermissionPresets(document, async (command, mode) => { writes.push([command, mode]); return true; }, () => {});
    document.body.append(picker.button, picker.menu);
    const a = {}, b = {};
    const confirmAccess = draft => {
      picker.bind(undefined, draft);
      picker.button.click();
      picker.menu.querySelector('[data-permission-preset="danger-full-access"]').click();
      return document.querySelector('dialog.rsi-risk-dialog[open]');
    };

    const first = confirmAccess(a);
    const closed = new Promise(resolve => first.addEventListener('close', resolve, {once:true}));
    first.close('confirm');
    // A native close event arrives after synchronous navigation and reopening.
    picker.bind(undefined, b);
    const second = confirmAccess(a);
    await closed;
    picker.bind(undefined, b);
    const cancelled = !second.open;
    picker.dispose();
    picker.menu.remove();
    picker.button.remove();
    return {cancelled, writes};
  });
  assert.deepEqual(result, {cancelled:true, writes:[]});
}

async function checkWorkbench(locale) {
  let serverOrigin = '';
  const harnessJs = Buffer.from(
    `import { MuxCallError } from "/document/assets/kernel/mux-client.js";
import { SlotRegistry } from "/document/assets/kernel/slots.js";
import { WorkbenchController } from "/document/assets/models/session-store.js";
import { mountWorkbenchApp } from "/document/assets/plugins/workbench-view.js";

// Each fresh navigation starts an independent fixture. Reload exercises the stored geometry.
if (performance.getEntriesByType("navigation")[0]?.type === "navigate" && localStorage.getItem("rsi.sidebar-right.v1") !== null) {
  localStorage.removeItem("rsi.sidebar-right.v1");
}
const wsA = "1".repeat(64);
const wsB = "2".repeat(64);
const shaV1 = "a".repeat(64);

const rpcLog = [];
const sessionPresets = new Map([["sess_a",{preset_id:"standard", revision:{kind:"durable",control_seq:5}}]]);
const streams = new Map();
const lastScheduleDelivery = {message_id:"scheduled-2",target_session_id:"sess_b",lifetime_round:2,
  occurrence_ms:1750320000000,delivered_ms:1750320000000,available_ms:1750320060000};
const scheduleGroup = {position:{session_id:"sess_a"}, archived:false, exhausted:false, reminders:[
  {rule:{id:"review",prompt:"Send the review notes",active:true,consumed:false,due_ms:1885554000000,
    recurrence:{kind:"cron",expression:"0 9 * * 1-5",time_zone:"America/New_York"}},executing:false},
  {rule:{id:"hold",prompt:"Paused review",active:false,consumed:false,due_ms:1885554000000,recurrence:{kind:"every",interval_ms:3600000}},executing:false},
  {rule:{id:"once",prompt:"Remind me once",active:false,consumed:true,new_session_interval_secs:60,last_delivery:lastScheduleDelivery,recurrence:{kind:"once"}},executing:false},
]};
const settings = {
  "rsi.mcp": {scope_id:"b".repeat(32), revision:1, value:{servers:[
    {id:"sample", enabled:true, tools:["read","lookup"], transport:{kind:"streamable_http", url:"https://example.invalid/mcp"}},
    {id:"inactive", enabled:false, transport:{kind:"streamable_http", url:"https://other.invalid/mcp"}},
  ]}},
  "rsi.client": {scope_id:"c".repeat(32), revision:0,
  value:{web:{submit_key:"enter", busy_submit:"queue"},appearance:{theme:"system",content_font_size:14,code_font_size:11,terminal_font_size:13,text_font_family:"",code_font_family:"",terminal_font_family:""}}},
  "rsi.agent-presets": {scope_id:"a".repeat(32), revision:1, value:{default:"standard"}},
  "rsi.agent": {scope_id:"f".repeat(32), revision:3, value:{
    sandbox:"workspace-write",
    default_model:{deployment:"deepseek-prod", model:"deepseek-reasoner"},
    default_reasoning_effort:"high",
  }},
};
let exportMode = "valid_33mib";

const existingDeployment = {
  provider: "deepseek",
  config: {
    deployment: "deepseek-prod",
    endpoint: "https://api.deepseek.com",
    protocol: "responses",
    credential: { owner: "rsi.ai.provider.deepseek", slot: "default" },
    http_timeouts: { connect_ms: 5000, response_ms: 90000 },
    language_models: {
      "deepseek-reasoner": {
        context_window_tokens: 128000,
        default_output_reserve_tokens: 1200,
        max_output_reserve_tokens: 65536,
      },
    },
    reasoning_efforts: {
      "deepseek-reasoner": {
        supported: ["low", "high"],
        default: "high",
      },
    },
  },
};

function workspaceInventory(id) {
  if (id === wsA) {
    return {
      workspace_id: wsA,
      supported_location: true,
      plugins: [
        {
          plugin_id: "ws_card_a",
          title: "Workspace A Card",
          slot: "transcript_card",
          kind: "declarative",
          content_sha256: shaV1,
          approval_state: "approved",
          loaded: {
            workspace_id: wsA,
            plugin_id: "ws_card_a",
            content_sha256: shaV1,
            slot: "transcript_card",
            payload: {
              kind: "declarative",
              view: { title: "Workspace A Card", elements: [{ kind: "text", text: "Mounted in A" }] },
              actions: {},
            },
          },
        },
        {
          plugin_id: "ws_stale_disabled",
          title: "Disabled Legacy Plugin",
          slot: "transcript_card",
          kind: "declarative",
          approval_state: "disabled",
        },
      ],
    };
  }
  return { workspace_id: wsB, supported_location: true, plugins: [] };
}

const mockMux = {
  connected: true,
  hostEpoch: "ep_chromium",
  deviceId: "dev_chromium",
  onStatusChange(listener) { this.status = listener; return () => {}; },
  async connect() {},
  close() {},
  async ensureHostEpoch() { return "ep_chromium"; },
  async bootstrapIdentity() { return { deviceId: "dev_chromium", hostEpoch: "ep_chromium" }; },
  async callRaw(path, req) {
    if (path.endsWith("/files/read-lines/1/read") || path.endsWith("/files/workspace-image/1/read")) {
      rpcLog.push({ path, req });
      if (window.__E2E__.failFileRead) throw new Error("File read interrupted");
      const image = path.endsWith("/workspace-image/1/read");
      const preview = !image && window.__E2E__.nextPreview?.();
      return {
        jsonText: JSON.stringify(image ? "image/svg+xml" : {mime:"text/plain",version:preview?.version ?? "first"}),
        binaryBytes: new TextEncoder().encode(image
          ? '<svg xmlns="http://www.w3.org/2000/svg" width="4" height="3"/>'
          : preview?.body ?? window.__E2E__.fileBody ?? '<strong>Workspace 文本</strong>'),
      };
    }
    throw Error("Unexpected binary request " + path);
  },
  async call(path, req, signal) {
    if (path.includes("/session/reference-capture/")) {
      await new Promise(resolve => {
        window.__E2E__.finishReference = () => {
          resolve();
          return signal.aborted;
        };
      });
      return {target:req.target, body:{
        metadata: {
          source:{kind:"native", binding:{session_id:req.input.session_id}},
          target:{session_id:req.target}, capture:{kind:"suffix"},
        },
        preview:"Late capture",
      }};
    }
    if (path.includes("/files/complete-reference/")) {
      rpcLog.push({ path, req });
      if (req.input.query === "pending") await new Promise(resolve => { window.__E2E__.finishFileLookup = resolve; });
      if (req.input.query === "my docs/") return {body:{items:[
        {display_path:"my docs/a.md",path:"6d7920646f63732f612e6d64",kind:"file"},
      ], incomplete:false}};
      if (req.input.query === "my") return {body:{items:[
        {display_path:"my docs",path:"6d7920646f6373",kind:"directory"},
      ], incomplete:false}};
      if (req.input.query === "notes") return {body:{items:[
        {display_path:"docs/notes.txt", path:"646f63732f6e6f7465732e747874", kind:"file"},
        {display_path:"docs", path:"646f6373", kind:"directory"},
      ], incomplete:false}};
      return {body: {items: ["cost-$&.txt", "cost-$$.txt"].map(display_path => ({
        display_path, kind: "file",
        path: Array.from(new TextEncoder().encode(display_path), b => b.toString(16).padStart(2, "0")).join(""),
      })), incomplete: false}};
    }
    rpcLog.push({ path, req });
    if (path.includes("/browser-pairing/invite/")) throw new Error("Lost invitation reply");
    if (path.endsWith("/session/chat-import-limits/1/read")) return window.__E2E__.limits?.promise ?? null;
    if (path.endsWith("/session/preset-view/1/read")) {
      return {target:req.target, body:sessionPresets.get(req.target) ?? {preset_id:"standard", revision:null}};
    }
    if (path.endsWith("/session/select-published-preset/1/mutation")) {
      const view = {preset_id:req.input.preset_id, revision:{kind:"durable",control_seq:req.input.control_seq+1}};
      if (window.__E2E__.presetCommit) await window.__E2E__.presetCommit.promise;
      sessionPresets.set(req.target,view);
      return {target:req.target, body:view.revision.control_seq};
    }
    if (path.endsWith("/session/is-host-owner/1/read")) return {target:req.target, body:window.__E2E__.owner !== false};
    if (path.endsWith("/session/commands/2/read")) return {target:req.target, body:{revision:{kind:"durable",control_seq:12},
      commands:[{id:"rsi.plan-policy.command",name:"plan",description:"Plan",draft_safe:true,
        composer_input:{kind:"text",hint:"[off|message]",attachments:true}},
        {id:"rsi.goal.command",name:"goal",description:"Set a Goal",draft_safe:true,composer_input:null},
        {id:"private.structured",name:"hidden",description:"Structured",draft_safe:false,composer_input:null}]}};
    if (path.endsWith("/session/goal-control/2/mutation")) {
      if (window.__E2E__.unknownGoal) throw new MuxCallError("outcome_unknown","Goal receipt unavailable");
      return {target:req.target,body:{command:{request_id:req.input.request_id,command:"rsi.goal.command"}}};
    }
    if (path.endsWith("/session/command-status/1/read")) return {target:req.target,body:null};
    if (path.endsWith("/session/prepare-application-commands/1/mutation")) {
      return {target:req.target,body:{kind:"durable",control_seq:42}};
    }
    if (path.endsWith("/session/execute-command/3/mutation")) {
      if (window.__E2E__.unknownReminder && req.input.command === "rsi.schedule.change") {
        window.__E2E__.unknownReminder = false;
        throw new MuxCallError("outcome_unknown","Reminder receipt unavailable");
      }
      if (window.__E2E__.rejectCommand) throw new Error("The command revision changed");
      if (window.__E2E__.holdReply) await new Promise(resolve => { window.__E2E__.reply = resolve; });
      return {target:req.target, body:{command:req.input.command,request_id:req.input.request_id,
        invocation_sha256:"e".repeat(64),outcome:{kind:"committed",control_seq:43}}};
    }
    if (path.endsWith("/session/stop-background-job/1/mutation")) return {target:req.target, body:null};
    if (path.endsWith("/session/team-tasks/2/read")) {
      return {target:req.target, body:req.input.map(({id,revision}) => "Read proposal " + id + "/" + revision)};
    }
    if (path.endsWith("/mcp-configuration/status/1/read")) {
      const probe = window.__E2E__.mcpStatus;
      if (probe && !probe.reads++) throw new Error("Status unavailable");
      return {settings_pending:false, fresh_ready:true, fresh_error:null,
        servers:probe ? [{id:"sample", ready:true, tools:[{name:"search"},{name:"read"}]}] : []};
    }
    if (path.endsWith("/session/create/12/mutation")) {
      return {creation:req,draft:{revision:0,header:{
        session_id:req.session_id,agent_preset_id:req.agent_preset_id,
        coordinates:{location:{kind:"local"},path:"/repo/a/checkout"},
      }}};
    }
    if (path.endsWith("/directory/open-targets/2/read")) return [
      {id:"file-manager",label:"Explorer",category:"file_manager"},
      {id:"system-default",label:"Default app",category:"system_default"},
      {id:"vscode",label:"VS Code",category:"editor"},
    ];
    if (path.endsWith("/directory-picker/settings-document/1/read")) return true;
    if (path.endsWith("/directory-picker/open-settings/1/mutation")) {
      return new Promise((resolve, reject) => {
        window.__E2E__.finishDocument = accepted => accepted ? resolve(null)
          : reject(new MuxCallError("outcome_unknown", "Unknown"));
      });
    }
    if (path.endsWith("/directory-picker/open-app/1/mutation")) {
      if (!window.__E2E__.holdApp) return null;
      return new Promise((resolve, reject) => {
        window.__E2E__.finishApp = accepted => accepted ? resolve(null)
          : reject(new MuxCallError("outcome_unknown", "Unknown"));
      });
    }
    if (path.endsWith("/directory-picker/reveal/1/mutation")) {
      return new Promise((resolve, reject) => {
        window.__E2E__.finishReveal = accepted => accepted ? resolve(null)
          : reject(new MuxCallError("domain", "Reveal outcome unknown", {kind:"reveal_unknown"}));
      });
    }
    if (path.endsWith("/session/hold-interaction/1/mutation")) return {target:req.target,body:true};
    if (path.includes("/session/answer-question/") || path.includes("/session/answer-approval/")) {
      return new Promise((resolve, reject) => {
        window.__E2E__.settleReview = accepted => accepted === "reject"
          ? reject(new MuxCallError("domain", "Review temporarily unavailable"))
          : resolve({target:req.target, body:accepted});
      });
    }
    if (path.endsWith("/profile-leaves/catalog/4/read")) {
      const page = {root:wsA, host_epoch:"catalog-epoch", profiles:[], leaves:[], next:null};
      if (!req.profile) {
        page.profiles = req.after ? ["omega"] : ["alpha", "beta"];
        page.next = req.after ? null : "beta";
      } else {
        if (req.profile === "alpha") await new Promise(resolve => { window.__E2E__.finishAlpha = resolve; });
        const name = req.after ? "second" : "first";
        const leaf = req.profile + "-" + name;
        const target = {root:wsA, profile:req.profile, leaf};
        const allowed = req.after ? ["enable", "disable"] : [];
        page.leaves = [{target, plugin:"rsi.fixture", enabled:window.__E2E__.savedLeaf === leaf, allowed}];
        page.next = req.after ? null : leaf;
      }
      return page;
    }
    if (path.endsWith("/profile-leaves/preview/4/read")) return {
      target:req.target, plugin:"rsi.fixture", digest:shaV1, previous_version:shaV1,
      host_epoch:"preview-epoch", previous_enabled:!req.change.enabled,
      enabled:req.change.enabled, effective_enabled:req.change.enabled,
    };
    if (path.endsWith("/profile-leaves/commit/4/mutation")) {
      window.__E2E__.savedLeaf = req.target.leaf;
      return {
        preview: {
          target: req.target, plugin: "rsi.fixture", digest: shaV1, previous_version: shaV1,
          host_epoch: "preview-epoch", previous_enabled: !req.change.enabled,
          enabled: req.change.enabled, effective_enabled: req.change.enabled,
        },
        outcome: { state: "saved", application: "applied", directory_synced: true },
      };
    }
    if (path.endsWith("/session/message-feedback/1/read")) return { body: window.__E2E__.feedback ?? null };
    if (path.endsWith("/session/change-message-feedback/1/mutation")) {
      const current = window.__E2E__.feedback ?? null;
      if ((current?.version ?? null) !== req.input.if_version) return { body: { status: "conflict", current } };
      const saved = req.input.value && { version: (current?.version ?? 0) + 1, value: req.input.value };
      window.__E2E__.feedback = saved;
      return { body: { status: "saved", current: saved } };
    }
    if (path.includes("/workspace_review/")) {
      if (req.operation === "latest" && req.turn === "previous-work") {
        if (window.__E2E__.failReview) throw Error("comparison unavailable");
        return {kind:"summaries", items:[{id:"previous-capture",turn:req.turn,phase:"complete",
          changed_files:0,added_lines:0,removed_lines:0,omissions:[],...window.__E2E__.turnSummary}],next:null};
      }
      if (req.operation === "latest") return {kind:"summaries",items:[{id:"interval-a",
        phase:window.__E2E__.reviewPending ? "pending" : "complete",changed_files:3,omissions:[],
        ...window.__E2E__.reviewSummary}],next:null};
      if (window.__E2E__.reviewExpired && req.operation === "files") return {kind:"expired", id:req.id};
      if (req.operation === "files") return {kind:"files", offset:req.offset,
        files:(req.offset ? ["three.txt"] : ["one.txt","two.txt"]).map(path =>
          path === "two.txt" && window.__E2E__.largeReview ? {path,...window.__E2E__.largeReview.counts} : {path,added:1,removed:1}), has_more:!req.offset};
      if (req.operation === "diff") {
        const large = window.__E2E__.largeReview?.text;
        if (large && req.path === "two.txt") {
          const text = large.slice(req.offset, req.offset + 65536);
          const end = req.offset + text.length;
          return {kind:"diff", text, next_offset:end, has_more:end < large.length};
        }
        return {kind:"diff",text:"@@ -4 +9 @@\\n--- removed\\n+++ "+req.path+"\\n",has_more:false};
      }
    }
    if (path.endsWith("/files/tree/1/read")) {
      if (req.input.offset && window.__E2E__.holdFilePage) {
        await new Promise(resolve => { window.__E2E__.finishFilePage = resolve; });
      }
      const entries = req.input.path === "" ? [{ name: "docs", path: "646f6373", kind: "directory" }] :
        req.input.offset ? [{ name: "icon.svg", path: "646f63732f69636f6e2e737667", kind: "file" }] :
        window.__E2E__.htmlPreviewEntry
          ? [{ name: "notes.html", path: "646f63732f6e6f7465732e68746d6c", kind: "file" }]
          : [{ name: "notes.txt", path: "646f63732f6e6f7465732e747874", kind: "file" }];
      return { body: { entries, total: req.input.path === "" ? 1 : 2, truncated: false } };
    }
    if (path.endsWith("/navigation/query/6/read")) {
      if (req.filter.query === "") {
        const entry = (session, title, workspace, path) => ({session, metadata:{title}, workspace, path, location:{kind:"local"}, last_activity_ms:"100"});
        const can_archive = window.__E2E__?.owner !== false;
        if (req.after) return {can_archive, entries: [entry("sess_older", "A conversation from last week", wsA, "/repo/a")], next:null};
        return {can_archive, entries:[entry("sess_a","Session A",wsA,"/repo/a"),entry("sess_b","Session B",wsB,"/repo/b"),
          ...Array.from({length:6}, (_,i) => ({...entry("extra_b_"+i, i < 2 ? null : "Issue "+i, wsB, "/repo/b"), blank:i === 0}))], next:{token:"sidebar-cut"}};
      }
      if (req.filter.query === "delayed") return new Promise(resolve => {
        window.__E2E__.releaseTitleSearch = () => resolve({entries: [
          {session: "stale-id", path: "/delayed", metadata: {title:"Stale conversation"}},
        ], next: null});
      });
      if (req.filter.query !== "older") return {entries: [], next: null};
      return req.after
        ? {entries: [{session: "old-id", path: "/older", metadata: {title: "Older saved conversation"}}], next: null}
        : {entries: [], next: {token: "next-cut"}, pins: [
            {status: "available", entry: {session: "pin-id", path: "/older", metadata: {title: "Older pinned conversation"}}},
            {status: "missing", session: "gone-id", metadata: {title: "Missing pin"}},
          ]};
    }
    if (path.endsWith("/session/scheduled-task-history/1/read")) {
      if (req.session_id !== "sess_a" || req.id !== "once") throw new Error("Wrong reminder");
      if (window.__E2E__.rejectHistory) { window.__E2E__.rejectHistory=false; throw Error("History unavailable"); }
      return {deliveries:[lastScheduleDelivery,{message_id:"manual",occurrence_ms:1750220000000,
        delivered_ms:1750220000000,available_ms:1750220060000}]};
    }
    if (path.endsWith("/session/delete-inactive-schedules/1/mutation")) {
      if (req.length !== 1 || req[0].session_id !== "sess_a" || req[0].ids.join() !== "once") throw new Error("Wrong cleanup selection");
      if (window.__E2E__.rejectClear) { window.__E2E__.rejectClear = false; throw Error("Conflict"); }
      scheduleGroup.reminders = scheduleGroup.reminders.filter(({rule}) => rule.id !== "once");
      const stream = [...streams.values()].find(s => s.path.endsWith("/scheduled-tasks-observe/5/stream"));
      stream.handlers.onItem({kind:"page", index:0, sessions:[scheduleGroup]});
      stream.handlers.onItem({kind:"complete", pages:1});
      return 1;
    }
    if (path.endsWith("/session/run-scheduled-task/1/mutation")) {
      if (req.session_id !== "sess_a" || req.id !== "review") throw new Error("Wrong reminder");
      if (window.holdReminder) await new Promise(resolve => {window.releaseReminder = resolve;});
      return true;
    }
    if (path.endsWith("/session/delete-scheduled-task/1/mutation")) {
      if (req.session_id !== "sess_a" || req.id !== "review") throw new Error("Wrong reminder");
      scheduleGroup.reminders = scheduleGroup.reminders.filter(({rule}) => rule.id !== req.id);
      const stream = [...streams.values()].find(s => s.path.endsWith("/scheduled-tasks-observe/5/stream"));
      stream.handlers.onItem({kind:"page", index:0, sessions:[scheduleGroup]});
      stream.handlers.onItem({kind:"complete", pages:1});
      return true;
    }
    if (path.endsWith("/history/read/2/read")) return { kind: "original", text: "Source-owned original", has_more: false };
    if (path.endsWith("/directory-picker/create/2/mutation")) {
      if (req.request.name === 'uncertain') throw new MuxCallError("outcome_unknown","Creation acknowledgement missing");
      const {parent,name} = req.request;
      return {requested_parent:parent,parent,name,path:parent+"/"+name};
    }
    if (path.endsWith("/directory-picker/list/2/read")) {
      if (req.location.kind === "local" && !bridge.isDesktop) throw new MuxCallError("domain", "unsupported");
      if (req.request.path === "/pending") {
        window.__E2E__.browseSignal = signal;
        await new Promise(resolve => { window.__E2E__.finishBrowse = resolve; });
      }
      const listed = req.request.path ?? "/srv";
      return {path:listed, breadcrumbs:listed.split("/").slice(1),
        entries:req.request.path ? [] : [{name:"demo",path:"/srv/demo",hidden:false,symlink:false}],
        truncated: false, unrepresentable: false };
    }
    if (path.endsWith("/workspace/register/7/mutation")) {
      if (req.path === "/shared") await new Promise(resolve => { window.__E2E__.acceptShared = resolve; });
      if (req.path === "/denied") throw new Error("Folder unavailable");
      return { id: "ws_extra", coordinates: { location: req.location, path: req.path } };
    }
    if (path.endsWith("/workspace/list/7/read")) {
      return {
        display_order: [wsA, wsB],
        records: [
          { id: wsA, name: "Repo A", coordinates: { location: { kind: "local" }, path: "/repo/a" } },
          { id: wsB, name: "Repo B", coordinates: { location: { kind: "local" }, path: "/repo/b" } },
        ],
      };
    }
    if (path.includes("workspace-plugins/list/1/read")) return workspaceInventory(req.workspace_id);
    if (path.includes("workspace-plugins/graduate/1/mutation")) {
      if (window.__E2E__.holdSave) await window.__E2E__.holdSave.promise;
      if (!req.overwrite) {
        throw new MuxCallError("domain", "already_exists", {
          code: "already_exists",
          message: "plugin directory exists",
        });
      }
      return { workspace_id: wsA, plugin_id: req.plugin_id, content_sha256: shaV1, slot: "transcript_card" };
    }
    if (path.includes("workspace-plugins/set-approval/1/mutation")) {
      return { workspace_id: req.workspace_id, plugin_id: req.plugin_id, enabled: req.enabled };
    }
    if (path.includes("configuration/status/1")) {
      return { allowed: true };
    }
    if (path.includes("agent-presets/list/2")) {
      const {scope_id, revision, value} = settings["rsi.agent-presets"];
      return {default:value.default, version:{scope_id, revision},presets:[
        {id:"standard",name:"Standard",description:null,source:"system",broken:null},
        ...window.__E2E__.extraPresets ?? [],
        {id:"notes",name:"Notebook",description:window.__E2E__.notesDescription ?? "For taking notes",source:"user",broken:null},
        {id:"broken",name:null,description:null,source:"user",broken:"Invalid preset source"},
      ]};
    }
    if (path.includes("agent-presets/document/2")) {
      if (window.__E2E__.presetAuthoring === "crlf") return {id:req.id, format:"toml", revision:"opened",
        content:"enabled = true\\r\\n# example\\r\\n", controls:[{id:"todo",plugin:"rsi.agent.todo",enabled:true}]};
      if (window.__E2E__.presetRead) await window.__E2E__.presetRead.promise;
      if (window.__E2E__.presetAuthoring) return {id:req.id, format:"toml", revision:"opened", content:"enabled = true",
        controls:[{id:"todo",plugin:"rsi.agent.todo",enabled:true}]};
      return {id:req.id, format:"toml", revision:null, controls:[], content:req.id === "broken" ? "invalid = [<b>" : "# notebook <b>literal text</b>"};
    }
    if (path.includes("agent-presets/form/1")) {
      return {content:"enabled = false", controls:[{id:"todo",plugin:"rsi.agent.todo",enabled:false}]};
    }
    if (path.includes("agent-presets/put/1")) {
      if (window.__E2E__.presetWrite) await window.__E2E__.presetWrite.promise;
      if (window.__E2E__.presetAuthoring === "conflict") throw new MuxCallError("domain", "conflict", {code:"conflict"});
      if (window.__E2E__.presetAuthoring === "mismatch") return {id:"other"};
      return {id:req.id};
    }
    if (path.endsWith("/package-market/status/2/read")) {
      if (rpcLog.filter(call => call.path === path).length === 1) throw new Error("Unavailable");
      return {installed:[], more:false, listing:null, default_source:null};
    }
    if (path.includes("configuration/plugins/3")) {
      const start = req.offset;
      const read = window.__E2E__.inventoryRead;
      if (read) read.signal = signal;
      const result = await read?.promise;
      if (result === "fail") throw new Error("internal plugin failure");
      if (result === "shrunk") return {offset:start, next_offset:null, total:1, plugins:[]};
      const size = Math.min(req.limit, 33 - start);
      return {offset:start, next_offset: start + size < 33 ? start + size : null, total:33,
        plugins:Array.from({length:size}, (_,i) => ({instance:(result === "changed" ? "new-" : "fixture-") + (start+i),
          desired_plugin:"rsi.fixture",enabled:true,observed:{plugin:"rsi.fixture",state:"active"}}))};
    }
    if (path.includes("providers/read/1")) {
      return {
        desired_revision: "1",
        applied_revision: "1",
        deployments: [existingDeployment],
        applying: false,
        diagnostic: null,
      };
    }
    if (path.includes("providers/replace/1")) {
      if (window.__E2E__.rejectProvider) throw Error("Provider revision conflict");
      if (window.__E2E__.providerSave) await window.__E2E__.providerSave.promise;
      return {
        desired_revision: "2",
        applied_revision: "2",
        deployments: req.deployments,
        applying: false,
        diagnostic: null,
      };
    }
    if (path.includes("provider-credentials/set/3")) return {operation:"set"};
    if (path.includes("provider-credentials/status/3")) {
      if (req[0]?.slot === "slow-key") await window.__E2E__.slowKey.promise;
      return req.map(({slot}) => ({
        availability: slot === "test-env"
          ? {kind:"configured",source:{kind:"environment",variable:"TEST_KEY_VARIABLE"}}
          : {kind:"configured",source:{kind:"file"}},
        editable: true,
        store_path: null,
      }));
    }
    if (path.includes("models/list/1")) {
      return {
        models: [
          { deployment: "deepseek-prod", model: "deepseek-reasoner" },
          { deployment: "deepseek-prod", model: "deepseek-chat" },
          { deployment: "lab", model: "vendor/chat:v1" },
          { deployment: "lab/vendor", model: "chat:v1" },
        ],
        has_more: false,
      };
    }
    if (path.includes("models/describe/1")) {
      return {
        model: req,
        profile: {
          context_window_tokens: 128000,
          default_output_reserve_tokens: 1200,
          max_output_reserve_tokens: 65536,
          tool_dialect: "responses",
          supports_freeform_tools: false,
          image_tool_result: "no",
          accepted_provider_extensions: [],
          reasoning_efforts: { supported: ["low", "high"], default: "high" },
        },
        config_generation: 1,
        endpoint_fingerprint: "fp",
        protocol: "responses",
        transport: "http",
        provider_family: "deepseek",
      };
    }
    if (path.includes("settings/read/1")) return settings[req.namespace];
    if (path.includes("settings/set_fields/2") || path.includes("settings/reset_field/1")) {
      if (req.namespace === "rsi.agent-presets" && window.__E2E__.defaultWrite) {
        const conflict = await window.__E2E__.defaultWrite.promise;
        if (conflict) settings[req.namespace].revision++;
      }
      if (req.fields?.theme && window.__E2E__.themeWrite) await window.__E2E__.themeWrite.promise;
      const {scope_id, revision, value} = settings[req.namespace];
      if (req.expected.revision !== revision || req.expected.scope_id !== scope_id)
        throw new MuxCallError("domain", "conflict", {code:"conflict"});
      const patch = req.parent ? {[req.parent]:{...value[req.parent],...req.fields}} : req.fields;
      const next = {scope_id, revision:revision+1, value:{...value,...patch}};
      if (req.field) delete next.value[req.field];
      settings[req.namespace] = next;
      return next;
    }
    if (path.includes("session/model-selection/1")) {
      const saved = (this._selectedModels ??= new Map()).get(req.target);
      return { body: {
        revision: { kind: "durable", control_seq: saved ? 6 : 5 },
        current_model: saved
          ? { selection: saved, availability: { status: "available" } }
          : {selection:{model:{deployment:"deepseek-prod",model:"deepseek-reasoner"},reasoning_effort:"high"},availability:{status:"unavailable",reason:"offline"}},
      } };
    }
    if (path.includes("session/select-model/1")) {
      (this._selectedModels ??= new Map()).set(req.target, req.input.selection);
      return { ok: true };
    }
    if (req.target === "usage-fixture" && path.endsWith("/session/metrics/1/read")) {
      const current_model = {
        selection:{model:{deployment:"deepseek-prod",model:"deepseek-reasoner"},reasoning_effort:"high"},
        availability:{status:"unavailable",reason:"from meter"},
      };
      const progress = window.__E2E__.metricPages?.shift();
      if (progress) {
        await progress.ready;
        return {target:req.target,body:{current_model, complete:false, watermark:4096,
          summary:{through_seq:progress.through, attempts:1, reported_attempts:1, tokens:{input_tokens:10,output_tokens:2}}}};
      }
      const turns = window.__E2E__.completedTurns ?? 2;
      return {target:req.target,body:{current_model, complete:true, summary:{
        attempts:turns, reported_attempts:turns, failed_attempts:0,
        timing:{turns, timed_attempts:turns, model_ms:1400, first_token_attempts:2, first_token_ms:400, decode_output_tokens:40, decode_ms:1000},
        tokens:{input_tokens:100*turns, output_tokens:20*turns, cache_read_tokens:80*turns, reasoning_tokens:4*turns},
        last_context:{input_tokens:100, description:{profile:{context_window_tokens:8192}}},
      }}};
    }
    if (path.endsWith("/session/tool-result/1/read")) {
      const mode = window.__E2E__.toolReadMode;
      if (mode === "fail") throw Error("No longer attached");
      if (mode === "hold") {
        await new Promise(resolve => signal.addEventListener("abort", () => {
          window.__E2E__.toolReadAborted++; resolve();
        }, {once:true}));
      }
      const contract = mode === "matched"
        ? {kind:"matched", id:"fixture.report", version:3, fields:[["Answer","42"]]}
        : {kind:"mismatch"};
      const text = mode === "hold" ? "discard stale reply" : JSON.stringify({answer:42, note:"中文 <script>literal</script>"});
      return {target:req.target,body:{contract,raw:{text,more:mode === "matched"}}};
    }
    if (path.endsWith("/session/agent-subtree/1/read")) {
      if (req.target === "usage-fixture") {
        window.__E2E__.activityReads.push(signal);
        if (window.__E2E__.activityReads.length === 1) {
          await new Promise(resolve => signal.addEventListener("abort", resolve, {once:true}));
        }
      }
      const session = {session_id:req.target,has_open_turn:false};
      if (!window.__E2E__?.childPaneProbe) return {target:req.target,body:{session,descendants:[]}};
      if (req.target !== "sess_a") throw Error("Incorrect parent read");
      if (window.__E2E__.continuations) return {target:req.target, body:{session, descendants:
        ["Review","Inspect"].map((task_name,i) => ({task_name,parent_session_id:"sess_a",
          execution_owner:{kind:"turn_activation"},status:{session_id:i?"second":"sess_child_1",has_open_turn:true}}))}};
      return {target:req.target,body:{session,descendants:window.__E2E__.childRemoved ? [] : [
        {task_name:"Check evidence", parent_session_id:"sess_child_1", status:{session_id:"proof", has_waking_message:true}},
        ...Array.from({length:6}, (_, i) => ({
          task_name:"Check evidence "+(i+3), parent_session_id:i ? "proof-"+(i+2) : "proof",
          status:{session_id:"proof-"+(i+3)},
        })),
        {task_name:"Review", parent_session_id:"sess_a", status:{session_id:"sess_child_1"}},
        ...Array.from({length:12}, (_,i) => ({task_name:"Older "+i, parent_session_id:"sess_a",status:{session_id:"old_"+i}})),
      ]}};
    }
    if (path.endsWith("/session/history/11/read")) {
      if (req.input.before === 13 && req.input.limit === 1) {
        return {target:req.target,body:{facts:[{seq:12,timestamp_ms:40,type:"tool_intent",effect_id:"program",
          arguments:{code:"const result: number = 42; result",nested:Array.from({length:5000},(_,n)=>({n}))}}]}};
      }
      if (req.input.before !== 3 || req.input.limit !== 1) throw Error("Unexpected history window");
      return {target:req.target,body:{facts:[{seq:2,timestamp_ms:1,type:"model_attempt_settled",purpose:"context_compaction",
        attempt:{v:2,records:[{k:"text",i:0,s:["## Stored summary"]}]}}]}};
    }
    if (path.includes("session/conversation-history/14") && (req.target === "sess_child_1" ||
        (req.target === "second" && window.__E2E__.continuations)) && req.input.include_inherited === false) {
      if (req.input.limit !== (req.input.before === null ? 32 : 128)) throw Error("Unexpected child history request");
      if (window.__E2E__.holdChildHistory) {
        await new Promise(resolve => signal.addEventListener("abort", () => {
          window.__E2E__.childHistoryAborted = true; resolve();
        },{once:true}));
      }
      const initial = req.input.before === null;
      const entry = initial ? {turn_id:"child",effect_id:"reply",role:"assistant",text:"Review **complete**",fact_seq:2}
        : {turn_id:"child",role:"user",text:"Review the notes",fact_seq:1};
      return {target:req.target,body:{is_root:false,entries:[entry],durable_seq:2,durable_control_seq:10,
        next_before_seq:initial ? 2 : null}};
    }
    if (path.includes("session/conversation-history/14")) {
      const target = req.target;
      if (mockMux.queueFirst) {
        const {message_id} = rpcLog.findLast(c => c.path.includes("/session/submit/")).req.input;
        return {target,body:{is_root:true,durable_control_seq:1,durable_seq:0,running:false,entries:[],
          pending:[{slot_id:message_id,slot_seq:1,message_id,accepted_control_seq:1,preview:"Pending first input"}]}};
      }
      if (target === "remote-review" || target === "late-local-files") {
        await new Promise(resolve => { window.__E2E__.releaseReviewHistory = resolve; });
        const location = target === "remote-review" ? {kind:"ssh",target:"build"} : {kind:"local"};
        return {target, coordinates:req.input.include_coordinates ? {location,path:"/repo/a"} : undefined,
          body:{is_root:true,durable_control_seq:0, durable_seq:0, running:false, entries:[]}};
      }
      if (target === "usage-fixture") {
        return {target,coordinates:req.input.include_coordinates ? {location:{kind:"local"},path:"/repo/a"} : undefined,
          body:{is_root:true,durable_control_seq:5,durable_seq:16,running:false,last_terminal_turn:"two",entries:[
          {fact_seq:1,role:"user",turn_id:"one",text:"Find the smallest file."},
          {fact_seq:5,effect_id:"a",role:"assistant",turn_id:"one",text:"The smallest file is notes.txt."},
          {fact_seq:8,role:"user",turn_id:"two",text:"How long is it?"},
          {fact_seq:15,effect_id:"a",role:"assistant",turn_id:"two",text:"The file is 24 bytes long."},
        ],turn_usage:{
          one:{admitted_ms:undefined,end:{status:"completed",at_ms:1234},started:0,settled:1},
          two:{admitted_ms:0,end:{status:"completed",at_ms:1234},started:1,settled:1,tokens:{input_tokens:100,output_tokens:20,cache_read_tokens:80,reasoning_tokens:4}},
        }}};
      }
      if (target === "paged-fixture") {
        const start = req.input.before === null ? 33 : 1;
        if (req.input.before !== null && req.input.before !== 33) throw Error("Unexpected history cursor");
        return {target,body:{is_root:true,durable_control_seq:0, durable_seq:64, next_before_seq:start === 33 ? 33 : null, running:false, entries:Array.from({length:32}, (_, i) => ({
          role:"user", turn_id:"t-" + (start + i), fact_seq:start + i, text:"Message " + (start + i),
        }))}};
      }
      return {target,body:{is_root:true,durable_control_seq:0, durable_seq:0, running:false, entries:[]}};
    }
    if (path.includes("session/terminal-shells/1/read")) {
      return {target:req.target, body:{location:{kind:"local"},sandbox:"workspace-write",program:"bash",arguments:[],
        cwd:"/workspace",shells:[
          {id:"bash",label:"Bash",program:"bash",arguments:[],is_default:true},
          {id:"zsh",label:"Zsh",program:"zsh",arguments:[],is_default:false},
        ],bindings:window.__E2E__.agentShell ? [{key:"executor",shell:"bash",title:"Build",terminal:window.__E2E__.agentShell.terminal}] : []}};
    }
    if (path.includes("session/terminal/5/mutation") && req.input.type === "create") {
      const terminal = {id:req.input.key, size:req.input.size, phase:{state:"running"}, controller:"view-a",
        controller_epoch:1, sandbox:"danger-full-access"};
      return {target:req.target, body:{type:"attached", value:{terminal, id:"view-a", stream_epoch:1}}};
    }
    if (path.includes("session/terminal/5/mutation") && req.input.type === "operate" && window.__E2E__.agentShell) {
      const operation = req.input.operation;
      if (operation.type === "attach") {
        return {target:req.target, body:{type:"attached",
          value:{terminal:window.__E2E__.agentShell.terminal, id:"view-a", stream_epoch:1}}};
      }
      if (operation.type === "takeover" || operation.type === "hand_back") {
        const agent = window.__E2E__.agentShell;
        const returning = operation.type === "hand_back";
        if (returning) agent.returned.push(operation.epoch);
        return {target:req.target, body:{type:"terminal", value:{id:operation.terminal,
          phase:{state:"running"},controller:returning ? "agent" : operation.attachment,
          controller_epoch:++agent.epoch, can_hand_back:!returning}}};
      }
    }
    return {};
  },
  subscribe(path, req, handlers) {
    if (path.endsWith("/history/search-stream/1/stream")) {
      window.__E2E__.rpcLog.push({path,req});
      const paging = req.query === "paged query";
      const second = Boolean(req.after);
      const incomplete = paging && req.continuation !== "resume-after-page-two";
      let cancelled=false;
      queueMicrotask(()=>{
        if(cancelled) return;
        handlers.onItem({type:"matches",
          matches:[{label:"/repo/b",scope:{workspace:wsB,conversation:paging
            ? {kind:"native",id:"sess_b"} : {kind:"external",id:"External conversation"}},
            hit:{preview:second?"second page":"indexed excerpt"}, highlights:second?[{start:7,end:11}]:[]}],
        });
        handlers.onItem({type:"done",
          progress:{discovery_complete:!incomplete,pending_sources:Number(incomplete),metadata_unavailable:false,
            capacity_limited:false,continuation:incomplete?(second?"resume-after-page-two":"resume-after-page-one"):null},
          next:incomplete&&!second?{after:"64"}:null,
        });
        handlers.onEnd?.();
      });
      return ()=>{cancelled=true;};
    }
    if (path.includes('/files/watch/')) {
      if (!path.endsWith("/files/watch/2/stream") || req.input.scope !== "entry") throw Error("Unexpected file watch");
      const watches = window.__E2E__.fileWatches ??= new Set();
      const subscription = {
        input:req.input,
        invalidate:() => handlers.onItem({type:"changes", events:[], rescan_required:true}),
        disconnect() {
          watches.delete(subscription);
          handlers.onError(new MuxCallError("disconnected", "test disconnect"));
        },
      };
      watches.add(subscription);
      if (window.__E2E__.stallWatch !== req.input.path) {
        queueMicrotask(() => handlers.onItem({type:"ready", path:req.input.path, version:"first"}));
      }
      return () => watches.delete(subscription);
    }
    if (path.includes("session/export/2/stream")) {
      window.__exportCapture.source = req.target;
      queueMicrotask(async () => {
        try {
          const oneMiB = "x".repeat(1024 * 1024);
          if (exportMode === "valid_33mib") {
            await handlers.onItem({ type: "start", session_id: req.target, format: "json", filename: "sess_a_33m.json" });
            for (let i = 0; i < 33; i += 1) {
              await handlers.onItem({
                type: "chunk",
                offset: String(i * 1024 * 1024),
                text: oneMiB,
              });
            }
            await handlers.onItem({
              type: "complete",
              bytes: String(33 * 1024 * 1024),
            });
            await handlers.onEnd?.();
          } else {
            await handlers.onItem({ type: "start", session_id: req.target, format: "markdown", filename: "corrupt.md" });
            await handlers.onItem({ type: "chunk", offset: "0", text: "# Corrupted\\n" });
            await handlers.onItem({ type: "complete", bytes: "13" });
            await handlers.onEnd?.();
          }
        } catch (err) {
          handlers.onError?.(err instanceof MuxCallError ? err : new MuxCallError("api", String(err?.message ?? err), err));
        }
      });
      return () => {};
    }
    const key = path.includes("workspace-plugins/observe")
      ? \`ws:\${req.workspace_id}\`
      : path.includes("session-surfaces/observe")
        ? \`surf:\${req.session_id}\`
        : \`\${path}:\${JSON.stringify(req)}\`;
    streams.set(key, { path, req, handlers });
    if (path.endsWith("/session/scheduled-tasks-observe/5/stream")) {
      const publish = () => {
        handlers.onItem({kind:"page",index:0,sessions:[scheduleGroup]});
        handlers.onItem({kind:"complete",pages:1});
      };
      if (window.holdCatalog) window.publishCatalog = publish;
      else queueMicrotask(publish);
    }
    if (path.endsWith("/attention/follow/1/stream")) {
      if (req !== null) throw Error("Unexpected attention subscription");
      queueMicrotask(() => handlers.onItem({host_epoch:this.hostEpoch, entries:[], truncated:false}));
    }
    if (path.includes("settings/observe/")) queueMicrotask(() => handlers.onItem(settings[req.namespace]));
    if (path.includes("workspace-plugins/observe")) queueMicrotask(() => handlers.onItem(workspaceInventory(req.workspace_id)));
    return () => streams.delete(key);
  },
};

const slots = new SlotRegistry();
let dockDisposeCount = 0;
let dockMountCount = 0;
const removeInitialScratchpad = slots.forGeneration("ext.notes@1", "ext.notes").register({
  id: "scratchpad",
  slot: "sidebar.right.tab",
  order: 5,
  title: "Live Scratchpad",
  render(container) {
    dockMountCount += 1;
    const inp = document.createElement("input");
    inp.id = "rsi-e2e-dock-input";
    inp.type = "text";
    container.appendChild(inp);
    return () => {
      dockDisposeCount += 1;
    };
  },
});

const bridge = {
  isDesktop: window.__DesktopTest === true,
  onNativeFileDrop(listener) {
    this.drop = listener;
    return () => { delete this.drop; };
  },
  async invoke(operation) {
    const field = document.activeElement;
    window.__DesktopMenuTest = {operation, editor:field.name, selection:[field.selectionStart, field.selectionEnd]};
    if (operation.kind === "menu") return window.__DesktopChoice;
    return {};
  },
  syncPresentation() {},
  bindLifecycle: () => () => {},
  onBeforeClose: () => () => {},
  copyText: async value => { window.__E2E__.copied = value; },
  exportCancel: async () => {},
};

const controller = new WorkbenchController(mockMux);
// A restored inspector can subscribe and read synchronously during mount.
window.__E2E__ = {controller,slots,bridge,rpcLog,sessionPresets,streams,wsA,wsB};
const app = mountWorkbenchApp(document.getElementById("root"), { controller, slots, bridge });
await controller.initialize();
await controller.selectSession("sess_a");

const {ModelLiveDecoder} = await import('/document/assets/models/model-live.js');
Object.assign(window.__E2E__, {
  textStream() {
    const decoder = new ModelLiveDecoder();
    let source = "", events = 0, cursor;
    return text => {
      if (source === text) return cursor;
      if (!text.startsWith(source)) {
        decoder.resetForReconnect();
        source = "";
        events = 0;
        cursor = undefined;
      }
      if (!text) return;
      cursor = decoder.push({
        session_id:"sess_a",turn_id:"turn",effect_id:"reply",purpose:"conversation",
        revision:events+1,after_seq:events ? undefined : 0,offset:events,count:1,index:0,
        events:events+1,encoded_bytes:128+text.length*4,status:{state:"streaming"},
        records:[{k:"text",i:0,t0:events,s:[text.slice(source.length)]}],
      }).textCursor;
      events++;
      source = text;
      return cursor;
    };
  },
  app,
  setExportMode(m) { exportMode = m; },
  getDockStats() { return { dockMountCount, dockDisposeCount }; },
  removeInitialScratchpad,
});
`,
    'utf8',
  );

  const pageHtml = Buffer.from(
    `<!doctype html>
<html lang="en">
<head>
  <meta charset="utf-8">
  <meta name="viewport" content="width=device-width, initial-scale=1">
  <title>Workbench Review Regressions</title>
  <link rel="stylesheet" href="/document/assets/workbench.css">
  <script type="module" src="/e2e-workbench.js"></script>
</head>
<body>
  <div id="root"></div>
</body>
</html>`,
    'utf8',
  );

  const server = http.createServer((req, res) => {
    const url = new URL(req.url || '/', serverOrigin);
    if (url.pathname === '/workbench') {
      res.writeHead(200, { 'content-type': 'text/html; charset=utf-8' });
      res.end(pageHtml);
      return;
    }
    if (url.pathname === '/e2e-workbench.js') {
      res.writeHead(200, { 'content-type': 'text/javascript; charset=utf-8' });
      res.end(harnessJs);
      return;
    }
    if (url.pathname === '/preview-local.html') {
      res.writeHead(200, { 'content-type': 'text/html; charset=utf-8' });
      res.end(previewHtmlBytes);
      return;
    }
    serveWorkbenchAsset(url.pathname === '/assets/mcp-import.js' ? '/document' + url.pathname : url.pathname, res);
  });
  server.keepAliveTimeout = 0;

  await new Promise(resolveListen => server.listen(0, '127.0.0.1', resolveListen));
  const addr = server.address();
  serverOrigin = `http://127.0.0.1:${addr.port}`;

  const browser = await chromium.launch(launchBrowserOptions());
  const pageErrors = [];

  try {
    const webWinUa = 'Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/136.0.0.0 Safari/537.36';
    const context = await browser.newContext({ locale, userAgent: webWinUa, viewport: { width: 390, height: 844 } });
    await checkImageViewer(context, serverOrigin, locale);
    await checkLocalFrameIsolation(context, serverOrigin, locale);
    for (const compact of [true,false]) {
      const owner = await browser.newContext({locale,hasTouch:compact,isMobile:compact,viewport:compact?{width:390,height:844}:{width:1440,height:900}});
      const tab = await owner.newPage();
      tab.on('pageerror', error => pageErrors.push(error.message));
      await tab.goto(serverOrigin+"/workbench");
      await tab.waitForFunction(()=>Boolean(window.__E2E__)).catch(error => {
        assert.deepEqual(pageErrors, []);
        throw error;
      });
      await checkSavedApproval(tab,locale,compact);
      await checkTerminalReturn(tab,locale,compact);
      await owner.close();
    }
    await checkSidebarWidth(browser,serverOrigin, locale, webWinUa);
    await checkPreviewRace(browser,serverOrigin,locale);
    for (const stall of ['watch','frame','changed']) await checkPreviewDeadline(browser,serverOrigin,locale,stall);
    await checkFilePrompts(browser,serverOrigin,locale);
    await checkMenuHover(context,serverOrigin);
    await checkSidebarBrowser(browser,serverOrigin,locale);
    await checkActionCards(context,serverOrigin,locale,false);
    await checkCompactMacLayout(context,serverOrigin,locale);
    for (const platform of ['windows', 'linux']) await checkDesktopMenus(context,serverOrigin,locale,platform);
    const page = await context.newPage();
    page.on('pageerror', err => pageErrors.push(err.stack ?? err.message));

    await page.goto(`${serverOrigin}/workbench`);
    await page.waitForFunction(() => Boolean(window.__E2E__));
    await checkPermissionLifetime(page);
    assert.equal(await page.locator('.rsi-window-bar').count(),0,'Windows Web keeps ordinary browser controls');
    assert.equal(await page.locator('.rsi-topbar [data-action=new-session]').count(),0);

    await page.evaluate(() => {
      const source = [...window.__E2E__.streams.values()].find(s => s.path.includes("/interactions/"));
      const question = {id:"input", session_id:"sess_a", turn_id:"turn", questions:[{id:"first", prompt:"Which file?", options:[]}]};
      const waiting = request => ({request, deadline_ms:null});
      const publish = approvals => source.handlers.onItem({target:source.req.target, body:{approvals:approvals.map(waiting), questions:[waiting(question)]}});
      publish([]);
      const field = document.querySelector('input[aria-label="Which file?"]');
      field.focus();
      field.value = "README.md";
      field.dispatchEvent(new Event("input", {bubbles:true}));
      field.setSelectionRange(1, 4);
      publish([{id:"approval", subject:{session_id:"child", turn_id:"turn", effect_id:"effect"},
        action:"Read file", reason:"Inspect README.md", review:null}]);
      if (document.activeElement !== field || field.selectionStart !== 1 || field.selectionEnd !== 4) {
        throw new Error("Publishing an approval interrupted the pending answer");
      }
      if (document.querySelector('[data-approval-id="approval"] p')?.textContent !== "Inspect README.md") {
        throw new Error("The approval reason was lost");
      }
      source.handlers.onItem({target:source.req.target, body:{approvals:[], questions:[]}});
    });
    await checkToolApproval(page, locale);
    await checkPendingQuestion(page, locale);
    await checkClosedReview(page, locale);
    await checkToolResults(page, locale);
    await checkWorkDetails(page, locale);
    await checkUsageControls(context, serverOrigin, locale);
    await checkWorkspaceDockStyle(page, locale);
    await checkPromptRecall(page);
    await checkAttachmentOutlet(context, serverOrigin, locale);
    await checkFileIntake(context, serverOrigin, locale);
    await checkDraftPreviews(context, serverOrigin);
    await checkSessionDrop(context,serverOrigin,locale);
    await checkComposerSubmission(context, serverOrigin, locale);
    await checkUserMessage(page, locale);
    await checkStreamingMarkdown(page);
    await checkLiveReasoning(page, locale, false);
    await checkTranscriptAnchor(page);
    await checkTrajectoryWindow(page);
    await checkTrajectoryInspection(context, serverOrigin, locale);
    await checkCodeFenceHighlights(page);
    await checkCodeBlockLayout(page);
    await checkReadingColumn(page);
    await checkTurnOutline(page, locale);
    await checkAnswerActions(page, locale);
    await checkConversationKeys(browser, serverOrigin, locale, webWinUa);
    await checkShortcutConflict(browser, serverOrigin, locale, webWinUa);
    await checkImportSelection(context, serverOrigin);
    await checkSessionPreset(context, serverOrigin, locale);
    await checkQueuedPreset(context, serverOrigin, locale);
    await checkWorkspaceMarks(context, serverOrigin, locale);
    await checkWorkspaceRefresh(context, serverOrigin, locale);
    await checkDirectoryOwner(browser, serverOrigin, locale, webWinUa);
    await checkDrawerLeading(browser, serverOrigin, locale);
    await checkQuotaNotice(browser, serverOrigin, locale);
    await checkArchiveNotice(context, serverOrigin, locale);
    await checkWorkspaceMenu(context, serverOrigin, locale);
    await checkDirectoryFlows(context, serverOrigin, locale);
    await checkRemoteEnvironment(context, serverOrigin, locale);
    await checkAuxiliaryMasks(context, serverOrigin);
    await checkReviewRows(context, serverOrigin, locale);
    await checkNativePicker(context, serverOrigin, locale);
    await checkDirectorySources(context, serverOrigin, locale);
    await checkDirectoryColumns(context, serverOrigin, locale);
    await checkDirectoryRouter(context, serverOrigin, locale);
    await checkScheduleDelivery(context, serverOrigin, locale);
    await checkWorkspacePicker(context, serverOrigin, locale);
    await checkActivityFold(context, serverOrigin, locale);
    await checkChildFollowUp(context, serverOrigin, locale);
    await checkActivityDetails(context, serverOrigin, locale);
    await checkAccountSection(context, serverOrigin, locale);
    await checkSelectionGuide(context, serverOrigin, locale);
    await checkBundleSettings(context, serverOrigin, locale);
    await checkMarketPages(context, serverOrigin, locale);
    await checkAddActions(context, serverOrigin, locale);
    await checkPluginRows(context, serverOrigin, locale);
    await checkPluginSubjects(context, serverOrigin, locale);
    await checkPluginDetail(context, serverOrigin, locale);
    await checkPluginTabs(context, serverOrigin, locale);
    await checkProviderSlots(context, serverOrigin, locale);
    await checkProviderProtocols(context, serverOrigin, locale);
    await checkOnboarding(context, serverOrigin, locale);
    await checkSettingsNotice(context, serverOrigin, locale);
    await checkGeneralChoices(context, serverOrigin, locale);
    await checkSettingsLauncher(context, serverOrigin, locale);
    await checkRemoteSections(context, serverOrigin, locale);
    await checkSectionFactory(context, serverOrigin, locale);
    await checkProviderLifetime(context, serverOrigin, locale);
    await checkSettingsMarks(context, serverOrigin, locale);
    await checkRightbar(context, serverOrigin, locale);
    await checkInspectorGuide(context, serverOrigin, locale);
    await checkInspectorLayoutReload(context, serverOrigin);
    await checkTabMenu(context, serverOrigin, locale);
    await checkDocumentBodies(context, serverOrigin, locale);
    await checkDocumentActions(context, serverOrigin, locale);
    await checkDeliveryActions(context, serverOrigin, locale);
    await checkNavigatorParts(context, serverOrigin, locale);
    await checkInspectorBodies(context, serverOrigin, locale);
    await checkInspectorTitles(context, serverOrigin, locale);
    await checkInspectorPeers(context, serverOrigin, locale);
    await checkCommandResult(context, serverOrigin, locale);
    await checkHistoryDocuments(context, serverOrigin, locale);
    await checkRecordedEdits(context, serverOrigin, locale);
    await checkChatNodes(context, serverOrigin, locale);
    await checkSelectionActions(context, serverOrigin, locale);
    await checkReplyImages(context, serverOrigin, locale);
    await checkFenceLayers(context, serverOrigin, locale);
    await checkToolImages(context, serverOrigin, locale);
    await checkSentImages(context, serverOrigin, locale);
    await checkUserExtensions(context, serverOrigin, locale);
    await checkMaskLifetime(context, serverOrigin, locale);
    await checkReasoningBody(context, serverOrigin, locale);
    await checkTurnActions(context, serverOrigin, locale);
    await checkMessageActions(context, serverOrigin, locale);
    await checkChatFlow(context, serverOrigin, locale);
    await checkActivityGlyph(context, serverOrigin, locale);
    await checkChatAside(context, serverOrigin, locale);
    await checkPanelSections(context, serverOrigin, locale);
    await checkTeamBoard(context, serverOrigin, locale);
    await checkPanelJobs(context, serverOrigin, locale);
    await checkSectionOrder(context, serverOrigin, locale);
    await checkConnectorTabs(context, serverOrigin, locale);
    await checkEmptySessionLayout(context, serverOrigin, locale);
    await checkBrandSlots(context, serverOrigin, locale);
    await checkContributedViews(context, serverOrigin, locale);
    await checkHistoryDemand(context, serverOrigin);
    await checkSidebarPanels(context, serverOrigin, locale);
    await checkFailedContributions(context, serverOrigin);
    const touch = await browser.newContext({ locale, hasTouch: true, viewport: { width: 390, height: 844 } });
    try {
      await checkSidebarPanels(touch, serverOrigin, locale, true);
      await checkComposerControls(touch, serverOrigin, locale);
      await checkReadingArea(touch, serverOrigin, locale);
      await checkHeaderSelection(touch, serverOrigin, locale);
      await checkDecisionControls(touch, serverOrigin, locale);
      await checkComposerReplacement(touch, serverOrigin, locale);
      await checkInputHint(touch, serverOrigin, locale);
      await checkInputActivity(touch, serverOrigin, locale);
      await checkPickerSeats(touch, serverOrigin, locale);
      await checkModelExtensions(touch, serverOrigin, locale);
      await checkChildFollowUp(touch,serverOrigin,locale,true);
      await checkWorkspaceActions(touch, serverOrigin, locale);
      await checkHeroOptions(touch, serverOrigin, locale);
      await checkActionCards(touch,serverOrigin,locale,true);
      const touchPage = await touch.newPage();
      await touchPage.clock.install({time: await touchPage.evaluate(() => new Date(2026, 11, 31, 23, 59).getTime())});
      await touchPage.goto(`${serverOrigin}/workbench`);
      await touchPage.waitForFunction(() => Boolean(window.__E2E__));
      await touchPage.locator('textarea[name=prompt]').fill('Keep this draft.');
      await touchPage.locator('[data-action=toggle-navigation]:visible').tap();
      const nav = touchPage.locator('#rsi-navigation');
      const touchTargets = async (locator, expected, height = 44) => {
        const hits = await locator.evaluateAll((elements, dy) => elements.map(el => {
          const box = el.getBoundingClientRect();
          const x = box.x + box.width / 2;
          const y = box.y + box.height / 2;
          return [[0, 0], [0, -dy], [0, dy], [-21, 0], [21, 0]].every(
            ([dx, offset]) => el.contains(document.elementFromPoint(x + dx, y + offset)));
        }), height / 2 - 1);
        assert.deepEqual(hits, Array(expected).fill(true));
      };
      await touchTargets(nav.locator([
        '[data-action=toggle-navigation]', '[data-action=new-session]',
        '[data-action=search-history]', '[data-action=session-view-options]',
        '[data-action=add-workspace]', '[data-action=footer-menu]',
      ].join(',')), 6);
      await nav.locator('[data-action=footer-menu]').tap();
      await touchTargets(nav.locator('.rsi-footer-menu button'), 3);
      await nav.locator('[data-action=logout]').tap();
      const warning = touchPage.getByRole('dialog', {name:locale === 'en' ? 'Sign out?' : '退出登录？'});
      await warning.waitFor();
      await touchTargets(warning.getByRole('button'), 2);
      await warning.locator('button[value=cancel]').tap();
      await warning.waitFor({state:'detached'});
      assert.equal(await touchPage.locator('textarea[name=prompt]').inputValue(), 'Keep this draft.');
      await touchTargets(nav.locator('.rsi-panel-list button:visible'), 4, 32);
      const pin = nav.locator('[data-action=pin-schedules]');
      await pin.tap();
      await nav.locator('[data-action=more-panels]').tap();
      await touchTargets(touchPage.locator('.rsi-panel-choices').getByRole('menuitem'), 4, 34);
      await pin.tap();
      const workspaceRow = touchPage.locator('#rsi-navigation .rsi-workspace-row').first();
      const buttons = workspaceRow.locator('button');
      const touchAreas = await buttons.evaluateAll(rows => rows.map(el => {
        const {width,height,x,y} = el.getBoundingClientRect();
        return width >= 44 && height >= 44 && getComputedStyle(el).opacity === '1'
          && el.contains(document.elementFromPoint(x + width/2, y + height/2));
      }));
      assert(touchAreas.length >= 3 && touchAreas.every(Boolean), JSON.stringify(touchAreas));
      const fold = workspaceRow.locator('[data-action=toggle-workspace]');
      const expanded = await fold.getAttribute('aria-expanded');
      await fold.tap();
      assert.notEqual(await fold.getAttribute('aria-expanded'),expanded);
      await fold.tap();
      await touchPage.locator('#rsi-navigation [data-action=toggle-navigation]').tap();
      await touchPage.keyboard.press('Control+/');
      const dialog = touchPage.locator('dialog.rsi-shortcuts[open]');
      const search = dialog.getByRole('searchbox');
      await search.fill('a');
      await touchTargets(dialog.locator('.rsi-shortcuts-close, .rsi-shortcut-clear, input'), 3);
      await dialog.locator('.rsi-shortcut-clear').tap();
      assert.equal(await search.inputValue(), '');
      const bindings = dialog.locator("button.rsi-shortcut-keys");
      const edges = await bindings.evaluateAll(buttons => buttons.slice(0, 2).map(button => {
        const row = button.closest(".rsi-shortcut-row").getBoundingClientRect();
        return [row.height, ...[row.top + 1, row.bottom - 1].map(y =>
          button.contains(document.elementFromPoint(row.left + 10, y)))];
      }));
      assert.deepEqual(edges, [[42, true, true], [42, true, true]]);
      await dialog.locator('.rsi-shortcuts-close').tap();
      await dialog.waitFor({state:'detached'});
      await touchPage.locator('[data-action=toggle-navigation]:visible').tap();
      await nav.locator('[data-action=footer-menu]').tap();
      await nav.locator('[data-action=open-settings]').tap();
      await touchTargets(touchPage.locator('#rsi-setting-lang'), 1);
      const timing = touchPage.locator('#rsi-setting-display-collapse_timing');
      await timing.scrollIntoViewIfNeeded();
      assert(await timing.evaluate(el => {
        const label = el.closest('.rsi-field').querySelector('.rsi-field-text');
        return el.getBoundingClientRect().left >= label.getBoundingClientRect().right
          && parseFloat(getComputedStyle(el).fontSize) >= 16;
      }), 'At 390px the touch selector fits beside the description');
      await touchTargets(timing, 1);
      const editKeys = touchPage.locator('#rsi-edit-shortcuts');
      await editKeys.scrollIntoViewIfNeeded();
      await touchTargets(editKeys, 1);
      const fontToggle = touchPage.locator('.rsi-font-toggle');
      await fontToggle.tap();
      await touchTargets(touchPage.locator('#rsi-setting-fontSize, .rsi-font-toggle'), 2);
      for (const scheme of ['dark', 'light']) {
        await emulateTheme(touchPage, scheme);
        const colors = await fontToggle.evaluate(button => {
          const dialog = button.closest('dialog');
          const select = dialog.querySelector('#rsi-setting-lang');
          const family = dialog.querySelector('#rsi-setting-textFontFamily');
          const surface = getComputedStyle(dialog).backgroundColor;
          return [
            [getComputedStyle(select.nextElementSibling).color, getComputedStyle(select).backgroundColor, 3],
            [getComputedStyle(family, '::placeholder').color, getComputedStyle(family).backgroundColor, 4.5],
            ...['fontSize', 'codeFontSize', 'terminalFontSize'].map(key =>
              [getComputedStyle(dialog.querySelector('#rsi-setting-' + key + '-help')).color, surface, 4.5]),
          ];
        });
        for (const [ink, fill, minimum] of colors) assert(colorContrast(ink, fill) >= minimum, ink + ' on ' + fill);
      }
      const size = touchPage.locator('#rsi-setting-fontSize');
      assert(await size.evaluate(el => parseFloat(getComputedStyle(el).fontSize) >= 16));
      const draftSize = () => touchPage.locator('.rsi-composer-input').evaluate(input => getComputedStyle(input).fontSize);
      for (const [selected, expected] of [[22, '22px'], [10, '16px'], [14, '16px']]) {
        await size.fill(String(selected));
        await size.press('Tab');
        await touchPage.waitForFunction(value => window.__E2E__.controller.preferences.store.getSnapshot().appearance.content_font_size === value, selected);
        assert.equal(await draftSize(), expected);
      }
      const textFont = touchPage.locator('#rsi-setting-textFontFamily');
      await textFont.tap();
      await touchTargets(textFont, 1);
      assert(await textFont.evaluate(el => document.activeElement === el));
      const fontFields = touchPage.locator('.rsi-font-row input, .rsi-font-family-row input');
      assert(await fontFields.evaluateAll(fields => fields.every(
        el => parseFloat(getComputedStyle(el).fontSize) >= 16)));
      await touchPage.locator('[data-action=close-settings]').tap();

      await nav.locator('[data-action=open-schedules]').tap();
      const schedules = touchPage.locator('.rsi-schedule-column');
      const options = schedules.locator('[data-action=reminder-options]');
      await options.waitFor();
      await touchTargets(schedules.locator('header').getByRole('button'), 4);
      await touchTargets(schedules.locator('.rsi-schedule-filters button, .rsi-list-search'), 5);
      const menuBox = await options.boundingBox();
      await touchPage.touchscreen.tap(menuBox.x + 2, menuBox.y + menuBox.height / 2);
      const manual = schedules.locator('[data-action=manual-reminder]');
      await manual.waitFor();
      await touchPage.keyboard.press('Escape');
      assert(await options.evaluate(b => b === document.activeElement));
      assert.equal(await options.evaluate(b => {
        b.click();
        return document.activeElement.dataset.action;
      }), 'chat-reminder', 'the menu owns Escape as soon as it opens');
      await touchPage.keyboard.press('End');
      assert(await manual.evaluate(b => b === document.activeElement));
      await touchPage.keyboard.press('Escape');
      assert(await options.evaluate(b => b === document.activeElement));
      await schedules.locator('[data-action=close-schedules]').tap();
      await checkDraftLabels(touchPage, locale);
      await checkLiveReasoning(touchPage, locale, true);
      await checkCompactGoal(touchPage, locale, touchTargets);
      const longToken = 'ghp_' + 'x'.repeat(36);
      await touchPage.evaluate(text => {
        window.__E2E__.controller.store.setState(state => ({
          ...state, entries: [{id:'touch-credential', role:'user', text}],
        }));
      }, longToken);
      const message = touchPage.locator('[data-entry-id="touch-credential"] .rsi-entry-body');
      const eye = message.locator('.rsi-mask-toggle');
      const target = await eye.boundingBox();
      assert(target.width >= 44 && target.height >= 44);
      await eye.tap();
      assert.equal(await message.textContent(), longToken);
      assert(await message.evaluate(body => body.scrollWidth <= body.clientWidth));
      await eye.tap();
      assert.equal((await message.textContent()).includes(longToken), false);
      const toggle = touchPage.locator('[data-action=toggle-session-panel]');
      assert.equal((await touchPage.locator(".rsi-topbar").boundingBox()).height, 76);
      const titleActions = touchPage.locator('.rsi-conversation-identity button[data-action]:visible');
      const hitAreas = await titleActions.evaluateAll(actions => actions.map(el => {
        const {x, y, width, height} = el.getBoundingClientRect();
        return width >= 44 && height >= 44 && el.contains(document.elementFromPoint(x + width / 2, y + height / 2));
      }));
      assert(hitAreas.length >= 3 && hitAreas.every(Boolean), JSON.stringify(hitAreas));
      const opener = touchPage.locator('[data-action=open-inspector]');
      await opener.tap();
      await touchPage.locator('[data-action=close-inspector]').tap();
      assert(await opener.evaluate(el => el === document.activeElement));
      const prompt = touchPage.locator('.rsi-composer-input');
      assert.match(await prompt.getAttribute('placeholder'), locale === 'en' ? /(?:chat|message).*\/.*@/i : /消息.*\/.*@/);
      await prompt.fill("Review @my");
      const drill = touchPage.getByRole("button", {name:locale === "en" ? "Open folder my docs/" : "打开文件夹 my docs/"});
      await drill.waitFor();
      const dir = touchPage.getByRole("option", {name:"@my docs/"});
      for (const control of [dir, drill]) {
        const rect = await control.boundingBox();
        assert(rect.width >= 44 && rect.height >= 44);
      }
      await drill.tap();
      assert.equal(await prompt.inputValue(), 'Review @"my docs/');
      const trail = touchPage.getByRole("navigation", {name:locale === "en" ? "Folder navigation" : "目录导航"});
      const root = trail.getByRole("button", {name:locale === "en" ? "Workspace" : "工作区"});
      await root.waitFor();
      assert.equal(await trail.locator('[aria-current="location"]').innerText(), "my docs");
      assert((await root.boundingBox()).height >= 44);
      assert.equal(await trail.evaluate(node => !!node.closest('[role="listbox"]')), false);
      await root.tap();
      assert.equal(await prompt.inputValue(), 'Review @"');
      assert(await prompt.evaluate(el => document.activeElement === el));
      await prompt.fill("Review @my");
      await dir.tap();
      assert.equal(await prompt.inputValue(), 'Review @"my docs/" ');
      await prompt.fill("");
      await toggle.tap();
      await prompt.focus();
      const escapes = await prompt.evaluate(input => {
        const press = init => input.dispatchEvent(new KeyboardEvent('keydown',
          {key:'Escape', bubbles:true, cancelable:true, ...init}));
        const keys = [press({isComposing:true}),press({keyCode:229})];
        input.dispatchEvent(new CompositionEvent('compositionstart',{bubbles:true}));
        keys.push(press());
        input.dispatchEvent(new CompositionEvent('compositionend',{bubbles:true}));
        keys.push(press());
        return keys;
      });
      assert.deepEqual(escapes,[true,true,true,true],'panel must leave IME cancellation to the editor');
      await prompt.evaluate(input => {
        input.addEventListener('keydown',e => e.preventDefault(),{once:true});
        input.dispatchEvent(new KeyboardEvent('keydown',{key:'Escape',bubbles:true,cancelable:true}));
      });
      assert.equal(await toggle.getAttribute('aria-expanded'),'true');
      await prompt.evaluate(input => {
        const dialog = document.createElement('dialog');
        input.ownerDocument.body.append(dialog);
        dialog.addEventListener('close',() => dialog.remove(),{once:true});
        dialog.showModal();
      });
      await touchPage.keyboard.press('Escape');
      await touchPage.locator('dialog:modal').waitFor({state:'hidden'});
      assert.equal(await toggle.getAttribute('aria-expanded'),'true','modal owns Escape');
      await prompt.press('Escape');
      assert.equal(await toggle.getAttribute('aria-expanded'),'false');
      assert.ok(await prompt.evaluate(el => document.activeElement === el));
      await toggle.tap();
      const folder = touchPage.locator('[data-action=session-details]');
      const disclosure = touchPage.locator('[data-session-panel][data-mode=overlay]');
      assert.equal(await toggle.getAttribute('aria-controls'),await disclosure.getAttribute('id'));
      const summary = await disclosure.boundingBox();
      assert.ok(summary.height <= 80 && summary.width === 280,'collapsed overlay keeps the first reply visible');
      await folder.tap();
      const controls = disclosure.locator('button:is([data-action], [data-fold-mode])');
      const targets = await controls.evaluateAll(buttons => buttons.map(el => {
        const {width, height} = el.getBoundingClientRect();
        return width >= 44 && height >= 44;
      }));
      assert.deepEqual(targets, Array(5).fill(true));
      if (process.env.RSI_WEB_REPORT) await touchPage.screenshot({path:join(process.env.RSI_WEB_REPORT,'session-details-touch-'+locale+'.png')});
      await folder.press('Escape');
      await disclosure.waitFor({state:'hidden'});
      assert.ok(await toggle.evaluate(el => document.activeElement === el));
      await toggle.tap();
      await disclosure.waitFor();
      await toggle.tap();
      await disclosure.waitFor({state:'hidden'});
      await touchPage.evaluate(() => { window.__E2E__.childPaneProbe = true; });
      await toggle.tap();
      const touchActivity = disclosure.locator('[data-panel-section="activity"]');
      const touchAside = touchActivity.getByRole("button", {name: locale === "en" ? "Open Review in the side pane" : "在侧栏打开Review"});
      await touchAside.waitFor();
      const touchFold = touchActivity.locator('.rsi-activity-fold');
      await touchFold.tap();
      assert.equal(await touchActivity.locator("li").count(),13);
      await touchFold.tap();
      assert(await touchActivity.locator(".rsi-panel-grip").isHidden(), "a lone section has no move target");
      assert.deepEqual(await touchActivity.locator("button:visible, li summary:visible").evaluateAll(nodes => nodes.map(node => {
        const {x,y,width,height} = node.getBoundingClientRect();
        return width >= 44 && height >= 44 && node.contains(document.elementFromPoint(x + width/2, y + height/2));
      })), [true,true,true,true]);
      if (process.env.RSI_WEB_REPORT) await disclosure.screenshot({path:join(process.env.RSI_WEB_REPORT,'subagent-touch-'+locale+'.png')});
      for (let i = 0; i < 7; i++) await touchActivity.locator("li > details > summary").nth(i).tap();
      const deepest = touchActivity.getByRole("button", {name:"Check evidence 8",exact:true});
      await deepest.evaluate(el => el.scrollIntoView({block:"center"}));
      assert.deepEqual(await deepest.evaluate(el => {
        const label = document.createRange();
        label.selectNodeContents(el);
        const hit = node => {
          const {x,y,width,height} = node.getBoundingClientRect();
          return width >= 44 && height >= 44 && node.contains(document.elementFromPoint(x + width/2, y + height/2));
        };
        return {lines:label.getClientRects().length, task:hit(el), side:hit(el.parentElement.querySelector(".rsi-open-subagent"))};
      }),{lines:1,task:true,side:true});
      if (process.env.RSI_WEB_REPORT) await disclosure.screenshot({path:join(process.env.RSI_WEB_REPORT,'subagent-deep-'+locale+'.png')});
      await touchAside.tap();
      await disclosure.waitFor({state:'hidden'});
      await touchPage.locator('#rsi-inspector').getByText('complete',{exact:true}).waitFor();
      await touchPage.locator('[data-action=close-inspector]').tap();
      await touchPage.evaluate(() => { window.__E2E__.childPaneProbe = false; });
      await checkTouchDeliveries(touchPage, locale);
      await checkAnswerActions(touchPage, locale, true);
      await checkTeamIndicator(touchPage, locale, true);
      await checkPlugins(touchPage, locale, true);
      await touchPage.evaluate(() => window.__E2E__.controller.selectWorkspace(window.__E2E__.wsA, 'blank'));
      const workspace = touchPage.getByRole('button', {name:locale === 'en' ? /^Choose workspace · / : /^选择工作区 · /});
      assert((await workspace.boundingBox()).height >= 44);
      const workspaces = await touchPage.evaluate(() => {
        const { store } = window.__E2E__.controller;
        const saved = store.getSnapshot().workspaces;
        store.setState(s => ({...s, workspaces: []}));
        return saved;
      });
      assert((await touchPage.locator('[data-action="choose-workspace"]').boundingBox()).height >= 44);
      await touchPage.evaluate(() => window.__E2E__.controller.store.setState(s => ({
        ...s, lastError: 'workspace/'.repeat(8),
      })));
      const banner = touchPage.locator('.rsi-error-banner[role="alert"]');
      const dismiss = banner.getByRole('button');
      assert(await banner.evaluate(el => el.scrollWidth <= el.clientWidth));
      assert(await dismiss.evaluate(el => {
        const text = document.createRange();
        text.selectNodeContents(el);
        return text.getClientRects().length === 1 && el.offsetHeight >= 44 && el.offsetWidth >= 44;
      }));
      await dismiss.tap();
      await banner.waitFor({state:'hidden'});
      await touchPage.evaluate(saved => {
        const { controller, wsA } = window.__E2E__;
        controller.store.setState(s => ({...s, workspaces: saved.map(ws => ws.id === wsA
          ? {...ws, name:'default-workspace', path:'/home/user/RSIversi/default-workspace'} : ws)}));
      }, workspaces);
      const choices = touchPage.locator('.rsi-blank-choices button:is(.rsi-workspace-chip, .rsi-preset-trigger)');
      assert.deepEqual(await choices.evaluateAll(buttons => buttons.map(b => getComputedStyle(b).fontSize)), ['16px','16px']);
      assert.deepEqual(await choices.locator('span').allTextContents(), locale === 'en'
        ? ['Default workspace', 'Default preset'] : ['默认工作区', '默认预设']);
      assert.deepEqual(await choices.evaluateAll(buttons => buttons.map(button => {
        const label = button.querySelector('span');
        return button.offsetHeight >= 44 && button.offsetWidth >= 44 && label.scrollWidth <= label.clientWidth;
      })), [true, true]);
      assert.match(await prompt.getAttribute('placeholder'), locale === 'en'
        ? /(?:task|build).*\/.*@.*file.*session/i : /(?:任务|构建).*\/.*@.*文件.*(?:会话|对话)/);
      assert.equal(await prompt.getAttribute('aria-label'), locale === 'en' ? 'Message' : '消息');
      assert(await prompt.evaluate(field => field.scrollHeight <= field.clientHeight));
      const touchControls = touchPage.locator('.rsi-composer-bar .rsi-composer-icon');
      assert.deepEqual(await touchControls.evaluateAll(buttons => buttons.map(button => {
        const target = button.getBoundingClientRect();
        const card = button.closest('.rsi-composer').getBoundingClientRect();
        return target.width >= 44 && target.height >= 44 && target.left >= card.left && target.right <= card.right;
      })), [true, true]);
      if (process.env.RSI_WEB_REPORT) await touchPage.screenshot({path:join(process.env.RSI_WEB_REPORT,'blank-touch-'+locale+'.png')});
      await touchPage.setViewportSize({width:390, height:320});
      await prompt.fill('Long draft\n'.repeat(30));
      await touchPage.locator('[data-action=composer-actions]').tap();
      await touchPage.waitForFunction(() => {
        const option = document.querySelector('.rsi-autocomplete-item[aria-selected=true]').getBoundingClientRect();
        const list = document.querySelector('.rsi-trigger-results').getBoundingClientRect();
        return option.height >= 44 && option.top >= list.top && option.bottom <= list.bottom
          && list.top >= document.querySelector('.rsi-conversation-body').getBoundingClientRect().top;
      });
      if (process.env.RSI_WEB_REPORT) await touchPage.screenshot({path:join(process.env.RSI_WEB_REPORT,'add-touch-'+locale+'.png')});
      await prompt.press('Escape');
      await prompt.fill('');
      await touchPage.setViewportSize({width:390,height:844});
      await touchPage.evaluate(workspaces => {
        window.__E2E__.controller.store.setState(s => ({...s, workspaces}));
      }, workspaces);
      await workspace.tap();
      const touchMenu = touchPage.locator('.rsi-workspace-menu');
      const touchSearch = touchMenu.getByRole('searchbox');
      await touchSearch.waitFor();
      assert(!await touchSearch.evaluate(el => el === document.activeElement));
      const touchTarget = touchMenu.getByRole('button', {name:'Repo A', exact:true});
      assert((await touchTarget.boundingBox()).height >= 44);
      if (process.env.RSI_WEB_REPORT) await touchPage.screenshot({path:join(process.env.RSI_WEB_REPORT,'workspace-touch-'+locale+'.png')});
      await touchTarget.tap();
      await touchMenu.waitFor({state:'hidden'});
      const presetButton = touchPage.locator('.rsi-preset-trigger');
      await presetButton.tap();
      const presets = touchPage.locator('.rsi-preset-menu:popover-open');
      const notes = presets.getByRole('button', {name:'Notebook',exact:true});
      await notes.waitFor();
      assert(await notes.evaluate(el => el.innerText.includes('For taking notes')));
      assert(await presets.locator('button:enabled').evaluateAll(rows => rows.every(row => row.offsetHeight >= 44)));
      for (const picker of [presets,touchMenu]) {
        if (picker === touchMenu) await workspace.tap();
        for (const [width,height] of [[390,844],[320,260],[640,360],[390,844]]) {
          await touchPage.setViewportSize({width,height});
          assert(await picker.evaluate(el => {
            const {top,left,right,bottom} = el.getBoundingClientRect();
            return Math.min(top,left,innerWidth-right,innerHeight-bottom) >= 11.99 && el.clientWidth >= el.scrollWidth;
          }), 'Blank composer picker fits the resized viewport at ' + width);
          if (height === 844) {
            const anchor = await (picker === presets ? presetButton : workspace).boundingBox();
            const gap = (await picker.boundingBox()).y - anchor.y - anchor.height;
            assert(Math.abs(gap - 4) < 0.1, 'Blank picker gap ' + gap);
          }
          await touchPage.keyboard.press('End');
          assert(await picker.locator('button:enabled').last().evaluate(el => {
            const {x,y,width,height} = el.getBoundingClientRect();
            return el === document.activeElement && el.contains(document.elementFromPoint(x+width/2,y+height/2));
          }), 'End reaches the last available choice at ' + width);
        }
        await touchPage.keyboard.press('Escape');
        assert(await (picker === presets ? presetButton : workspace).evaluate(el => el === document.activeElement));
      }
      await touchPage.setViewportSize({width:320,height:844});
      const initialHeight = (await prompt.boundingBox()).height;
      await prompt.fill('A');
      assert.equal((await prompt.boundingBox()).height, initialHeight, 'the hint must not displace the first line');
      await prompt.fill('A\nB');
      assert.equal((await prompt.boundingBox()).height, initialHeight, 'blank composer reserves two lines');
      await prompt.fill(Array(6).fill('行 Draft').join('\n'));
      assert((await prompt.boundingBox()).height > initialHeight * 2);
      await prompt.fill(Array(40).fill('行 Draft').join('\n'));
      const fullHeight = (await prompt.boundingBox()).height;
      assert(await prompt.evaluate(el => el.scrollHeight > el.clientHeight));
      await touchPage.setViewportSize({width:390,height:390});
      assert((await prompt.boundingBox()).height < fullHeight);
      const sendBox = await touchPage.locator('[data-action="send-prompt"]').boundingBox();
      assert(sendBox.y + sendBox.height <= 390, JSON.stringify(sendBox));
      await prompt.fill('');
      assert.equal((await prompt.boundingBox()).height, initialHeight);
      await touchPage.setViewportSize({width:390,height:844});
      await checkModelMenuPlacement(touchPage, locale, 'touch');
      await touchPage.evaluate(() => {
        const {controller, wsA} = window.__E2E__;
        controller.selectWorkspace(wsA, 'blank');
      });
      const blankTools = touchPage.getByRole('button', {name:locale === 'en' ? 'Workspace Inspector' : '工作区检查器', exact:true});
      await blankTools.waitFor();
      const sizes = await touchPage.locator('.rsi-topbar > button').evaluateAll(buttons =>
        buttons.map(button => [button.offsetWidth, button.offsetHeight]));
      assert(sizes.every(([width,height]) => width >= 44 && height >= 44), JSON.stringify(sizes));
      assert.equal((await touchPage.locator('.rsi-topbar').boundingBox()).height,
        Math.max(...sizes.map(([,height]) => height)));
      assert(await blankTools.evaluate(el => {
        const {x,y,width,height} = el.getBoundingClientRect();
        return [y+1,y+height-1].every(top => el.contains(document.elementFromPoint(x+width/2,top)));
      }));
      await blankTools.tap();
      await touchPage.locator('#rsi-inspector .rsi-inspector-start button').first().waitFor();
      await touchPage.keyboard.press('Escape');
      await touchPage.locator('#rsi-inspector').waitFor({state:'hidden'});
      await checkModelCatalogRefresh(touchPage);
      await checkCompactQueue(touchPage, locale, touchTargets);
    } finally { await touch.close(); }
    if (process.env.RSI_WEB_REPORT) {
      await mkdir(process.env.RSI_WEB_REPORT, { recursive: true });
      for (const scale of [1, 2]) {
        const visual = await browser.newContext({ locale, userAgent: webWinUa, deviceScaleFactor: scale, reducedMotion: 'reduce' });
        try {
          const shot = await visual.newPage();
          await shot.goto(`${serverOrigin}/workbench`);
          await shot.waitForFunction(() => Boolean(window.__E2E__));
          await checkUserMessage(shot, locale, scale);
          for (const [width, height] of [[1440, 900], [390, 844]]) {
            await shot.setViewportSize({ width, height });
            await shot.waitForFunction(compact => window.__E2E__.app.dock.store.getSnapshot().isCompactViewport === compact, width < 768);
            for (const colorScheme of ['light', 'dark']) {
              await emulateTheme(shot, colorScheme);
              await shot.evaluate(() => document.fonts.ready);
              await shot.screenshot({ path: join(process.env.RSI_WEB_REPORT, `shell-${locale}-${width}-${scale}x-${colorScheme}.png`) });
              await shot.keyboard.press('Control+Alt+k');
              const search = shot.locator('search.rsi-history-search');
              const input = search.getByRole('searchbox');
              await input.fill('example');
              await input.press('Enter');
              await search.getByText('indexed excerpt', {exact: true}).waitFor();
              const rect = await search.boundingBox();
              assert(rect && rect.x >= 0 && rect.x + rect.width <= width && rect.y >= 0 && rect.y + rect.height <= height);
              await shot.screenshot({ path: join(process.env.RSI_WEB_REPORT, `search-${locale}-${width}-${scale}x-${colorScheme}.png`) });
              await input.press('Escape');
              await search.waitFor({state: 'detached'});
            }
          }
        } finally { await visual.close(); }
      }
    }
    await page.setViewportSize({ width: 1025, height: 844 });
    const left = page.locator('.rsi-pane-left');
    await left.waitFor({ state: 'visible' });
    assert.equal((await left.boundingBox()).width, 280);
    await page.setViewportSize({ width: 1024, height: 844 });
    assert.equal((await left.boundingBox()).width, 280);
    await page.setViewportSize({ width: 1023, height: 844 });
    await page.waitForFunction(() => window.__E2E__.app.dock.store.getSnapshot().sidebarMode === "narrow");
    assert.equal((await left.boundingBox()).width, 56);
    await page.setViewportSize({ width: 769, height: 844 });
    assert.equal((await left.boundingBox()).width, 56);
    await page.setViewportSize({ width: 768, height: 844 });
    await left.waitFor({ state: 'visible' });
    assert.equal((await left.boundingBox()).width, 56);
    await left.locator('[data-action="toggle-navigation"]').click();
    assert.equal((await left.boundingBox()).width, 280);
    const reconnect = await page.evaluate(() => {
      const {controller, wsA} = window.__E2E__;
      const previous = controller.store.getSnapshot();
      const sessions = Array.from({length:3000}, (_, index) => ({
        workspaceId:wsA, sessionId:'directory-'+index, title:'Conversation '+index,
        pinned:index === 2998,
      }));
      const snapshot = controller.attention.rows.getSnapshot();
      controller.attention.rows.setState(new Map([49,50].map(index =>
        ['directory-'+index, {status:'unread',reading:{manual:true,unseen:false,failed:false}}])));
      controller.store.setState(s => ({...s, sessions, activeWorkspaceId:wsA, activeSessionId:'directory-2999'}));
      const directory = document.querySelector('nav.rsi-session-scroll');
      const group = directory.querySelector('[data-session-id="directory-2999"]').closest('[role="group"]');
      const visible = () => [...group.querySelectorAll('[data-session-id]')].map(button => button.dataset.sessionId);
      const firstPage = visible();
      const more = group.querySelector('[data-action="more-in-workspace"]');
      const firstRows = Array.from(group.querySelectorAll('[data-session-id]'));
      more?.click();
      const secondPage = visible();
      const retainedRows = firstRows.filter(row => group.contains(row)).length;
      const pageFocus = document.activeElement?.dataset.sessionId;
      const row = group.querySelector('[data-session-id="directory-2999"]');
      row.focus();
      const before = directory.scrollTop;
      const observer = new MutationObserver(() => {});
      observer.observe(directory, {childList:true,subtree:true});
      const start = performance.now();
      controller.store.setState(s => ({...s, connected:!previous.connected}));
      const elapsed = performance.now() - start;
      const result = {rows:directory.querySelectorAll('[data-session-id]').length,
        mutations:observer.takeRecords().length, elapsed,
        sameFocus:document.activeElement === row, sameScroll:directory.scrollTop === before,
        online:!document.querySelector('[data-action="reconnect"]')};
      observer.disconnect();
      for (let start = 10; start < 50; start += 5) more.click();
      const throughAttention = visible();
      const scroll = directory.closest('.rsi-sidebar-scroll');
      const wheel = deltaY => directory.dispatchEvent(new WheelEvent('wheel',
        {bubbles:true, cancelable:true, deltaY}));
      scroll.scrollTop = directory.scrollTop = 0;
      const extent = scroll.scrollHeight - scroll.clientHeight;
      wheel(extent + 48);
      const down = [scroll.scrollTop === extent, directory.scrollTop];
      wheel(-64);
      const up = [scroll.scrollTop === extent - 16, directory.scrollTop];
      result.gesture = {down, up};
      scroll.scrollTop = 0;
      const attentionKept = group.contains(firstRows.find(button => button.dataset.sessionId === 'directory-49'));
      controller.store.setState(() => previous);
      controller.attention.rows.setState(snapshot);
      return {...result, expectedOnline:!previous.connected, firstPage, secondPage, pageFocus, retainedRows,
        throughAttention, attentionKept};
    });
    console.info('workspace reconnect', JSON.stringify({rows:reconnect.rows, mutations:reconnect.mutations,
      elapsed:reconnect.elapsed, sameFocus:reconnect.sameFocus, sameScroll:reconnect.sameScroll}));
    assert.deepEqual(reconnect.gesture, {down:[true,48], up:[true,0]});
    assert.equal(reconnect.mutations, 0);
    assert(reconnect.sameFocus && reconnect.sameScroll);
    assert.equal(reconnect.online, reconnect.expectedOnline);
    const important = [49,2998,2999];
    const rowIds = indices => indices.map(index => 'directory-'+index);
    assert.equal(reconnect.firstPage.length, 8);
    assert.equal(reconnect.retainedRows, reconnect.firstPage.length);
    assert(reconnect.attentionKept);
    assert.deepEqual(reconnect.throughAttention, rowIds([...Array.from({length:50}, (_, i) => i),2998,2999]));
    assert.deepEqual(reconnect.firstPage, rowIds([0,1,2,3,4,...important]));
    assert.deepEqual(reconnect.secondPage, rowIds([0,1,2,3,4,5,6,7,8,9,...important]));
    assert.equal(reconnect.pageFocus, 'directory-5');
    const searchWork = await page.evaluate(() => {
      const {controller, wsA} = window.__E2E__;
      const previous = controller.store.getSnapshot();
      const sessions = Array.from({length:1000}, (_, i) => ({
        sessionId:'search-corpus-'+i, title:'Search corpus '+i, workspaceId:wsA, cwd:'/work',
      }));
      controller.store.setState(s => ({...s, sessions}));
      const originalSet = Map.prototype.set;
      let positions = 0;
      Map.prototype.set = function(key, value) {
        if (typeof value === 'number' && typeof key === 'string' && key.startsWith('search-corpus-')) positions++;
        return originalSet.call(this, key, value);
      };
      try {
        document.querySelector('[data-action="search-history"]').click();
        const dialog = document.querySelector('.rsi-history-search');
        const visible = () => dialog.querySelectorAll('[data-history="recent"] [data-session-id]').length;
        const blank = visible();
        const input = dialog.querySelector('[role="searchbox"]');
        input.value = 'sco';
        input.dispatchEvent(new InputEvent('input', {bubbles:true, isComposing:true}));
        return {blank, composing:visible(), positions};
      } finally {
        Map.prototype.set = originalSet;
        document.querySelector('[data-action="close-search"]')?.click();
        controller.store.setState(() => previous);
      }
    });
    console.info('local title search', JSON.stringify(searchWork));
    assert.deepEqual(searchWork, {blank:32, composing:32, positions:0});
    const newSessionButton = left.locator('[data-action="new-session"]');
    const newSessionName = locale === 'en' ? 'New Session' : '新会话';
    assert.equal(await newSessionButton.getAttribute('aria-keyshortcuts'), 'Control+Alt+N');
    await page.mouse.move(700, 400);
    assert(await newSessionButton.evaluate(button => {
      const box = button.getBoundingClientRect();
      const first = button.querySelector('svg').getBoundingClientRect();
      const last = button.querySelector('.rsi-new-session-content > span').getBoundingClientRect();
      return box.height === 38 && Math.abs((first.left + last.right) - (box.left + box.right)) < 2;
    }), 'the new-session icon and label should be centered');
    await newSessionButton.hover();
    assert.equal(await newSessionButton.locator('kbd:visible').textContent(), 'Ctrl + Alt + N');
    await left.locator('[data-action="toggle-navigation"]').click();
    assert.equal((await left.boundingBox()).width, 56);
    assert.equal(await newSessionButton.getAttribute('aria-label'), newSessionName);
    assert.equal(await newSessionButton.getAttribute('title'), newSessionName);
    assert.equal((await newSessionButton.boundingBox()).width, 36);
    assert.equal(await newSessionButton.locator('kbd:visible').count(), 0);
    const automationLabel = locale === 'en' ? 'Automation tasks' : '自动化任务';
    assert.equal(await left.getByRole('button', {name:automationLabel, exact:true}).getAttribute('aria-controls'), 'rsi-main-panel');
    await page.setViewportSize({ width: 767, height: 844 });
    await left.waitFor({ state: 'hidden' });
    const drawerToggle = page.locator('[data-action="toggle-navigation"]:visible');
    for (const dismiss of [
      () => page.keyboard.press('Escape'),
      () => page.locator('.rsi-drawer-scrim').click(),
    ]) {
      await drawerToggle.click();
      await left.waitFor({state:'visible'});
      await left.locator('[data-action="open-schedules"]').focus();
      await dismiss();
      await left.waitFor({state:'hidden'});
      assert(await drawerToggle.evaluate(b => document.activeElement === b), 'navigation dismissal must restore focus');
    }
    await drawerToggle.click();
    await left.waitFor({ state: 'visible' });
    await left.getByRole('button', {name:automationLabel, exact:true}).press('Enter');
    await left.waitFor({ state: 'hidden' });
    {
      const catalog = page.getByRole('main', {name:automationLabel});
      const heading = catalog.getByRole('heading', {level:1, name:automationLabel});
      assert(await heading.evaluate(el => el === document.activeElement));
      const action = name => catalog.locator('[data-action="' + name + '"]');
      const row = action('select-reminder');
      await row.getByText('Send the review notes').waitFor();
      assert.match(await row.innerText(), /0 9 \* \* 1-5 · America\/New_York/);
      await page.evaluate(() => window.__E2E__.controller.store.setState(s => ({...s,canArchive:false})));
      await row.focus();
      assert(await action('reminder-options').isHidden());
      const endRadius = () => action('new-reminder').evaluate(el => getComputedStyle(el).borderStartEndRadius);
      assert.equal(await endRadius(), '12px');
      await page.evaluate(() => window.__E2E__.controller.store.setState(s => ({...s,canArchive:true})));
      await action('reminder-options').waitFor();
      assert.equal(await endRadius(), '0px');
      const stable = await row.evaluate(el => {
        const observer = new MutationObserver(() => {});
        observer.observe(el, {subtree:true, characterData:true, childList:true});
        const stream = [...window.__E2E__.streams.values()].find(s => s.path.endsWith('/scheduled-tasks-observe/5/stream'));
        const group = {position:{session_id:'other'},archived:false,exhausted:false,reminders:[{executing:false,
          rule:{id:'review',active:true,consumed:false,prompt:'Other conversation',due_ms:1885554000000,recurrence:{kind:'once'}}}]};
        stream.handlers.onItem({kind:'page',index:1,sessions:[group]});
        stream.handlers.onItem({kind:'complete',pages:2});
        stream.handlers.onItem({kind:'complete',pages:1});
        const result = {connected:el.isConnected, focused:document.activeElement === el, mutations:observer.takeRecords().length};
        observer.disconnect();
        return result;
      });
      assert.deepEqual(stable, {connected:true, focused:true, mutations:0});
      await row.press('Enter');
      await action('filter-active').click();
      const reminderDetail = catalog.locator('#rsi-reminder-detail');
      assert(await reminderDetail.isVisible(), 'the active filter preserves the detail');
      const textWrites = await reminderDetail.evaluate(el => {
        const observer = new MutationObserver(() => {});
        observer.observe(el, {subtree:true, characterData:true, childList:true});
        const stream = [...window.__E2E__.streams.values()].find(s => s.path.endsWith('/scheduled-tasks-observe/5/stream'));
        stream.handlers.onItem({kind:'page',index:1,sessions:[{position:{session_id:'other'},reminders:[
          {executing:false,rule:{id:'more',active:true,prompt:'Other task',recurrence:{kind:'once'}}}
        ]}]});
        stream.handlers.onItem({kind:'complete',pages:2});
        stream.handlers.onItem({kind:'complete',pages:1});
        const writes = observer.takeRecords().length;
        observer.disconnect();
        return writes;
      });
      assert.equal(textWrites, 0, 'other pages leave the selected text alone');

      const editor = catalog.locator('dialog.rsi-schedule-editor[open]');
      const task = editor.locator('textarea[name="task"]');
      const savedChanges = () => page.evaluate(() => window.__E2E__.rpcLog.filter(c =>
        c.path.includes('/execute-command/') && c.req.input.command === 'rsi.schedule.change').map(c => c.req));
      await action('edit-reminder').press('Enter');
      assert(await task.evaluate(el => el === document.activeElement));
      assert(await action('save-reminder').isDisabled(), 'unchanged edits preserve the deadline');
      await task.press('Escape');
      await editor.waitFor({state:'detached'});
      assert(await action('edit-reminder').evaluate(el => el === document.activeElement));
      await action('edit-reminder').click();
      await task.fill('New text for review');
      await action('save-reminder').click();
      await editor.waitFor({state:'detached'});
      const [editRequest] = await savedChanges();
      assert.equal(editRequest.target, 'sess_a');
      const patch = editRequest.input.arguments;
      assert.equal(patch.expected.prompt, 'Send the review notes');
      assert.equal(patch.expected.recurrence.time_zone, 'America/New_York');
      assert.deepEqual(Object.keys(patch).sort(), ['action','expected','prompt']);
      assert.equal(patch.prompt, 'New text for review');
      await action('toggle-reminder').click();
      await page.waitForFunction(() => window.__E2E__.rpcLog.some(c => c.req?.input?.arguments?.active === false));
      assert.deepEqual((await savedChanges()).at(-1).input.arguments,{action:'edit',expected:patch.expected,active:false});
      await action('filter-paused').click();
      await row.getByText('Paused review').waitFor();
      assert.match(await row.innerText(), locale === 'en' ? /Scheduled for / : /原定 /);
      await action('filter-ended').click();
      await row.getByText('Remind me once').waitFor();
      await action('filter-all').click();
      const searchReminders = catalog.getByRole('searchbox');
      await searchReminders.fill('REVIEW NOTES');
      assert.equal(await row.count(), 1);
      await page.setViewportSize({width:390,height:844});
      await row.press('Enter');
      assert(await reminderDetail.getByRole('heading').evaluate(el => el === document.activeElement));
      await action('delete-reminder').click();
      await page.evaluate(() => {
        window.holdCatalog = true;
        const stream = [...window.__E2E__.streams.values()].find(s => s.path.endsWith('/scheduled-tasks-observe/5/stream'));
        stream.handlers.onError(new Error('Disconnected in detail'));
      });
      assert(await reminderDetail.getByText('Disconnected in detail').isVisible());
      const reconnect = action('retry-schedules');
      assert(await reconnect.isVisible());
      assert(await action('edit-reminder').isDisabled());
      assert(await action('toggle-reminder').isDisabled());
      assert(await action('confirm-delete-reminder').isDisabled());
      await reconnect.press('Enter');
      assert(await reminderDetail.isVisible());
      assert(await reminderDetail.getByRole('heading').evaluate(el => el === document.activeElement));
      assert(await action('run-reminder').isDisabled());
      assert(await action('delete-reminder').isDisabled());
      assert(await action('confirm-delete-reminder').isHidden());
      await page.evaluate(() => {window.holdCatalog = false; window.publishCatalog();});
      assert(await action('run-reminder').isEnabled());
      await action('run-reminder').click();
      await reminderDetail.getByText(locale === 'en' ? 'Queued in the linked conversation.' : '已加入关联对话的队列。').waitFor();
      await action('delete-reminder').click();
      await action('cancel-delete-reminder').press('Escape');
      assert(await action('delete-reminder').evaluate(el => el === document.activeElement));
      if (process.env.RSI_WEB_REPORT) {
        await mkdir(process.env.RSI_WEB_REPORT,{recursive:true});
        await page.screenshot({path:join(process.env.RSI_WEB_REPORT, 'reminder-detail-' + locale + '.png')});
      }
      await action('delete-reminder').press('Escape');
      assert(await row.evaluate(el => el === document.activeElement));
      await searchReminders.fill('');
      await page.setViewportSize({width:1200,height:844});
      await row.filter({hasText:'Send the review notes'}).click();
      await page.evaluate(() => {window.holdReminder = true;});
      await action('run-reminder').click();
      assert(await action('delete-reminder').isDisabled());
      await row.filter({hasText:'Paused review'}).click();
      assert(await action('delete-reminder').isEnabled(), 'another task is independent of a pending run');
      await row.filter({hasText:'Send the review notes'}).click();
      assert(await action('run-reminder').isDisabled());
      await page.evaluate(() => window.releaseReminder());
      await page.waitForFunction(() => !document.querySelector('[data-action="run-reminder"]').disabled);
      if (process.env.RSI_WEB_REPORT) await page.screenshot({path:join(process.env.RSI_WEB_REPORT, 'reminder-workspace-' + locale + '.png')});
      await action('delete-reminder').click();
      await action('confirm-delete-reminder').click();
      assert(await reminderDetail.isHidden());
      assert.equal(await row.count(), 2);
      await page.evaluate(() => {
        const stream = [...window.__E2E__.streams.values()].find(s => s.path.endsWith('/scheduled-tasks-observe/5/stream'));
        stream.handlers.onItem({kind:'page',index:0,sessions:[]});
      });
      await searchReminders.fill('paused');
      assert.equal(await row.count(), 1, 'unpublished catalog pages do not affect search');
      await page.evaluate(() => [...window.__E2E__.streams.values()].find(s => s.path.endsWith('/scheduled-tasks-observe/5/stream'))
        .handlers.onItem({kind:'complete',pages:0}));
      assert.equal(await row.count(), 0, 'completion truncates prior pages');
      await page.evaluate(() => [...window.__E2E__.streams.values()].find(s => s.path.endsWith('/scheduled-tasks-observe/5/stream'))
        .handlers.onError(new Error('Catalog disconnected')));
      await catalog.getByText('Catalog disconnected').waitFor();
      await action('retry-schedules').click();
      await row.getByText('Paused review').waitFor();
      await searchReminders.fill('');
      await action('filter-active').click();
      await action('reminder-options').press('Enter');
      await action('manual-reminder').press('Enter');
      await task.fill('Daily briefing');
      await editor.locator('[name="destination"]').selectOption('sess_b');
      await editor.locator('[name="frequency"]').selectOption('weekdays');
      await editor.locator('[name="time"]').fill('08:45');
      await editor.locator('[name="zone"]').fill('Asia/Shanghai');
      await page.evaluate(() => { window.__E2E__.unknownReminder = true; });
      await action('save-reminder').click();
      await editor.getByText('Reminder receipt unavailable').waitFor();
      assert(await task.isDisabled());
      await action('save-reminder').click();
      await editor.waitFor({state:'detached'});
      const [first, retryRequest] = (await savedChanges()).slice(-2);
      assert.deepEqual(retryRequest, first);
      assert.equal(first.target, 'sess_b');
      assert.deepEqual(first.input.expected_revision,{kind:'durable',control_seq:42});
      assert.deepEqual(first.input.arguments,{action:'create',prompt:'Daily briefing',
        rule:{kind:'cron',expression:'45 8 * * 1-5',time_zone:'Asia/Shanghai'}});
      await page.evaluate(() => window.__E2E__.controller.store.setState(s => ({...s,canArchive:false})));
      assert(await action('create-reminder').isHidden());
      const suggested = catalog.locator('[data-template="brief"]');
      const oldPreset = await suggested.elementHandle();
      const oldNew = await action('new-reminder').elementHandle();
      await suggested.click();
      const seeded = await page.locator('textarea[name="prompt"]').inputValue();
      assert(seeded.includes(locale === 'en' ? 'Weekdays at 9:00' : '工作日 9:00'));
      await oldPreset.evaluate(el => el.click());
      await oldNew.evaluate(el => el.click());
      assert.equal(await page.locator('textarea[name="prompt"]').inputValue(), seeded, 'retired actions cannot append to the draft');
      await page.locator('textarea[name="prompt"]').fill('');
      await left.getByRole('button', {name:automationLabel, exact:true}).click();
      await action('close-schedules').click();
      await left.locator('[data-session-id="sess_a"] .rsi-session-title').click();
      assert.equal(await page.evaluate(() => [...window.__E2E__.streams.values()].filter(s => s.path.includes('/scheduled-tasks-observe/')).length), 0);
    }
    await page.setViewportSize({ width: 390, height: 844 });

    const writes = await page.evaluate(async () => {
      const {controller,rpcLog} = window.__E2E__;
      const set = (key,value) => controller.preferences.save('appearance',key,value);
      const calls = () => rpcLog.filter(c => c.req?.parent === 'appearance').length;
      const start = calls();
      try {
        await controller.preferences.setTheme('dark');
        await controller.preferences.setTheme('dark');
        await set('content_font_size',20);
        await set('content_font_size',20);
        await set('code_font_size',15);
        await set('terminal_font_size',19);
        const sample = document.createElement('div');
        sample.innerHTML = '<div class="rsi-entry-body"><code class="rsi-md-inline-code"></code></div><div class="rsi-md-codeblock"><pre></pre></div><div class="rsi-tool-result"><pre></pre></div><pre class="rsi-terminal-view"></pre>';
        document.body.append(sample);
        const draft = document.querySelector('.rsi-composer-input');
        const bar = document.querySelector('.rsi-composer-bar');
        const pixels = [document.body,draft,bar,...sample.querySelectorAll('.rsi-entry-body,code,pre')]
          .map(el => getComputedStyle(el).fontSize);
        sample.remove();
        return {writes:calls()-start, local:localStorage.getItem('rsi.web.theme'), pixels, theme:document.documentElement.dataset.theme};
      } finally {
        await set('content_font_size',14);
        await set('code_font_size',11);
        await set('terminal_font_size',13);
        await controller.preferences.setTheme('system');
      }
    });
    assert.deepEqual(writes,{writes:4,local:null,pixels:['14px','20px','14px','20px','15px','15px','15px','19px'],theme:'dark'});

    const prompt = page.locator('.rsi-composer-input');
    const queries = () => page.evaluate(() => window.__E2E__.rpcLog
      .filter(call => call.path.includes('/files/complete-reference/')).map(call => call.req.input.query));
    const firstLookup = (await queries()).length;
    await prompt.focus();
    const composeMention = (data, trailing) => prompt.evaluate((el, {data, trailing}) => {
      const input = (text, isComposing) => el.dispatchEvent(new InputEvent('input', {
        bubbles:true, data:text, isComposing, inputType:'insertCompositionText',
      }));
      el.dispatchEvent(new CompositionEvent('compositionstart', {bubbles:true}));
      el.value = 'Review @m';
      input('m', true);
      el.value = 'Review @my';
      input(data, true);
      el.dispatchEvent(new CompositionEvent('compositionend', {bubbles:true, data}));
      if (trailing) input(data, false);
    }, {data, trailing});
    const folder = page.getByRole('option', {name:'@my docs/',selected:true});
    await composeMention('my', false);
    await folder.waitFor();
    await composeMention('', true);
    assert(await folder.isHidden());
    await composeMention('my', true);
    await folder.waitFor();
    assert.deepEqual((await queries()).slice(firstLookup), ['my', 'my']);
    await prompt.press('Tab');
    await page.getByRole('option', {name:'@my docs/a.md',selected:true}).waitFor();
    assert.equal(await prompt.inputValue(), 'Review @"my docs/');
    assert(await prompt.evaluate(el => document.activeElement === el));
    if (process.env.RSI_WEB_REPORT) await page.screenshot({path:join(process.env.RSI_WEB_REPORT,'quoted-path-'+locale+'.png')});
    await prompt.press('Enter');
    assert.equal(await prompt.inputValue(), 'Review @"my docs/a.md" ');
    await prompt.fill('Review @cost');
    await page.getByText('@cost-$&.txt', {exact:true}).click();
    assert.equal(await prompt.inputValue(), 'Review @cost-$&.txt ');
    await prompt.fill('Review @co later');
    await prompt.evaluate(el => el.setSelectionRange(10, 10));
    await prompt.press('s');
    const paths = page.getByRole('listbox', {name:locale === 'en' ? 'Workspace paths' : '工作区路径'});
    await paths.getByRole('option', {name:'@cost-$&.txt', selected:true}).waitFor();
    await prompt.evaluate(el => el.dispatchEvent(new KeyboardEvent('keydown', {
      key:'ArrowDown', bubbles:true, cancelable:true, isComposing:true,
    })));
    assert.equal(await paths.getByRole('option', {selected:true}).textContent(), '@cost-$&.txt');
    await prompt.press('ArrowDown');
    assert.equal(await paths.getByRole('option', {selected:true}).textContent(), '@cost-$$.txt');
    await prompt.press('Tab');
    assert.equal(await prompt.inputValue(), 'Review @cost-$$.txt later');
    assert(await prompt.evaluate(el => el === document.activeElement && el.selectionStart === 'Review @cost-$$.txt'.length));
    await prompt.fill('@pending');
    await page.waitForFunction(() => typeof window.__E2E__.finishFileLookup === 'function');
    await prompt.press('Escape');
    await page.evaluate(() => window.__E2E__.finishFileLookup());
    assert(await paths.isHidden());
    await prompt.fill('');
    const send = page.getByRole('button', {name:locale === 'en' ? 'Send' : '发送', exact:true});
    const add = page.getByRole('button', {name:locale === 'en' ? 'Add files or run commands' : '添加文件或调用指令', exact:true});
    await prompt.fill('Keep draft');
    await prompt.evaluate(el => el.setSelectionRange(2, 6));
    const originalAdd = await add.boundingBox();
    await add.click();
    const fileAction = page.getByRole('option', {name:locale === 'en' ? 'Attach files /file' : '添加文件 /file'});
    await fileAction.waitFor();
    assert.equal(await add.getAttribute('aria-expanded'), 'true');
    assert.equal(await add.getAttribute('aria-controls'), await prompt.getAttribute('aria-controls'));
    assert(await prompt.evaluate(el => el === document.activeElement && el.selectionStart === 2 && el.selectionEnd === 6));
    await prompt.press('Escape');
    assert.equal(await add.getAttribute('aria-expanded'), 'false');
    await add.focus();
    await add.press('Enter');
    await page.getByRole('option', {name:locale === 'en' ? 'Set a goal /goal' : '设置目标 /goal',exact:true}).waitFor();
    assert.deepEqual(await add.boundingBox(), originalAdd);
    const checkTriggerBounds = () => page.waitForFunction(() => {
      const rect = selector => document.querySelector(selector).getBoundingClientRect();
      const menu = rect('.rsi-autocomplete');
      const card = rect('.rsi-composer');
      return menu.top >= rect('.rsi-conversation-body').top && menu.bottom <= card.top && menu.height > 44
        && Math.abs(menu.left - card.left) < 1 && Math.abs(menu.right - card.right) < 1;
    });
    await checkTriggerBounds();
    if (process.env.RSI_WEB_REPORT) await page.screenshot({path: join(process.env.RSI_WEB_REPORT, 'add-'+locale+'.png')});
    await prompt.press('ArrowDown');
    assert.equal(await fileAction.getAttribute('aria-selected'), 'false');
    await prompt.press('ArrowUp');
    const pendingPicker = page.waitForEvent('filechooser');
    await prompt.press('Enter');
    const chooser = await pendingPicker;
    assert(chooser.isMultiple());
    const pickerInput = chooser.element();
    assert(await pickerInput.evaluate(el => el.isConnected && el.hidden), 'WebKitGTK needs a mounted file input');
    await pickerInput.evaluate(el => el.dispatchEvent(new Event('cancel')));
    assert(!await pickerInput.evaluate(el => el.isConnected));
    assert.equal(await prompt.inputValue(), 'Keep draft');
    assert(await prompt.evaluate(el => el.selectionStart === 2 && el.selectionEnd === 6));
    assert(await fileAction.isHidden());
    await add.click();
    await prompt.dispatchEvent('compositionstart');
    assert(await fileAction.isHidden());
    await prompt.dispatchEvent('compositionend');
    await prompt.fill('Long draft\n'.repeat(30));
    await add.click();
    await checkTriggerBounds();
    await page.setViewportSize({width:390, height:480});
    await checkTriggerBounds();
    await prompt.press('ArrowUp');
    await page.waitForFunction(() => {
      const list = document.querySelector('.rsi-trigger-results').getBoundingClientRect();
      const option = document.querySelector('.rsi-autocomplete-item[aria-selected=true]').getBoundingClientRect();
      return option.top >= list.top - 1 && option.bottom <= list.bottom + 1;
    });
    await prompt.press('Escape');
    await page.setViewportSize({width:390, height:844});
    await prompt.fill('Review @Session');
    await page.locator('[data-trigger-kind=session]').filter({hasText:'Session B'}).click();
    const reference = page.locator('[data-session-ref-id=sess_b]');
    assert.equal(await reference.textContent(), '@Session B · ' + (locale === 'en' ? 'Reading conversation…' : '正在读取会话…'));
    assert(await send.isDisabled());
    await prompt.fill('Review @Session');
    await paths.waitFor();
    assert.equal(await page.locator('[data-trigger-kind=session]').filter({hasText:'Session B'}).count(), 0);
    await prompt.press('Escape');
    await prompt.fill('Keep editing');
    await reference.getByRole('button').click();
    assert(await page.evaluate(() => window.__E2E__.finishReference()));
    assert(await send.isEnabled());
    assert.equal(await reference.count(), 0);
    assert.equal(await prompt.inputValue(), 'Keep editing');
    await page.evaluate(() => { delete window.__E2E__.finishFileLookup; });
    await prompt.fill('@pending');
    await page.waitForFunction(() => typeof window.__E2E__.finishFileLookup === 'function');
    const focusDuringUpdate = await page.evaluate(async () => {
      const controller = window.__E2E__.controller;
      const tab = document.querySelector('.rsi-topbar .rsi-seg-btn');
      const permission = document.querySelector('[data-action=permission-options]');
      tab.focus();
      window.__E2E__.finishFileLookup();
      await new Promise(resolve => requestAnimationFrame(resolve));
      const afterSuggestions = document.activeElement === tab && permission.isConnected;
      controller.store.getSnapshot().draft.media.setState({files:[], uploading:1});
      const duringUpload = document.activeElement === tab && permission.isConnected;
      controller.store.getSnapshot().draft.media.setState({files:[], uploading:0});
      return {afterSuggestions, duringUpload};
    });
    assert.deepEqual(focusDuringUpdate, {afterSuggestions:true, duringUpload:true});
    const moreActions = page.getByRole('button', {name:locale === 'en' ? 'More conversation actions' : '更多会话操作', exact:true});
    assert.equal(await moreActions.count(), 1, 'compact conversation actions must be reachable without scrolling the toolbar');
    const compactExport = page.locator('[data-action="export-markdown"]');
    assert(await compactExport.isHidden());
    await moreActions.press('Enter');
    const firstAction = page.locator('.rsi-inspector-choices button:enabled').first();
    assert.equal(await firstAction.getAttribute("data-action"), "export-markdown");
    assert(await firstAction.evaluate(el => el === document.activeElement));
    await page.keyboard.press('Escape');
    assert(await moreActions.evaluate(el => el === document.activeElement));
    await page.evaluate(() => {
      const fixture = window.__E2E__;
      const {bridge, controller} = fixture;
      const original = controller.exportActiveSession;
      bridge.isDesktop = true;
      controller.exportActiveSession = () => new Promise(resolve => {
        fixture.declineSave = () => {
          bridge.isDesktop = false;
          controller.exportActiveSession = original;
          resolve(null);
        };
      });
    });
    await moreActions.click();
    await compactExport.click();
    await moreActions.click();
    const jsonExport = page.locator('[data-action="export-json"]');
    assert(await compactExport.isDisabled() && await jsonExport.isDisabled());
    assert(await firstAction.evaluate(el => el === document.activeElement));
    await page.evaluate(() => window.__E2E__.declineSave());
    assert(await compactExport.isEnabled() && await jsonExport.isEnabled());
    await page.keyboard.press('Escape');
    assert(await compactExport.isHidden());
    assert(await moreActions.evaluate(el => el === document.activeElement));
    const inspectorToggle = page.locator('.rsi-topbar [data-action="open-inspector"]');
    await chooseConversationAction(page, 'button[data-dock-tab="files"]');
    const closeFiles = page.locator('#rsi-inspector [data-action="close-inspector"]');
    await closeFiles.focus();
    await closeFiles.press('Enter');
    assert(await inspectorToggle.evaluate(el => el === document.activeElement));
    assert.equal(await page.locator(".rsi-inspector-choices button").count(), 0, "build choices on demand");
    const toolsButton = await moreActions.elementHandle();
    await page.locator('.rsi-topbar .rsi-seg-btn').last().click();
    assert(await page.locator('.rsi-topbar .rsi-seg-btn').last().evaluate(el => el === document.activeElement),
      'switching conversation views must retain focus on the tab');
    const viewTabs = page.getByRole('tablist', {name:locale === 'en' ? 'Conversation views' : '会话视图'});
    const heading = page.locator('main:not([hidden]) header h1');
    assert.equal(await heading.count(), 1, 'an attached conversation must identify itself with its sidebar closed');
    const rename = await page.evaluate(() => {
      const {controller} = window.__E2E__;
      const before = controller.store.getSnapshot();
      const active = before.sessions.find(row => row.sessionId === before.activeSessionId);
      const focused = document.activeElement;
      controller.store.setState(s => ({...s, sessions:s.sessions.map(row => row === active
        ? {...row, title:'<Draft> 讨论计划'} : row)}));
      const candidate = document.querySelector('main:not([hidden]) header h1');
      const result = {text:candidate.textContent, markup:candidate.querySelector("button").childElementCount,
        keptFocus:focused === document.activeElement, namedMain:candidate.closest('main').getAttribute('aria-labelledby') === candidate.id};
      controller.store.setState(s => ({...s, sessions:before.sessions}));
      return result;
    });
    assert.deepEqual(rename,{text:'<Draft> 讨论计划',markup:0,keptFocus:true,namedMain:true});
    const chat = viewTabs.getByRole('tab', {name:locale === 'en' ? 'Chat' : '对话'});
    const trajectory = viewTabs.getByRole('tab', {name:locale === 'en' ? 'Trajectory' : '轨迹'});
    for (const [from, key, to] of [[trajectory, 'ArrowRight', chat], [chat, 'ArrowLeft', trajectory],
        [trajectory, 'Home', chat], [chat, 'End', trajectory]]) {
      await from.press(key);
      assert(await to.evaluate(el => el === document.activeElement && el.tabIndex === 0
        && el.getAttribute('aria-selected') === 'true'
        && document.getElementById(el.getAttribute('aria-controls'))?.getAttribute('aria-labelledby') === el.id));
      assert.equal(await from.getAttribute('tabindex'), '-1');
    }
    await chat.click();
    assert(await toolsButton.evaluate(el => el.isConnected), 'view changes must retain the toolbar');
    await prompt.fill('');
    assert.equal(await send.isDisabled(), true);
    await prompt.fill('   ');
    assert.equal(await send.isDisabled(), true);
    await prompt.fill('draft');
    assert.equal(await send.isEnabled(), true);
    await prompt.fill('');
    const rail = page.locator('.rsi-attachments');
    await page.evaluate(() => window.__E2E__.controller.store.getSnapshot().draft.media.setState({
      files:Array.from({length:24}, (_, i) => ({id:'file-' + i, name:(i ? 'file' : 'long-'.repeat(45)) + i + '.txt', bytes:5})),
      uploading:0,
    }));
    const remove = rail.locator('.rsi-chip-remove');
    await remove.last().waitFor();
    assert(await rail.evaluate(el => el.scrollWidth > el.clientWidth && el.scrollLeft > 0 &&
      el.scrollHeight === el.clientHeight), 'new attachments stay visible in one scrolling row');
    for (const control of [prompt, send]) {
      assert(await control.evaluate(el => {
        const r = el.getBoundingClientRect();
        return el.contains(document.elementFromPoint(r.x + r.width / 2, r.y + r.height / 2));
      }), 'the prompt and Send remain reachable');
    }
    await remove.first().focus();
    assert(await rail.evaluate(el => !el.dispatchEvent(new WheelEvent('wheel',
      {deltaMode:WheelEvent.DOM_DELTA_LINE, deltaY:2, cancelable:true})) && el.scrollLeft > 0));
    await remove.last().press('Enter');
    assert(await remove.last().evaluate(el => el === document.activeElement));
    await page.evaluate(() => window.__E2E__.controller.store.getSnapshot().draft.media.setState({
      files:['notes.txt', 'alias.txt', 'alias.txt'].map(name => ({id:'attachment-ui', name, bytes:5})), uploading:0,
    }));
    assert.equal(await send.isEnabled(), true);
    const chips = page.locator('.rsi-attachments .rsi-chip');
    await chips.nth(1).getByRole('button').press('Enter');
    assert(await remove.last().evaluate(el => el === document.activeElement));
    assert.deepEqual(await chips.locator('span').allTextContents(), ['notes.txt (5 B)', 'alias.txt (5 B)']);
    await chips.last().getByRole('button').click();
    await chips.first().getByRole('button').press('Enter');
    assert(await prompt.evaluate(el => el === document.activeElement));
    assert.equal(await send.isDisabled(), true);
    // 1. R12 (at 390x844 mobile viewport!): Updating declarative transcript_card rev 1 -> 2 -> 3 throws ZERO NotFoundError!
    await page.evaluate(() => {
      const surf = window.__E2E__.streams.get('surf:sess_a');
      surf.handlers.onItem({
        session_id: 'sess_a',
        sequence: 1,
        surfaces: [
          {
            surface_id: 'mobile_card',
            revision: 1,
            slot: 'transcript_card',
            payload: {
              kind: 'declarative',
              view: { title: 'Card v1', elements: [{ kind: 'text', text: 'First' }] },
              actions: {},
            },
          },
        ],
      });
      surf.handlers.onItem({
        session_id: 'sess_a',
        sequence: 2,
        surfaces: [
          {
            surface_id: 'mobile_card',
            revision: 2,
            slot: 'transcript_card',
            payload: {
              kind: 'declarative',
              view: { title: 'Card v2', elements: [{ kind: 'text', text: 'Second' }] },
              actions: {},
            },
          },
        ],
      });
      surf.handlers.onItem({
        session_id: 'sess_a',
        sequence: 3,
        surfaces: [
          {
            surface_id: 'mobile_card',
            revision: 3,
            slot: 'transcript_card',
            payload: {
              kind: 'declarative',
              view: { title: 'Card v3', elements: [{ kind: 'text', text: 'Third' }] },
              actions: {},
            },
          },
        ],
      });
    });

    assert.deepEqual(pageErrors, [], 'updating transcript_card revisions in real Chromium must throw zero DOM errors');
    assert.equal(
      await page.locator('[data-surface-id="mobile_card"]').getAttribute('data-surface-revision'),
      '3',
    );

    const appearance = await page.evaluate(async () => {
      const prefs = window.__E2E__.controller.preferences;
      const previous = prefs.store.getSnapshot().appearance.theme;
      const card = document.querySelector('[data-surface-id="mobile_card"]');
      const control = card.querySelector('[data-action="graduate-surface"]');
      control.focus();
      let payloadEncodes = 0;
      const stringify = JSON.stringify;
      JSON.stringify = function (value, ...args) {
        if (value?.kind === 'declarative' && value.view?.title === 'Card v3') payloadEncodes++;
        return stringify.call(this, value, ...args);
      };
      try {
        await prefs.setTheme(document.documentElement.dataset.theme === 'dark' ? 'light' : 'dark');
        return { retained: card.isConnected, focused: document.activeElement === control, payloadEncodes };
      } finally {
        JSON.stringify = stringify;
        await prefs.setTheme(previous);
      }
    });
    assert.deepEqual(appearance, { retained: true, focused: true, payloadEncodes: 0 });

    // Switch to desktop viewport 1440x900 for multi-pane checks
    await page.setViewportSize({ width: 1440, height: 900 });
    await page.evaluate(() => window.__E2E__.app.dock.syncViewportWidth(1440));

    // 2. R4 + R5: Save to .rsi/plugins/ sends expected_revision=3 & overwrite=false, shows inline Replace confirmation on collision!
    const saveSurface = page.locator('[data-surface-id="mobile_card"] button[data-action="graduate-surface"]');
    const saveStatus = page.locator('[data-surface-id="mobile_card"] .rsi-surface-save-result');
    const cancelSave = page.locator('[data-action="cancel-replace-surface"]');
    await saveSurface.press('Enter');
    const confirmBtn = page.locator('[data-surface-id="mobile_card"] button[data-action="confirm-replace-surface"]');
    await confirmBtn.waitFor({ state: 'visible' });
    assert(await cancelSave.evaluate(el => el === document.activeElement));
    assert((await saveStatus.innerText()).includes('.rsi/plugins/mobile_card'));
    assert.equal(await page.locator('html').getAttribute('lang'), locale);
    assert.equal(await confirmBtn.getAttribute('aria-label'), `${locale === 'en' ? 'Replace' : '覆盖'} .rsi/plugins/mobile_card`);

    const firstGradRpc = await page.evaluate(() =>
      window.__E2E__.rpcLog.findLast(c => c.path.includes('workspace-plugins/graduate/1')),
    );
    assert.equal(firstGradRpc.req.expected_revision, 3);
    assert.equal(firstGradRpc.req.overwrite, false);

    const oldReplace = await confirmBtn.elementHandle();
    await cancelSave.press('Enter');
    assert(await saveSurface.evaluate(el => el === document.activeElement));
    assert.equal(await saveStatus.textContent(), '');
    await oldReplace.evaluate(el => el.click());
    await oldReplace.dispose();
    const saveCount = () => page.evaluate(() => window.__E2E__.rpcLog.filter(c => c.path.includes('workspace-plugins/graduate/')).length);
    assert.equal(await saveCount(), 1);
    await page.evaluate(() => { window.__E2E__.holdSave = Promise.withResolvers(); });
    await saveSurface.press('Enter');
    await saveSurface.press('Space');
    assert.equal(await saveCount(), 2);
    const closeSurface = page.locator('[data-surface-id="mobile_card"] [data-action="close-surface"]');
    await closeSurface.focus();
    await page.evaluate(() => {
      window.__E2E__.holdSave.resolve();
      delete window.__E2E__.holdSave;
    });
    await confirmBtn.waitFor({state:'visible'});
    assert(await closeSurface.evaluate(el => el === document.activeElement));
    await confirmBtn.press('Enter');
    await saveSurface.waitFor({state:'visible'});
    assert(await saveSurface.evaluate(el => el === document.activeElement));
    assert.equal(await saveStatus.textContent(), (locale === 'en' ? 'Saved to ' : '已保存到 ') + '.rsi/plugins/mobile_card');
    assert.equal(await saveCount(), 3);
    const secondGradRpc = await page.evaluate(() =>
      window.__E2E__.rpcLog.findLast(c => c.path.includes('workspace-plugins/graduate/1')),
    );
    assert.equal(secondGradRpc.req.expected_revision, 3);
    assert.equal(secondGradRpc.req.overwrite, true);

    await checkServiceExtensions(page, locale);

    // 3. R13: Right-dock plugin preserves exact DOM node, typed value, selection cursor, and focus across unrelated dock state updates!
    await chooseConversationAction(page, 'button[data-dock-tab="plugin:ext.notes:scratchpad"]');
    const dockInput = page.locator('#rsi-e2e-dock-input');
    await dockInput.waitFor({ state: 'visible' });
    await dockInput.focus();
    await dockInput.fill('keep-focus-text');
    await page.evaluate(() => {
      const inp = document.getElementById('rsi-e2e-dock-input');
      inp.setSelectionRange(4, 4);
      window.__savedDockInput = inp;
      window.__E2E__.controller.store.setState(s => ({
        ...s,
        reviewFiles: [...s.reviewFiles],
        terminalTabs: [...s.terminalTabs],
      }));
    });
    const dockPreserved = await page.evaluate(() => {
      const inp = document.getElementById('rsi-e2e-dock-input');
      return {
        sameNode: inp === window.__savedDockInput,
        activeSame: document.activeElement === inp,
        value: inp?.value,
        selStart: inp?.selectionStart,
        stats: window.__E2E__.getDockStats(),
      };
    });
    assert.equal(dockPreserved.sameNode, true, 'right-dock plugin input must keep exact DOM node');
    assert.equal(dockPreserved.activeSame, true, 'right-dock plugin input must keep document.activeElement');
    assert.equal(dockPreserved.value, 'keep-focus-text');
    assert.equal(dockPreserved.selStart, 4);
    assert.equal(dockPreserved.stats.dockMountCount, 1);
    assert.equal(dockPreserved.stats.dockDisposeCount, 0);

    await page.evaluate(() => {
      const registrar = window.__E2E__.app.slots.forGeneration('notes@composer', 'notes');
      let removePeer;
      const removeEditor = registrar.register({
        id: 'draft', slot: 'conversation.composer.toolbar', order: 5,
        render(container) {
          const field = document.createElement('input');
          field.setAttribute('aria-label', 'Plugin draft');
          container.append(field);
          if (!removePeer) {
            removePeer = registrar.register({id:'peer', slot:'conversation.composer.toolbar', order:6, render() {}});
          }
        },
      });
      window.__E2E__.changePeers = () => {
        const removeTab = registrar.register({id:'detail', slot:'sidebar.right.tab', order:1, render() {}});
        const removePeer = registrar.register({id:'before', slot:'conversation.composer.toolbar', order:1, render() {}});
        removeTab();
        removePeer();
      };
      window.__E2E__.removeEditor = () => { removePeer(); removeEditor(); };
    });
    const pluginDraft = page.getByRole('textbox', {name:'Plugin draft'});
    await pluginDraft.fill('retain while peers change');
    const retainedDraft = await pluginDraft.elementHandle();
    await page.evaluate(() => window.__E2E__.changePeers());
    assert(await retainedDraft.evaluate(el => el.isConnected && el === document.activeElement && el.value === 'retain while peers change'),
      'plugin activity must preserve the focused composer field and its draft');
    if (process.env.RSI_WEB_REPORT) {
      await page.screenshot({path:join(process.env.RSI_WEB_REPORT, `composer-plugin-draft-${locale}.png`)});
    }
    await page.evaluate(() => window.__E2E__.removeEditor());

    const replacementTitle = locale === 'en' ? 'Review notes' : '审阅笔记';
    await page.evaluate(title => {
      window.__E2E__.removeReplacement = window.__E2E__.app.slots.forGeneration('ext.notes@1', 'ext.notes').register({
        id: 'scratchpad', slot: 'sidebar.right.tab', order: 5, title,
        render(container) {
          const input = document.createElement('textarea');
          input.setAttribute('aria-label', title);
          container.append(input);
        },
      });
    }, replacementTitle);
    const replacement = page.getByRole('textbox', {name:replacementTitle});
    await replacement.fill(locale === 'en' ? 'Keep the new draft' : '保留新草稿');
    await page.evaluate(() => window.__E2E__.removeInitialScratchpad());
    assert(await replacement.evaluate(el => el === document.activeElement && el.value.length > 0));
    if (process.env.RSI_WEB_REPORT) {
      await page.screenshot({path:join(process.env.RSI_WEB_REPORT, `replacement-scratchpad-${locale}.png`)});
    }

    await page.evaluate(() => {
      window.__E2E__.removeNextGeneration = window.__E2E__.app.slots.forGeneration('ext.notes@2', 'ext.notes').register({
        id: 'scratchpad', slot: 'sidebar.right.tab', order: 10, title: 'Next notes',
        render(container) { container.textContent = 'Next notes body'; },
      });
    });
    const panelTitle = page.locator('#rsi-inspector .rsi-dock-header [aria-selected=true]');
    assert.equal(await panelTitle.textContent(), replacementTitle);
    assert.equal(await replacement.inputValue(), locale === 'en' ? 'Keep the new draft' : '保留新草稿');
    await page.evaluate(() => window.__E2E__.removeReplacement());
    await page.getByText('Next notes body', {exact:true}).waitFor();
    assert.equal(await panelTitle.textContent(), 'Next notes');
    await page.evaluate(() => window.__E2E__.removeNextGeneration());

    const jobStreamCounts = await page.evaluate(() => {
      const {controller, streams} = window.__E2E__;
      const count = () => [...streams.values()].filter(s => s.path.endsWith('/session/surface-observe/8/stream')).map(s => s.req.input.sources);
      const previous = controller.store.getSnapshot();
      controller.store.setState(s => ({...s,activeSummary:{...s.activeSummary,draftKind:'local'}}));
      const draft = count();
      controller.store.setState(() => previous);
      const published = count();
      controller.store.setState(s => ({...s,connected:false}));
      const offline = count();
      controller.store.setState(() => previous);
      return [draft, published, offline, count()];
    });
    assert.deepEqual(jobStreamCounts, [[8],[40],[],[40]]);
    const sendPlan = (enabled, cursor = {kind:'durable',control_seq:12,fact_seq:99}) =>
      page.evaluate(({enabled,cursor}) => {
        const stream = [...window.__E2E__.streams.values()].find(s => s.path.endsWith('/session/surface-observe/8/stream'));
        stream.handlers.onItem({target:stream.req.target,source:'projections',body:{cursor,entries:[
          {producer:'rsi.plan-policy.view',content:{kind:'value',value:{enabled}}}]}});
      }, {enabled,cursor});
    const planOutlet = page.locator('[data-slot="conversation.input.plan"]');
    const leavePlan = planOutlet.getByRole('button', {name: locale === 'en' ? 'Leave plan mode' : '退出计划模式'});
    assert(await planOutlet.isHidden());
    await sendPlan(true);
    await leavePlan.waitFor();
    await page.evaluate(() => {
      window.__E2E__.removePlan = window.__E2E__.app.slots.forGeneration('mode@1','mode').register({
        id:'plan',slot:'conversation.input.plan',order:0,render(el) { el.textContent = 'Custom plan'; },
      });
    });
    await planOutlet.getByText('Custom plan').waitFor();
    await page.evaluate(() => window.__E2E__.removePlan());
    await leavePlan.focus();
    if (process.env.RSI_WEB_REPORT) await page.screenshot({path:join(process.env.RSI_WEB_REPORT, 'plan-'+locale+'.png')});
    await leavePlan.press('Enter');
    assert.equal(await leavePlan.getAttribute('aria-disabled'), 'true');
    const invocation = await page.evaluate(() => window.__E2E__.rpcLog.findLast(c => c.path.includes('/execute-command/')).req);
    assert.equal(invocation.target, 'sess_a');
    assert.deepEqual(invocation.input, {command:'rsi.plan-policy.command', request_id:invocation.input.request_id,
      expected_revision:{kind:'durable',control_seq:12},arguments:'off'});
    await sendPlan(false);
    assert(await planOutlet.isHidden());
    assert(await prompt.evaluate(el => el === document.activeElement));
    assert.equal(await page.evaluate(() => window.__E2E__.rpcLog.filter(c => c.path.endsWith('/session/is-host-owner/1/read')).length), 0);
    const setConnected = connected => page.evaluate(value => {
      const {mux} = window.__E2E__.controller;
      mux.connected = value;
      mux.status(value);
    }, connected);
    await setConnected(false);
    await page.evaluate(() => { window.__E2E__.owner = false; });
    await setConnected(true);
    await sendPlan(true);
    await planOutlet.getByText(locale === 'en' ? 'Plan mode' : '计划模式', {exact:true}).filter({visible:true}).waitFor();
    assert(await leavePlan.isHidden());
    await setConnected(false);
    await page.evaluate(() => { window.__E2E__.owner = true; });
    await setConnected(true);

    await prompt.fill('/plan');
    await page.getByRole('option', {name:/\/plan\b/}).click();
    const cmdPill = page.locator('[data-command-pill="plan"]');
    await cmdPill.waitFor();
    await prompt.fill('Keep this command');
    await page.evaluate(() => { window.__E2E__.rejectCommand = true; });
    const sendCommand = page.locator('[data-action="send-prompt"]');
    await sendCommand.click();
    await page.getByText('The command revision changed', {exact:true}).waitFor();
    assert.equal(await prompt.inputValue(), 'Keep this command');
    assert(await cmdPill.isVisible());
    await page.evaluate(() => { window.__E2E__.rejectCommand = false; window.__E2E__.controller.clearError(); });
    await sendCommand.click();
    await cmdPill.waitFor({state:'hidden'});
    assert.equal(await prompt.inputValue(), '');
    assert.equal(await page.evaluate(() => window.__E2E__.rpcLog.findLast(c => c.path.includes('/execute-command/')).req.input.command), 'rsi.plan-policy.command');
    const goalRegion = page.getByRole('region', {name:locale === 'en' ? 'Goal' : '目标',exact:true});
    const goalOpen = async (value, control_seq) => page.evaluate(({value,control_seq}) => {
      const stream = [...window.__E2E__.streams.values()].find(s => s.path.endsWith('/session/surface-observe/8/stream'));
      stream.handlers.onItem({target:stream.req.target,source:'projections',body:{
        cursor:{kind:'durable',control_seq,fact_seq:99}, entries:[{producer:'rsi.goal.view',content:{kind:'value',value:{goal:value}}}]}});
    }, {value,control_seq});
    const goalStreams = () => page.evaluate(() => [...window.__E2E__.streams.values()].filter(s => s.path.includes('/goal-observe/')).length);
    assert.equal(await goalStreams(),0);
    await prompt.fill('/goal');
    await page.getByRole('option',{name:/\/goal\b/}).click();
    const goalInput = goalRegion.getByRole('textbox');
    const goalBox = await goalRegion.boundingBox();
    const composeBox = await page.locator('.rsi-composer').boundingBox();
    assert.deepEqual([goalBox.x,goalBox.width], [composeBox.x,composeBox.width]);
    assert(await goalInput.evaluate(el => el === document.activeElement));
    await goalInput.fill('Prepare the report');
    await goalInput.press('Enter');
    const lastGoal = () => page.evaluate(() => window.__E2E__.rpcLog.findLast(c => c.path.includes('/goal-control/')).req);
    const created = await lastGoal();
    assert.equal(created.target,'sess_a');
    assert.deepEqual(created.input.action,{action:'create',id:created.input.action.id,objective:'Prepare the report',constraints:''});
    const baseGoal = {id:created.input.action.id, objective:'Prepare the report',phase:'active',reason:null,
      max_rounds:3,allocated_rounds:1,reservation:null};
    await goalOpen(baseGoal,13);
    const bubble = goalRegion.locator('.rsi-goal-command');
    assert.equal(await bubble.locator('code').textContent(), '/goal');
    assert.equal(await bubble.textContent(), '/goal Prepare the report');
    assert.equal(await bubble.locator('button').count(), 0);
    assert.equal(await goalStreams(),1);
    const liveGoal = armed => page.evaluate(value => [...window.__E2E__.streams.values()].find(s => s.path.includes('/goal-observe/'))
      .handlers.onItem({target:'sess_a',body:{available:true,armed:value,stage:value?'running':'disarmed'}}),armed);
    await liveGoal(false);
    await goalRegion.getByText(locale === 'en' ? 'Awaiting resume' : '等待恢复').waitFor();
    await goalRegion.getByRole('button',{name:locale === 'en'?'Resume':'恢复',exact:true}).click();
    assert.deepEqual((await lastGoal()).input.action,{action:'resume',id:baseGoal.id});
    await liveGoal(true);
    await goalRegion.getByRole('button',{name:locale === 'en'?'Pause':'暂停',exact:true}).click();
    assert.deepEqual((await lastGoal()).input.action,{action:'pause',id:baseGoal.id});
    await goalOpen({...baseGoal,phase:'paused'},14);
    const editGoal = goalRegion.getByRole('button',{name:locale === 'en'?'Edit goal':'编辑目标'});
    await editGoal.click();
    await goalInput.fill('Edited report');
    const goalLimit = goalRegion.getByRole('spinbutton');
    await goalLimit.fill('0');
    assert(await goalRegion.getByRole('button',{name:locale === 'en'?'Save goal':'保存目标'}).isDisabled());
    await goalLimit.fill('6');
    await goalOpen({...baseGoal,phase:'paused',objective:'Changed elsewhere'},15);
    assert.equal(await goalInput.inputValue(),'Edited report');
    await page.evaluate(() => {window.__E2E__.unknownGoal=true;});
    await goalLimit.press('Enter');
    await goalRegion.getByText('Goal receipt unavailable').waitFor();
    const editedGoal = await lastGoal();
    assert.deepEqual(editedGoal.input.expected_revision,{kind:'durable',control_seq:14});
    assert.deepEqual(editedGoal.input.action,{action:'edit',id:baseGoal.id,objective:'Edited report',max_rounds:6});
    await page.evaluate(() => {window.__E2E__.unknownGoal=false;});
    await goalRegion.getByRole('button',{name:locale === 'en'?'Retry request':'重试请求'}).click();
    assert.deepEqual(await lastGoal(),editedGoal);
    await goalOpen({...baseGoal,phase:'blocked',reason:'Needs confirmation',objective:'Edited report'},16);
    await goalRegion.getByText('Needs confirmation',{exact:true}).waitFor();
    if(process.env.RSI_WEB_REPORT) await page.screenshot({path:join(process.env.RSI_WEB_REPORT,'goal-'+locale+'.png')});
    await editGoal.click();
    await goalInput.fill('Old edit');
    await goalOpen({...baseGoal,id:'replacement',objective:'Replacement'},17);
    assert(await goalInput.isHidden());
    await goalRegion.getByText('Replacement',{exact:true}).waitFor();
    await goalRegion.getByRole('button',{name:locale === 'en'?'Clear goal':'清除目标'}).click();
    assert.deepEqual((await lastGoal()).input.action,{action:'clear',id:'replacement'});
    await goalOpen(null,18);
    assert(await goalRegion.isHidden());
    assert.equal(await goalStreams(),0);
    const emitJobs = rows => page.evaluate(items => {
      const stream = [...window.__E2E__.streams.values()].find(s => s.path.endsWith('/session/surface-observe/8/stream'));
      if (stream.req.input.sources !== 40) throw new Error('Expected a shared projection and job subscription');
      stream.handlers.onItem({target:stream.req.target,source:'background_jobs',body:items});
    }, rows);
    const runningJob = {id:'job-progress',origin:'effect-1',name:'Preparing the report',status:'running',started_ms:100,finished_ms:null,output_retained:false};
    const badge = page.locator('[data-action="open-session-jobs"]');
    const heightBeforeJob = (await page.locator(".rsi-topbar").boundingBox()).height;
    await emitJobs([runningJob]);
    assert.equal(await badge.textContent(), locale === 'en' ? 'Jobs (1)' : '后台任务（1）');
    assert.equal((await page.locator(".rsi-topbar").boundingBox()).height, heightBeforeJob);
    await badge.focus();
    await badge.press('Enter');
    assert.equal(await page.locator('[data-section="background-jobs"]').evaluate(el => el === document.activeElement), true);
    assert.equal(await page.evaluate(() => [...window.__E2E__.streams.values()].filter(s =>
      s.path.endsWith('/session/surface-observe/8/stream') && s.req.input.sources === 40).length), 1);
    assert.equal(await page.evaluate(() => [...window.__E2E__.streams.values()].filter(s => s.path.includes('/scheduled-tasks-observe/')).length), 0);
    const jobs = page.locator('[data-section="background-jobs"]');
    await emitJobs([]);
    assert.equal(await jobs.isHidden(), true);
    assert.equal(await badge.isHidden(), true);
    const savedJob = {id:'job-saved',origin:'effect-2',name:'Saved notes',status:'completed',started_ms:20,finished_ms:70,output_retained:false};
    await emitJobs([savedJob, runningJob]);
    await jobs.getByText('Preparing the report').waitFor();
    const peek = jobs.getByRole('button', {name:/^Preparing the report/});
    const countOutputs = () => page.evaluate(() => [...window.__E2E__.streams.values()].filter(s => s.path.includes('background-job-output')).length);
    assert.equal(await countOutputs(), 0);
    await peek.focus();
    await peek.press('Enter');
    assert.equal(await countOutputs(), 1);
    await page.evaluate(() => {
      const stream = [...window.__E2E__.streams.values()].find(s => s.path.includes('background-job-output'));
      if (stream.req.input.id !== 'job-progress' || stream.req.input.origin !== 'effect-1') throw new Error('job identity differs');
      stream.handlers.onItem({target:stream.req.target, body:{status:'running',
        stdout:{base64:btoa('ready'),truncated:true},stderr:{base64:btoa('warning'),truncated:false}}});
    });
    assert.equal(await jobs.locator('pre').textContent(), 'ready\nwarning');
    await jobs.getByText(locale === 'en' ? 'Earlier output omitted' : '已省略较早的输出').waitFor();
    assert.equal(await jobs.getByText('Saved notes').isHidden(), true);
    await jobs.locator('summary').click();
    await jobs.getByText('Saved notes').waitFor();
    assert.equal(await jobs.getByRole('button', {name:/Saved notes/}).count(), 0);
    const stopJob = jobs.getByRole('button', {name:locale === 'en' ? 'Stop Preparing the report' : '停止Preparing the report'});
    await stopJob.focus();
    await stopJob.press('Enter');
    assert.equal(await stopJob.isDisabled(), false);
    assert.equal(await stopJob.getAttribute('data-armed'), '');
    await stopJob.press('Escape');
    assert.equal(await stopJob.getAttribute('data-armed'), null);
    await stopJob.press('Enter');
    await peek.focus();
    assert.equal(await stopJob.getAttribute('data-armed'), null);
    await stopJob.press('Enter');
    await stopJob.press('Enter');
    assert.equal(await stopJob.isDisabled(), true);
    assert.deepEqual(await page.evaluate(() => window.__E2E__.rpcLog.filter(({path}) =>
      path.endsWith('/session/stop-background-job/1/mutation')).map(({req}) => req)), [
      {target:'sess_a',input:{id:'job-progress',origin:'effect-1'}},
    ]);
    await emitJobs([{...runningJob,status:'stopping'},savedJob]);
    assert.equal(await stopJob.count(), 0);
    await jobs.getByText(locale === 'en' ? 'Stopping' : '正在停止', {exact:true}).waitFor();
    assert.equal(await jobs.getByText('Saved notes').isVisible(), true);
    assert.equal(await peek.getAttribute('aria-expanded'), 'true');
    assert.equal(await jobs.locator('pre').textContent(), 'ready\nwarning');
    await peek.click();
    assert.equal(await countOutputs(), 0);
    await emitJobs(Array.from({length:7}, (_, i) => ({...runningJob, id:'job-'+i, name:'Job '+i, started_ms:i+1})));
    assert.equal(await jobs.getByRole('listitem').count(), 5);
    await jobs.getByRole('button', {name:locale === 'en' ? 'Show 2 more' : '再显示 2 项'}).click();
    assert.equal(await jobs.getByRole('listitem').count(), 7);
    await jobs.getByRole('button', {name:/^Job 0/}).click();
    assert.equal(await countOutputs(), 1);
    await jobs.getByRole('button', {name:locale === 'en' ? 'Show less' : '收起'}).click();
    assert.equal(await jobs.getByRole('listitem').count(), 5);
    assert.equal(await countOutputs(), 0);
    await page.evaluate(() => [...window.__E2E__.streams.values()].find(s =>
      s.path.endsWith('/session/surface-observe/8/stream')).handlers.onError(new Error('Job service interrupted')));
    await jobs.getByText('Job service interrupted').waitFor();
    await jobs.getByRole('button', {name:locale === 'en' ? 'Retry' : '重试'}).click();
    await emitJobs([savedJob]);
    await jobs.getByText('Saved notes').waitFor();

    await page.evaluate(() => {
      window.__E2E__.reviewPending = true;
      window.__E2E__.reviewSummary = {turn:"changed"};
    });
    await chooseConversationAction(page, 'button[data-dock-tab="review"]');
    const refreshReview = page.locator('[data-review-control="refresh"]');
    await refreshReview.waitFor();
    await refreshReview.focus();
    await page.evaluate(() => {
      window.__E2E__.reviewPending = false;
      const stream = [...window.__E2E__.streams.values()].find(s => s.path.endsWith('/session/observe/10/stream'));
      stream.handlers.onItem({target:stream.req.target,body:{kind:"control",durable_control_seq:13,
        record:{type:"domain_state_committed",commit:{source:{type:"workspace_changes_recorded",turn_id:"changed"}}}}});
    });
    const readyFile = page.locator('[data-review-control="file"]');
    await readyFile.waitFor();
    assert.ok(await readyFile.evaluate(el => el === document.activeElement));
    const compare = async summary => page.evaluate(async value => {
      // A settled capture is immutable. A different outcome comes from a new capture.
      window.__E2E__.reviewSummary = {id:"interval-"+window.__E2E__.rpcLog.length, ...value};
      const start = window.__E2E__.rpcLog.length;
      await window.__E2E__.controller.loadDiffReview();
      return window.__E2E__.rpcLog.slice(start).filter(call => call.path.includes('/workspace_review/')).map(call => call.req.operation);
    }, summary);
    const reviewRequests = () => page.evaluate(() => window.__E2E__.rpcLog.filter(call =>
      call.path.includes('/workspace_review/')).length);
    const reopened = await page.evaluate(async () => {
      const {controller,rpcLog} = window.__E2E__;
      const start = rpcLog.length;
      const hunks = controller.store.getSnapshot().reviewHunks;
      await controller.loadDiffReview();
      return {operations:rpcLog.slice(start).filter(call => call.path.includes('/workspace_review/'))
        .map(call => call.req.operation), same:hunks === controller.store.getSnapshot().reviewHunks};
    });
    assert.deepEqual(reopened, {operations:["latest"],same:true});
    const beforeMount = await reviewRequests();
    await page.locator('[data-dock-strip-tab="review"]').press("Enter");
    assert.equal(await reviewRequests(), beforeMount, "reactivating Review keeps the existing page");
    const beforeTail = await page.evaluate(() => {
      const {store} = window.__E2E__.controller;
      const previous = store.getSnapshot().entries;
      store.setState(s => ({...s, entries:[
        {id:"turn-work-user", role:"user", turnId:"previous-work", text:"Read the report"},
        {id:"turn-work-tool", role:"tool", turnId:"previous-work", toolName:"read", text:"read"},
        {id:"turn-work-final", role:"assistant", turnId:"previous-work", text:"Done"},
        {id:"newer-user", role:"user", turnId:"newer", text:"Next"},
      ]}));
      return previous;
    });
    const changedFiles = page.getByRole('button', {name:locale === 'en' ? 'Compare workspace for turn 1' : '比较第 1 轮的工作区变更'});
    await changedFiles.focus();
    assert.equal(await changedFiles.textContent(), '');
    assert.equal(await changedFiles.getAttribute('title'), await changedFiles.getAttribute('aria-label'));
    assert.equal(await changedFiles.evaluate(node => node.closest('.rsi-entry')?.dataset.entryId), 'turn-work-final');
    assert.equal(await reviewRequests(), beforeMount, 'rendering and focusing a tool turn performs no review reads');
    if (process.env.RSI_WEB_REPORT) await page.screenshot({path:join(process.env.RSI_WEB_REPORT, `turn-changes-${locale}.png`)});
    await changedFiles.press('Enter');
    await page.getByText(locale === 'en' ? 'No text changes in the compared files.' : '已比较的文件没有文本变更。').waitFor();
    assert.equal(await changedFiles.textContent(), locale === 'en' ? 'No text changes' : '没有文本变更');
    assert.equal(await reviewRequests(), beforeMount + 1);
    assert.equal(await page.evaluate(() => window.__E2E__.rpcLog.findLast(call => call.req?.operation === 'latest').req.turn), 'previous-work');
    const showTurn = async summary => page.evaluate(async value => {
      window.__E2E__.turnSummary = value;
      await window.__E2E__.controller.loadDiffReview({kind:"refresh"});
    }, summary);
    await showTurn({phase:'partial',omissions:[{kind:"non_git",count:1}]});
    assert.equal(await changedFiles.textContent(), locale === 'en' ? 'Incomplete comparison.' : '比较不完整。');
    await showTurn({changed_files:3,added_lines:14,removed_lines:6});
    assert.equal(await changedFiles.locator('.rsi-turn-totals').textContent(), '+14−6');
    assert.equal(await changedFiles.getAttribute('aria-description'), locale === 'en'
      ? '3 changed files. 14 lines added, 6 removed' : '3 个变更文件，新增 14 行，删除 6 行');
    if (process.env.RSI_WEB_REPORT) await page.screenshot({path:join(process.env.RSI_WEB_REPORT, `turn-summary-${locale}.png`)});
    // Change the comparison while the original reply is outside the virtual window.
    const replyScroll = page.locator('.rsi-transcript:visible').first();
    await page.evaluate(() => {
      const {store} = window.__E2E__.controller;
      store.setState(s => ({...s, entries:s.entries.concat(Array.from({length:180}, (_, i) => ({
        id:'later-'+i, role:'user', turnId:'later-'+i, text:'Another question',
      })))}));
    });
    await replyScroll.evaluate(node => node.scrollTop = node.scrollHeight);
    await changedFiles.waitFor({state:'detached'});
    await showTurn({changed_files:2,added_lines:7,removed_lines:3});
    const afterRefresh = await reviewRequests();
    await replyScroll.evaluate(node => node.scrollTop = 0);
    await changedFiles.waitFor();
    assert.equal(await changedFiles.locator('.rsi-turn-totals').textContent(), '+7−3');
    assert.equal(await reviewRequests(), afterRefresh, 'scrolling back uses the refreshed comparison');
    await page.evaluate(() => { window.__E2E__.failReview = true; });
    await showTurn({changed_files:1,added_lines:1,removed_lines:1});
    assert.equal(await changedFiles.locator('.rsi-turn-totals').count(), 0);
    assert.equal(await page.locator('.rsi-diff-add').count(), 0);
    await page.evaluate(() => { window.__E2E__.failReview = false; });
    await refreshReview.click();
    await page.locator('.rsi-diff-add').filter({hasText:'+++ one.txt'}).waitFor();
    assert.match(await changedFiles.textContent(), /one\.txt\+1−1/);
    assert.equal(await page.evaluate(() => window.__E2E__.rpcLog.findLast(call => call.req?.operation === 'latest').req.turn), 'previous-work');
    await page.getByRole('button', {name:locale === 'en' ? 'Show latest comparison' : '查看最新比较'}).click();
    await page.locator('.rsi-diff-add').filter({hasText:'+++ one.txt'}).waitFor();
    await page.evaluate(entries => window.__E2E__.controller.store.setState(s => ({...s, entries})), beforeTail);
    assert.deepEqual(await compare({changed_files:0}), ['latest']);
    await page.getByText(locale === 'en' ? 'No text changes in the compared files.' : '已比较的文件没有文本变更。').waitFor();
    assert.deepEqual(await compare({phase:'partial',changed_files:0,omissions:[{kind:'non_git',count:1}]}), ['latest']);
    await page.getByText(locale === 'en' ? 'Incomplete comparison. Workspace is outside a Git repository.' : '比较不完整。工作区不在 Git 仓库中。').waitFor();
    if (process.env.RSI_WEB_REPORT) await page.screenshot({path:join(process.env.RSI_WEB_REPORT, `review-non-git-${locale}.png`)});
    await compare({phase:'partial',omissions:[{kind:'binary',count:2}]});
    await page.getByText(locale === 'en' ? 'Incomplete comparison. Binary files excluded (2).' : '比较不完整。已排除二进制文件（2）。').waitFor();
    await page.locator('.rsi-diff-add').filter({hasText:"+++ one.txt"}).waitFor();
    await chooseConversationAction(page, 'button[data-dock-tab="tasks"]');
    const splitButton = page.locator('[data-dock-action="split"]');
    const fullscreen = page.locator('[data-dock-action="fullscreen"]');
    const needsWidth = await page.locator('#rsi-inspector').evaluate(el => el.clientWidth < 560);
    assert.equal(await splitButton.isVisible(),!needsWidth);
    if (needsWidth) await fullscreen.click();
    const primary = await page.locator('#rsi-inspector .rsi-dock-body').elementHandle();
    await splitButton.click();
    const secondary = page.locator('.rsi-dock-secondary');
    await secondary.getByText(locale === 'en' ? 'Incomplete comparison. Binary files excluded (2).' : '比较不完整。已排除二进制文件（2）。').waitFor();
    const original = await page.evaluateHandle(() => [
      document.querySelector('#rsi-inspector .rsi-dock-body'),
      document.querySelector('.rsi-dock-secondary'),
      document.querySelector('.rsi-dock-split-divider'),
      document.querySelector('[data-action="conversation-actions"]'),
    ]);
    const splitHandle = page.locator(".rsi-dock-split-divider");
    const box = await splitHandle.boundingBox();
    const x = box.x + box.width / 2;
    const y = box.y + box.height / 2;
    const requestsBeforeDrag = await reviewRequests();
    await page.mouse.move(x, y);
    await page.mouse.down();
    await page.mouse.move(x + 48, y, {steps:8});
    await page.mouse.up();
    assert.deepEqual(await original.evaluate(nodes => nodes.map(node => node.isConnected)), [true,true,true,true]);
    assert(await primary.evaluate(el => el.isConnected));
    assert(Math.abs((await splitHandle.boundingBox()).x - box.x - 48) <= 1);
    assert.equal(await splitHandle.getAttribute('aria-label'), locale === 'en' ? 'Resize split panes' : '调整分栏宽度');
    for (const [key, value] of [['Home',20], ['ArrowRight',25], ['End',80], ['ArrowLeft',75]]) {
      await splitHandle.press(key);
      assert.equal(await splitHandle.getAttribute("aria-valuenow"), String(value));
      assert(await splitHandle.evaluate(el => el === document.activeElement));
    }
    assert.equal(await reviewRequests(), requestsBeforeDrag);
    await original.dispose();
    await compare({changed_files:0});
    await secondary.getByText(locale === 'en' ? 'No text changes in the compared files.' : '已比较的文件没有文本变更。').waitFor();
    await splitButton.click();
    assert(await primary.evaluate(el => el.isConnected));
    await primary.dispose();
    if (needsWidth) await fullscreen.click();
    await chooseConversationAction(page, 'button[data-dock-tab="review"]');
    await page.evaluate(() => { window.__E2E__.reviewExpired = true; });
    await compare({});
    await page.getByText(locale === 'en' ? 'This comparison has expired. Refresh to inspect the latest capture.' : '此次比较已过期，请刷新查看最新记录。').waitFor();
    await page.evaluate(() => { window.__E2E__.reviewExpired = false; });
    await refreshReview.click();
    const reviewFile = page.getByRole('combobox', {name: locale === 'en' ? 'Changed file' : '变更文件'});
    await reviewFile.waitFor();
    assert(await reviewFile.evaluate(el=>el===document.activeElement));
    await reviewFile.selectOption("two.txt");
    await page.locator('.rsi-diff-add').filter({hasText:"+++ two.txt"}).waitFor();
    await page.locator('[data-review-control="next"]').click();
    await page.locator('.rsi-diff-add').filter({hasText:"+++ three.txt"}).waitFor();
    assert(await reviewFile.evaluate(el=>el===document.activeElement));
    assert.deepEqual(await reviewFile.locator("option").allTextContents(),["three.txt (+1 -1)"]);
    if (process.env.RSI_WEB_REPORT) {
      await page.screenshot({path:join(process.env.RSI_WEB_REPORT, `review-page-${locale}.png`)});
    }
    await page.locator('[data-review-control="previous"]').click();
    await page.locator('.rsi-diff-add').filter({hasText:"+++ one.txt"}).waitFor();
    assert.equal(await reviewFile.locator("option").count(),2);

    await page.evaluate(() => {
      window.__E2E__.reviewSummary = {id:"large-patch"};
      window.__E2E__.largeReview = {counts:{added:10000,removed:0},text:"@@ -0,0 +1,10000 @@\n" +
        Array.from({length:10000}, (_, i) => "+line " + (i + 1) + "\n").join("")};
    });
    await page.evaluate(() => window.__E2E__.controller.loadDiffReview({kind:"open",path:"two.txt"}));
    const diffRow = page.locator(".rsi-diff-line");
    await diffRow.filter({hasText:/^\+line 1\n/}).waitFor();
    const drawing = await page.evaluate(() => ({
      bodyElements: document.body.querySelectorAll("*").length,
      inspectorElements: document.querySelector("#rsi-inspector").querySelectorAll("*").length,
      renderedLines: document.querySelector(".rsi-diff-line").textContent.split("\n").length,
      diffReads: window.__E2E__.rpcLog.filter(call => call.req?.operation === "diff").length,
    }));
    if (process.env.RSI_WEB_REPORT) {
      await writeFile(join(process.env.RSI_WEB_REPORT, `review-large-${locale}.json`), JSON.stringify(drawing));
    }
    assert.equal(drawing.renderedLines, 5000);
    assert(drawing.inspectorElements < 500, JSON.stringify(drawing));
    assert(drawing.bodyElements < 500, JSON.stringify(drawing));
    const linePage = page.getByRole('spinbutton', {name:locale === 'en' ? 'Diff page' : '差异页码'});
    const lastPage = await linePage.getAttribute('max');
    assert.equal(lastPage, '2');
    await page.evaluate(() => {
      const fixture = window.__E2E__;
      const hunk = fixture.controller.store.getSnapshot().reviewHunks[0];
      fixture.offPageReads = 0;
      hunk.lines = new Proxy(hunk.lines, {
        get(lines, key) {
          if (typeof key === "string" && Number(key) < 5000) fixture.offPageReads++;
          return lines[key];
        },
      });
    });
    await linePage.fill(lastPage);
    await linePage.press('Enter');
    await diffRow.filter({hasText:/\n\+line 10000$/}).waitFor();
    assert(await linePage.evaluate(el=>el===document.activeElement));
    for (const mode of ["split","unified"]) {
      await page.locator(`[data-diff-mode="${mode}"]`).click();
      assert.equal(await diffRow.last().evaluate(el => (el.dataset.lnNew?.trim() ? el.dataset.lnNew : el.dataset.ln).split("\n").at(-1)),"10000");
    }
    const repeatReads = await reviewRequests();
    const clearing = await page.evaluate(async () => {
      const {controller} = window.__E2E__;
      const check = controller.loadDiffReview({kind:"open",path:"two.txt"});
      const {reviewStatus, reviewFile, reviewHunks} = controller.store.getSnapshot();
      await check;
      return [reviewStatus, reviewFile, reviewHunks.length];
    });
    assert.deepEqual(clearing, ["loading", null, 0]);
    assert.equal(await reviewRequests(), repeatReads + 1, "reopen only reauthorizes the summary");
    assert.equal(await linePage.inputValue(), "2", "the same authorized patch retains its page");
    const offPageReads = await page.evaluate(() => window.__E2E__.offPageReads);
    assert.equal(offPageReads,0,"last page read lines from earlier pages");
    assert.equal(await page.evaluate(() => window.__E2E__.rpcLog.filter(call=>call.req?.operation === "diff").length), drawing.diffReads);
    if (process.env.RSI_WEB_REPORT) {
      await page.screenshot({path:join(process.env.RSI_WEB_REPORT, `review-last-${locale}.png`)});
    }
    const viewport = page.viewportSize();
    await page.setViewportSize({width:390, height:844});
    assert.equal(await diffRow.last().evaluate(el => (el.dataset.lnNew?.trim() ? el.dataset.lnNew : el.dataset.ln).split("\n").at(-1)),"10000");
    assert.equal(await page.evaluate(() => window.__E2E__.rpcLog.filter(call=>call.req?.operation === "diff").length), drawing.diffReads);
    await page.locator('#rsi-inspector [data-action="close-inspector"]').click();
    await page.locator("#rsi-inspector").waitFor({state:"hidden"});
    await chooseConversationAction(page, 'button[data-dock-tab="review"]');
    await diffRow.filter({hasText:"+++ one.txt"}).waitFor();
    await reviewFile.selectOption("two.txt");
    await linePage.waitFor();
    await linePage.fill("1");
    await linePage.press("Enter");
    await diffRow.filter({hasText:/^\+line 1\n/}).waitFor();
    const nextDiffPage = page.locator(".rsi-diff-pager button").last();
    await nextDiffPage.evaluate(button => {
      const pane = button.closest(".rsi-dock-body");
      pane.scrollTop = pane.scrollHeight;
    });
    assert(await nextDiffPage.evaluate(button => {
      const pane = button.closest(".rsi-dock-body");
      const box = button.getBoundingClientRect();
      return pane.scrollTop > pane.clientHeight && document.elementFromPoint(
        box.x + box.width / 2, box.y + box.height / 2) === button;
    }), "page controls should stay reachable at the end of a long diff");
    await nextDiffPage.click();
    assert.equal(await nextDiffPage.evaluate(button => button.closest(".rsi-dock-body").scrollTop), 0);
    await diffRow.filter({hasText:/^\+line 5001\n/}).waitFor();
    assert(await page.evaluate(() => document.documentElement.scrollWidth <= innerWidth + 1));
    if (process.env.RSI_WEB_REPORT) {
      await page.screenshot({path:join(process.env.RSI_WEB_REPORT, `review-narrow-${locale}.png`)});
    }
    await page.setViewportSize(viewport);
    await page.waitForFunction(() => !window.__E2E__.app.dock.store.getSnapshot().isCompactViewport);
    assert.equal(await linePage.inputValue(), "2", "widening the open inspector retains its diff page");
    assert(await linePage.evaluate(field => field === document.activeElement), "the last next button hands focus to the page field");
    const pageReads = await reviewRequests();
    await page.locator('[data-action="close-inspector"]').click();
    await page.locator('[data-action="open-inspector"]').click();
    assert.equal(await linePage.inputValue(), "2", "the header restores the last inspector tab and page");
    assert.equal(await reviewRequests(), pageReads);
    await page.locator('[data-action="close-inspector"]').click();
    await page.evaluate(() => window.__E2E__.controller.store.setState(s => ({
      ...s, reviewStatus:"idle", reviewPage:undefined, reviewFile:null, reviewHunks:[], reviewFiles:[],
    })));
    await page.locator('[data-action="open-inspector"]').click();
    await diffRow.filter({hasText:"+++ one.txt"}).waitFor();
    assert.equal(await reviewRequests(), pageReads + 3);
    await page.evaluate(async () => {
      window.__E2E__.reviewSummary = {id:"many-hunks"};
      window.__E2E__.largeReview = {counts:{added:180,removed:0},text:Array.from({length:180}, (_, i) =>
        "@@ -0,0 +" + (i+1) + " @@\n+fragment " + (i+1) + "\n").join("")};
      await window.__E2E__.controller.loadDiffReview({kind:"open",path:"two.txt"});
    });
    await diffRow.filter({hasText:/^\+fragment 1$/}).waitFor();
    assert.equal(await linePage.inputValue(), "1", "a new comparison starts at the first page");
    await linePage.fill(await linePage.getAttribute("max"));
    await linePage.press("Enter");
    await diffRow.filter({hasText:/^\+fragment 180$/}).waitFor();
    await page.locator(".rsi-diff-pager button").first().click();
    await diffRow.filter({hasText:/^\+fragment 97$/}).waitFor();
    assert(await page.locator(".rsi-diff-pager button").first().evaluate(button => button === document.activeElement));
    const mountedNodes = await page.evaluate(() => document.body.querySelectorAll("*").length);
    assert(mountedNodes < 500, `mounted ${mountedNodes} elements for a page of short fragments`);
    if (process.env.RSI_WEB_REPORT) await writeFile(join(process.env.RSI_WEB_REPORT, `review-fragments-${locale}.json`),
      JSON.stringify({mountedNodes,offPageReads}));

    async function openDiffReplacement(count) {
      await page.evaluate(async n => {
        const rows = prefix => Array.from({length:n}, (_, i) => prefix + (i + 1) + "\n").join("");
        window.__E2E__.reviewSummary = {id:"paired-patch-"+n};
        window.__E2E__.largeReview = {counts:{added:n,removed:n},text:`@@ -1,${n} +1,${n} @@\n` + rows("-before ") + rows("+after ")};
        await window.__E2E__.controller.loadDiffReview({kind:"open",path:"two.txt"});
      }, count);
    }
    const split = page.locator('[data-diff-mode="split"]');
    const unified = page.locator('[data-diff-mode="unified"]');
    await openDiffReplacement(5015);
    assert.equal(await linePage.getAttribute("max"), "3");
    await linePage.fill("3");
    await linePage.press("Enter");
    await split.click();
    assert.equal(await linePage.getAttribute("max"), "2");
    assert.equal(await linePage.inputValue(), "2");
    const sides = page.locator("[data-diff-side] .rsi-diff-cell");
    assert.deepEqual(await sides.allTextContents(), ["-before ", "+after "].map(prefix =>
      Array.from({length:15}, (_, i) => prefix + (5001 + i)).join("\n")));
    assert.deepEqual(await sides.evaluateAll(cells => cells.map(cell => cell.dataset.ln)), Array(2).fill(
      Array.from({length:15}, (_, i) => String(5001 + i)).join("\n")));
    assert.equal(await split.evaluate(button => button === document.activeElement), true);
    if (process.env.RSI_WEB_REPORT) {
      await page.screenshot({path:join(process.env.RSI_WEB_REPORT, `review-aligned-${locale}.png`)});
    }
    await openDiffReplacement(2501);
    assert.deepEqual(await sides.evaluateAll(cells => cells.map(cell => cell.textContent.split("\n").length)), [2501,2501]);
    assert.equal(await linePage.isVisible(), false, "a comparison with one split page needs no pager");
    await unified.click();
    assert.equal(await linePage.getAttribute("max"), "2");
    assert.equal(await linePage.inputValue(), "1");
    assert.equal(await unified.evaluate(button => button === document.activeElement), true);

    await page.evaluate(async () => {
      window.__E2E__.reviewSummary = {id:"wide-patch"};
      const text = "@@ -1,123 +1,121 @@\n-" + "old".repeat(180) + "\n-remove\n-remove\n+" + "new".repeat(65) +
        "\n" + " shared 界\n".repeat(120) + "@@ -200 +200,2 @@\n common\n+tail\n";
      window.__E2E__.largeReview = {counts:{added:2,removed:3}, text};
      await window.__E2E__.controller.loadDiffReview({kind:"open",path:"two.txt"});
    });
    await split.click();
    const comparison = page.locator('[data-diff-view="split"]');
    const beforeColumn = comparison.getByRole("region", {name:locale === "en" ? "Before changes" : "变更前"});
    const afterColumn = comparison.getByRole("region", {name:locale === "en" ? "After changes" : "变更后"});
    await comparison.locator(".rsi-diff-add").filter({hasText:"+tail"}).waitFor();
    assert(await comparison.evaluate(split => {
      const pane = split.parentElement;
      const tools = [...pane.children].filter(child => child !== split);
      const style = getComputedStyle(split);
      return tools.some(child => child.classList.contains("rsi-diff-tools")) &&
        tools.every(child => getComputedStyle(child).flexShrink === "0") &&
        split.clientHeight >= 6 * parseFloat(style.lineHeight) - 1;
    }));
    const scrollPatch = (side, x, y) => side.evaluate(async (el, [left, top]) => {
      el.scrollTo({left, top, behavior:"instant"});
      await new Promise(resolve => requestAnimationFrame(() => requestAnimationFrame(resolve)));
    }, [x, y]);
    const columnPositions = () => comparison.getByRole("region").evaluateAll(columns => columns.map(el => ({
      x:el.scrollLeft, y:el.scrollTop, max:el.scrollWidth - el.clientWidth,
      shared:el.querySelector(".rsi-diff-context").getBoundingClientRect().top,
      tail:el.querySelectorAll(".rsi-diff-context")[1].getBoundingClientRect().top,
    })));
    assert.equal(await beforeColumn.count(), 1);
    assert.equal(await afterColumn.count(), 1);
    await beforeColumn.focus();
    await page.keyboard.press("ArrowRight");
    await page.waitForFunction(() => {
      const [left, right] = document.querySelectorAll("[data-diff-side]");
      return left.scrollLeft > 0 && left.scrollLeft === right.scrollLeft;
    });
    await scrollPatch(beforeColumn, 112, 220);
    const [oldPos, newPos] = await columnPositions();
    assert.deepEqual([oldPos.x, oldPos.y], [112, 220]);
    assert.deepEqual([newPos.x, newPos.y], [112, 220]);
    assert.equal(oldPos.shared, newPos.shared);
    assert.equal(oldPos.tail, newPos.tail);
    assert(oldPos.max > newPos.max);
    await scrollPatch(beforeColumn, oldPos.max, 220);
    const [past, end] = await columnPositions();
    assert.equal(past.x, oldPos.max);
    assert.equal(end.x, newPos.max);
    await scrollPatch(afterColumn, 30, 50);
    const backPositions = await columnPositions();
    assert.deepEqual(backPositions.map(({x, y}) => [x,y]), [[30,50],[30,50]]);
    if (process.env.RSI_WEB_REPORT) {
      await comparison.screenshot({path:join(process.env.RSI_WEB_REPORT, `review-scroll-${locale}.png`)});
    }
    await unified.click();
    const longReview = await page.evaluate(() => {
      const supported = !!CSS.highlights && typeof Highlight === "function";
      if (supported) CSS.highlights.set("other-panel", new Highlight());
      const sentence = "return 42;";
      const long = "0+".repeat(125100);
      window.__E2E__.controller.store.setState(state => ({
        ...state, reviewFile:"mixed.ts", reviewHunks:[{
          header:"@@ -0,0 +1,2 @@", oldStart:0, oldLines:0, newStart:1, newLines:2, truncation:"none",
          lines:[sentence, long].map((text, i) => ({kind:"add", text, oldLine:null, newLine:i+1, truncated:false})),
        }],
      }));
      return {supported, length:long.length};
    });
    await diffRow.filter({hasText:"return 42;"}).waitFor();
    assert.equal(await diffRow.evaluateAll(rows => rows.at(-1).textContent.split("\n").at(-1).length), longReview.length + 1);
    if (longReview.supported) {
      assert.deepEqual(await page.evaluate(() => [...CSS.highlights.get("rsi-tok-num")].map(range =>
        range.startContainer.data.slice(range.startOffset, range.endOffset))), ["42"]);
    }
    await page.locator('#rsi-inspector [data-action="close-inspector"]').click();
    await page.locator("#rsi-inspector").waitFor({state:"hidden"});
    if (longReview.supported) {
      assert.deepEqual(await page.evaluate(() => {
        const keys = [...CSS.highlights.keys()].filter(key => key.startsWith("rsi-tok-") || key === "other-panel");
        CSS.highlights.delete("other-panel");
        return keys;
      }), ["other-panel"]);
    }
    await page.locator('[data-action="open-inspector"]').click();
    await diffRow.filter({hasText:"return 42;"}).waitFor();
    const expectedRemoteKey = createHash('sha256').update('ssh\0build\0/repo/a').digest('hex');
    await page.evaluate(() => { void window.__E2E__.controller.selectSession('remote-review'); });
    await page.waitForFunction(() => typeof window.__E2E__.releaseReviewHistory === 'function');
    assert(await page.locator('#rsi-inspector').isHidden(), 'a fresh Session starts with the inspector closed');
    await chooseConversationAction(page, 'button[data-dock-tab="review"]');
    const remoteScopes = () => page.evaluate(() => window.__E2E__.rpcLog
      .filter(call => call.req?.operation === 'latest' && call.req.scope.conversation.id === 'remote-review')
      .map(call => call.req.scope.workspace));
    assert.deepEqual(await remoteScopes(), []);
    await page.evaluate(() => window.__E2E__.releaseReviewHistory());
    await diffRow.filter({hasText:'+++ one.txt'}).waitFor();
    assert.deepEqual(await remoteScopes(), [expectedRemoteKey]);
    const catalogReads = () => page.evaluate(() => window.__E2E__.rpcLog
      .filter(call => call.path.endsWith('/directory/open-targets/2/read')).length);
    const revealName = locale === 'en' ? 'Show workspace in file manager' : '在文件管理器中显示工作区';
    const reveal = page.getByRole('button', {name:revealName});
    const beforeRemoteFiles = await catalogReads();
    await chooseConversationAction(page, 'button[data-dock-tab="files"]');
    await page.locator('.rsi-file-dir-summary').first().waitFor();
    const creation = page.locator('#rsi-file-navigator [data-file-toolbar-action]');
    const buttonsDisabled = () => creation.evaluateAll(actions => actions.map(el => el.disabled));
    assert.deepEqual(await buttonsDisabled(), [true, true]);
    assert.equal(await catalogReads(), beforeRemoteFiles);
    assert.equal(await reveal.count(), 0);
    await page.evaluate(() => {
      window.__E2E__.releaseReviewHistory = undefined;
      void window.__E2E__.controller.selectSession('late-local-files');
    });
    await page.waitForFunction(() => typeof window.__E2E__.releaseReviewHistory === 'function');
    await chooseConversationAction(page, 'button[data-dock-tab="files"]');
    const earlyFind = page.locator('#rsi-file-navigator input[type=search]');
    await earlyFind.fill('notes');
    assert.equal(await catalogReads(), beforeRemoteFiles);
    await page.evaluate(() => window.__E2E__.releaseReviewHistory());
    await reveal.waitFor();
    assert.equal(await catalogReads(), 1);
    assert.deepEqual(await buttonsDisabled(), [false, false]);
    assert.equal(await earlyFind.inputValue(), 'notes');
    assert(await earlyFind.evaluate(input => input === document.activeElement));
    await chooseConversationAction(page, 'button[data-dock-tab="review"]');
    await page.evaluate(() => window.__E2E__.controller.selectSession('sess_a'));
    await diffRow.filter({hasText:'+++ one.txt'}).waitFor();
    const beforeLocalFiles = await catalogReads();

    // Switching to built-in Files tab disposes the right-dock plugin cleanly once!
    await chooseConversationAction(page, 'button[data-dock-tab="terminal"]');
    assert.deepEqual(await page.evaluate(() => [...window.__E2E__.streams.values()]
      .filter(s => s.path.endsWith('/session/surface-observe/8/stream'))
      .map(s => [s.req.target, s.req.input.sources])), [['sess_a', 40]]);
    const screen = page.locator('.rsi-terminal-view');
    await screen.focus();
    await screen.evaluate(() => {
      const {streams,controller:{store}} = window.__E2E__;
      const stream = [...streams.values()].find(s => s.path.includes("session/terminal-output/"));
      const {terminal,attachment,stream_epoch} = stream.req.input;
      const palette = Array.from("0123456789abcdef", (digit, n) => "\x1b[38;5;" + n + "m" + digit);
      const bytes = new TextEncoder().encode(
        "\x1b[1;38;2;17;34;51;48;5;226mactual\x1b[0m \x1b[7;38;5;196;48;2;5;8;113mterminal\x1b[0m output\r\n" +
        palette.join("") + "\x1b[0m\x1b[1;8H");
      stream.handlers.onItem({target:stream.req.target,body:{terminal:{id:terminal}, attachment,stream_epoch,
        cursor:0,next_cursor:bytes.length,reset:false}},bytes);
      store.setState(s => ({...s, reviewHunks:[...s.reviewHunks]}));
    });
    const painted = page.locator(".rsi-terminal-view .rsi-term-bold");
    await painted.waitFor();
    assert.deepEqual(await screen.evaluate(node => [document.activeElement === node, node.textContent.trim()]),
      [true, "actual terminal output0123456789abcdef"]);
    await screen.blur();
    const terminalColors = await painted.evaluate(first => {
      const view = first.closest(".rsi-terminal-view");
      const cursor = view.querySelector(".rsi-term-cursor");
      const colors = el => [getComputedStyle(el).color, getComputedStyle(el).backgroundColor];
      const before = colors(cursor);
      view.focus();
      const focused = colors(cursor);
      view.blur();
      return [colors(first), before, focused, colors(cursor)];
    });
    const inverse = ['rgb(5, 8, 113)', 'rgb(255, 0, 0)'];
    assert.deepEqual(terminalColors, [
      ['rgb(17, 34, 51)', 'rgb(255, 255, 0)'], inverse,
      ['rgb(255, 0, 0)', 'rgb(0, 0, 0)'], inverse,
    ]);
    for (const colorScheme of ["dark", "light"]) {
      await emulateTheme(page, colorScheme);
      const colors = await page.locator(".rsi-term-row:nth-child(2) > span").evaluateAll(spans =>
        spans.map(el => [getComputedStyle(el).color, getComputedStyle(el).backgroundColor]));
      assert.equal(colors.length, 16);
      const warning = page.locator('[data-sandbox-mode="danger-full-access"]');
      const badge = await warning.evaluate(el => {
        const style = getComputedStyle(el);
        return [style.color, style.backgroundColor];
      });
      assert(colorContrast(...badge) >= 4.5, badge.join(" on "));
      for (const pair of colors) assert(colorContrast(...pair) >= 4.5, pair.join(" on "));
    }
    const terminalPane = page.locator(".rsi-terminal-pane");
    await terminalPane.locator("select").waitFor();
    const beforeTerminalResize = page.viewportSize();
    await screen.focus();
    for (const width of [390,320]) {
      await page.setViewportSize({width,height:360});
      await terminalPane.locator('[data-action=terminal-options]').waitFor();
      const layout = await terminalPane.evaluate(pane => {
        const controls = [...pane.querySelectorAll("button, select, input")].filter(el => el.offsetWidth);
        return {
          small:controls.filter(el => el.offsetWidth < 44 || el.offsetHeight < 44).map(el => el.className),
          overflow:pane.scrollWidth - pane.clientWidth,
          rows:pane.querySelector(".rsi-terminal-view").clientHeight,
          firstRow:pane.querySelector(".rsi-terminal-view").getBoundingClientRect().top,
          actions:["new-terminal-tab", "close-inspector", "terminal-options"].map(name =>
            pane.querySelector('[data-action="' + name + '"]')?.getBoundingClientRect().top),
          bottom:pane.querySelector(".rsi-terminal-view").getBoundingClientRect().bottom,
        };
      });
      assert.deepEqual(layout.small,[]);
      assert.equal(layout.overflow,0);
      assert(layout.rows >= 18 && layout.bottom <= 360, JSON.stringify(layout));
      assert(layout.firstRow <= 92 && layout.actions.every(y => y === layout.actions[0]), JSON.stringify(layout));
    }
    assert(await screen.evaluate(input => document.activeElement === input));
    assert.equal(await screen.getAttribute("aria-label"), locale === "en" ? "Terminal" : "终端");
    const closeInspector = terminalPane.locator('[data-action="close-inspector"]');
    await page.keyboard.press("Shift+Tab");
    assert(await closeInspector.evaluate(el => el === document.activeElement));
    await page.keyboard.press("Tab");
    assert(await screen.evaluate(el => el === document.activeElement));
    const options = terminalPane.getByRole("button", {name:locale === "en" ? "Panel options" : "面板选项"});
    await options.press("Enter");
    const current = terminalPane.getByRole("tab",{selected:true});
    assert.equal(await current.getAttribute("data-dock-strip-tab"), "terminal");
    assert(await current.evaluate(tab => tab === document.activeElement));
    await terminalPane.locator("select").waitFor();
    await current.press("ArrowLeft");
    assert.equal(await terminalPane.locator('[role="tab"]:focus').getAttribute("data-dock-strip-tab"),"review");
    await page.keyboard.press("Escape");
    await current.waitFor({state:"hidden"});
    assert(await options.evaluate(button => button === document.activeElement));
    await options.click();
    await current.click();
    await current.waitFor({state:"hidden"});
    assert(await options.evaluate(button => button === document.activeElement));
    await options.click();
    const shellPicker = terminalPane.getByRole("combobox", {name:locale === "en" ? "Shell for new tabs" : "新标签页的 Shell"});
    await shellPicker.selectOption("zsh");
    await page.keyboard.press("Escape");
    await screen.focus();
    await page.setViewportSize(beforeTerminalResize);
    await terminalPane.locator("select").waitFor();
    await options.waitFor({state:"hidden"});
    assert.equal(await shellPicker.inputValue(), "zsh");
    await painted.waitFor();
    assert(await screen.evaluate(input => document.activeElement === input));
    await page.locator('[data-action="new-terminal-tab"]').click();
    const terminalTabs = page.locator(".rsi-terminal-tab-btn");
    await terminalTabs.nth(1).waitFor();
    await painted.waitFor({state:"hidden"});
    assert.equal((await screen.textContent()).trim(), "", "a second shell must not inherit the first screen");
    await terminalTabs.first().focus();
    await terminalTabs.first().press("Enter");
    assert(await terminalTabs.first().evaluate(el => document.activeElement === el));
    assert.equal(await terminalTabs.first().getAttribute("aria-pressed"), "true");
    assert.equal(await page.locator('[data-action="close-terminal"]').count(), 2);
    assert.equal(new Set(await page.locator('[data-action="close-terminal"]').evaluateAll(
      buttons => buttons.map(button => button.getAttribute("aria-label")))).size, 2);
    await page.getByText("actual terminal output",{exact:true}).waitFor();
    assert.equal(await painted.count(),1, "switching terminal tabs must preserve SGR attributes");
    await screen.press("Control+f");
    const terminalSearch = terminalPane.locator(".rsi-terminal-search input");
    await terminalSearch.fill("actual");
    await terminalPane.locator(".rsi-terminal-search mark").waitFor();
    await terminalSearch.press("Escape");
    assert(await screen.evaluate(el => el === document.activeElement));
    await screen.press("Tab");
    assert(await screen.evaluate(el => el !== document.activeElement));
    await screen.press('Control+Alt+p');
    const findFile = page.getByRole('searchbox', {name:locale === 'en' ? 'Find files by name' : '按名称查找文件'});
    await findFile.waitFor();
    assert(await findFile.evaluate(el => document.activeElement === el));
    const projectPermission = (sandbox, control_seq) => page.evaluate(({sandbox, control_seq}) => {
      const stream = [...window.__E2E__.streams.values()].find(s => s.path.endsWith('/session/surface-observe/8/stream'));
      stream.handlers.onItem({target:stream.req.target,source:'projections',body:{
        cursor:{kind:'durable',control_seq,fact_seq:101},entries:[
          {producer:'rsi.permission.view',content:{kind:'value',value:{sandbox,preset:sandbox,approval:'ask'}}}]}});
    }, {sandbox,control_seq});
    await projectPermission('read-only', 101);
    assert.deepEqual(await buttonsDisabled(), [true, true]);
    await projectPermission('workspace-write', 102);
    assert.deepEqual(await buttonsDisabled(), [false, false]);
    await findFile.press('Tab');
    assert(await findFile.evaluate(el => document.activeElement?.popoverTargetElement?.classList.contains('rsi-search-settings')));
    await page.keyboard.press('Tab');
    assert.equal(await creation.first().evaluate(el => el === document.activeElement), true);
    await page.keyboard.press('Tab');
    assert.equal(await creation.last().evaluate(el => el === document.activeElement), true);
    await findFile.focus();
    assert(await findFile.evaluate(el => getComputedStyle(el).outlineStyle === 'none'));
    const afterSwitchStats = await page.evaluate(() => window.__E2E__.getDockStats());
    assert.equal(afterSwitchStats.dockDisposeCount, 1);
    assert.equal(await reveal.locator('svg').count(), 1);
    assert.equal(await reveal.getAttribute('title'), revealName + '\n/repo/a');
    await reveal.focus();
    const beforeReveal = await page.evaluate(() => window.__E2E__.rpcLog.length);
    await reveal.press('Enter');
    await reveal.press('Enter');
    const revealCalls = () => page.evaluate(() => window.__E2E__.rpcLog
      .filter(call => call.path.endsWith('/directory-picker/reveal/1/mutation')).map(call => call.req));
    assert.deepEqual(await revealCalls(), ['/repo/a']);
    assert.equal(await page.locator('.rsi-topbar [data-action="open-in-app"]').count(), 0);
    const appLaunches = () => page.evaluate(start => window.__E2E__.rpcLog.slice(start)
      .filter(call => call.path.endsWith('/directory-picker/open-app/1/mutation')).map(call => call.req), beforeReveal);
    assert.deepEqual(await appLaunches(), []);
    await page.evaluate(() => window.__E2E__.finishReveal(false));
    await page.getByRole('status').getByText(locale === 'en' ? /Check the Host file manager/ : /请先查看主机/).waitFor();
    assert(await reveal.evaluate(el => el === document.activeElement));
    await reveal.press('Enter');
    await page.evaluate(() => window.__E2E__.finishReveal(true));
    assert.deepEqual(await revealCalls(), ['/repo/a','/repo/a']);
    assert.equal(await catalogReads(), beforeLocalFiles);
    const docs = page.locator('.rsi-file-dir-summary').filter({hasText:'docs'});
    const watchPaths = () => page.evaluate(() => Array.from(window.__E2E__.fileWatches, r => r.input.path).sort());
    const notes = page.getByRole('button', { name: 'notes.txt', exact: true });
    await docs.click();
    await notes.waitFor();
    await docs.click({button:'right'});
    await page.keyboard.press('Escape');
    const docsActions = page.getByRole('button', {
      name:locale === 'en' ? 'File actions: docs' : '文件操作: docs', exact:true,
    });
    assert(await docsActions.evaluate(button => button === document.activeElement));
    assert.deepEqual(await watchPaths(), ['', 'docs']);
    await docs.click();
    await page.waitForFunction(() => window.__E2E__.fileWatches.size === 1);
    assert.deepEqual(await watchPaths(), ['']);
    await docs.click();
    const preview = page.locator('.rsi-dock-host:not([hidden]) .rsi-file-preview');
    const frame = preview.locator('.rsi-inline-preview');
    const documentReads = () => page.evaluate(() => window.__E2E__.rpcLog.filter(call =>
      call.path.endsWith('/files/read-lines/1/read')).length);
    const beforePreview = await documentReads();
    await notes.hover();
    await page.mouse.down();
    await docs.hover();
    await page.mouse.up();
    const inactiveFile = async () => assert.deepEqual({
      reads:await documentReads() - beforePreview,
      paths:await watchPaths(),
    }, {reads:0, paths:["", "docs"]}, "an abandoned gesture must not open or observe the file");
    await inactiveFile();
    const fileTarget = page.locator(".rsi-composer-input");
    const draftBeforeDrop = await fileTarget.inputValue();
    const dragInfo = await notes.evaluate(button => {
      const dataTransfer = new DataTransfer();
      button.dispatchEvent(new DragEvent("dragstart", {bubbles:true, dataTransfer}));
      document.querySelector(".rsi-composer").dispatchEvent(new DragEvent("drop", {
        bubbles:true, cancelable:true, dataTransfer:new DataTransfer(),
      }));
      return {
        types:dataTransfer.types,
        exposed:dataTransfer.getData("application/x-rsi-workspace-file").includes("notes.txt"),
      };
    });
    assert.deepEqual(dragInfo, {types:["application/x-rsi-workspace-file"], exposed:false});
    assert.equal(await fileTarget.inputValue(), draftBeforeDrop);
    await notes.dragTo(fileTarget);
    assert((await fileTarget.inputValue()).endsWith("@docs/notes.txt "));
    await fileTarget.fill(draftBeforeDrop);
    await inactiveFile();
    await notes.dispatchEvent("pointerdown", {pointerType:"touch", button:0});
    await notes.dispatchEvent("pointercancel", {pointerType:"touch"});
    await inactiveFile();
    await notes.evaluate(button => { button.click(); button.click(); });
    await frame.locator('pre').waitFor();
    assert.equal(await documentReads(), beforePreview + 1);
    assert.equal(await frame.locator('pre').textContent(), '<strong>Workspace 文本</strong>');
    assert.equal(await frame.locator('strong').count(), 0);
    assert.equal(await preview.locator('iframe').count(), 0);
    const viewerInset = await frame.evaluate(host => {
      const dock = host.closest(".rsi-dock-body").getBoundingClientRect();
      const rect = host.getBoundingClientRect();
      return [rect.left - dock.left, dock.right - rect.right, dock.bottom - rect.bottom].map(Math.round);
    });
    assert.deepEqual(viewerInset,[0,0,0]);
    const navigator = preview.getByRole('navigation');
    const toggleFiles = preview.getByRole('button', {name: locale === 'en' ? 'File navigator' : '文件导航'});
    const closeFile = preview.getByRole('button', {name: locale === 'en' ? 'Close file preview' : '关闭文件预览'});
    const divider = page.getByRole('separator', {name: locale === 'en' ? 'Resize inspector' : '调整检查器宽度'});
    const fileReads = () => page.evaluate(() => window.__E2E__.rpcLog.filter(c =>
      /\/files\/(workspace-image|document|tree)\//.test(c.path)).length);
    const firstReads = await fileReads();
    assert.deepEqual(await watchPaths(), ['', 'docs', 'docs/notes.txt']);
    const chooseApp = preview.locator('[data-action="open-in-app-menu"]');
    await chooseApp.press('ArrowDown');
    const menuFocus = () => page.evaluate(() => document.activeElement?.dataset.openAppId);
    assert.equal(await menuFocus(), 'system-default');
    await page.keyboard.press('ArrowUp');
    assert.equal(await menuFocus(), 'file-manager');
    await page.keyboard.press('Escape');
    assert(await chooseApp.evaluate(el => el === document.activeElement));
    await chooseApp.press('ArrowUp');
    await page.keyboard.press('ArrowUp');
    await page.keyboard.press('Enter');
    assert.deepEqual(await appLaunches(), [{app_id:'vscode', path:'/repo/a/docs/notes.txt'}]);
    assert.match(await preview.locator('[data-action="open-in-app"]').textContent(), /VS Code/);
    await page.keyboard.press('Control+Shift+O');
    await page.waitForFunction(() => window.__E2E__.rpcLog.filter(call =>
      call.path.endsWith('/directory-picker/open-app/1/mutation')).at(-1)?.req?.path === '/repo/a');
    assert.deepEqual((await appLaunches()).at(-1), {app_id:'vscode',path:'/repo/a'});
    await page.locator('textarea[name="prompt"]').press('Control+Alt+p');
    await findFile.press('Control+Alt+p');
    assert(await findFile.evaluate(el => document.activeElement === el));
    assert.equal(await fileReads(), firstReads);
    await page.evaluate(() => { window.__E2E__.finishFileLookup = undefined; });
    await findFile.fill('pending');
    await page.waitForFunction(() => typeof window.__E2E__.finishFileLookup === 'function');
    await findFile.fill('notes');
    const match = navigator.getByRole('button', {name:'docs/notes.txt', exact:true});
    await match.waitFor();
    await page.evaluate(() => window.__E2E__.finishFileLookup());
    assert.equal(await navigator.locator('.rsi-file-dir-summary:visible').filter({hasText:'docs'}).count(), 1);
    await match.click();
    await frame.locator('pre').waitFor();
    await page.keyboard.press('Control+Alt+p');
    assert.equal(await findFile.inputValue(), 'notes');
    await findFile.press('Escape');
    assert.equal(await findFile.inputValue(), '');
    assert(await notes.isVisible());
    assert.equal(await notes.getAttribute('aria-current'), 'true');
    await notes.click();
    await frame.locator('pre').waitFor();
    await notes.press('Escape');
    const fileInspector = page.locator('#rsi-inspector');
    assert.equal((await fileInspector.boundingBox()).width, 648);
    assert.equal(await divider.getAttribute('aria-valuenow'), '648');
    const originalFrame = await preview.locator(".rsi-inline-preview").elementHandle();
    await splitButton.click();
    const secondReview = page.locator(".rsi-dock-secondary");
    await secondReview.waitFor();
    await splitHandle.press("ArrowLeft");
    if (process.env.RSI_WEB_REPORT) {
      await page.screenshot({path:join(process.env.RSI_WEB_REPORT, `files-split-${locale}.png`)});
    }
    await divider.press("Home");
    assert.equal((await fileInspector.boundingBox()).width,300);
    assert.equal(await splitButton.getAttribute("aria-pressed"),"true");
    await splitButton.click();
    await secondReview.waitFor({state:"detached"});
    assert.equal(await splitButton.isVisible(),false);
    const floatButton = page.locator('[data-dock-action="float"]');
    await floatButton.click();
    const floatHeader = fileInspector.locator(".rsi-dock-grip");
    const start = await floatHeader.boundingBox();
    await page.mouse.move(start.x + start.width / 2, start.y + 12);
    await page.mouse.down();
    await page.mouse.move(start.x + start.width / 2 + 44, start.y + 60, {steps:3});
    await page.mouse.up();
    const moved = await floatHeader.boundingBox();
    assert.equal(moved.x - start.x, 44);
    assert.equal(moved.y - start.y, 48);
    const wideViewport = page.viewportSize();
    await page.setViewportSize({...wideViewport, height:240});
    await page.waitForFunction(() => document.querySelector('.rsi-dock-host.is-floating').getBoundingClientRect().bottom <= innerHeight,
      undefined, {timeout:3000});
    await page.setViewportSize(wideViewport);
    await page.locator('[data-dock-action="dock"]').click();
    assert(await originalFrame.evaluate(el => el.isConnected));
    assert.equal(await fileReads(), firstReads);
    await frame.locator("pre").waitFor();
    await originalFrame.dispose();
    await divider.press('End');
    const center = await page.locator('.rsi-pane-main:visible').first().boundingBox();
    const actions = await moreActions.boundingBox();
    assert(center.width >= 400 && actions.x >= center.x && actions.x + actions.width <= center.x + center.width);
    await moreActions.press('Enter');
    assert(await page.locator('.rsi-inspector-choices [data-action="session-feedback"]').isVisible());
    await page.keyboard.press('Escape');
    assert(await moreActions.evaluate(button => button === document.activeElement));
    await toggleFiles.click();
    assert.equal(await notes.getAttribute('aria-current'), 'true');
    assert.equal(await notes.evaluate(el => document.activeElement === el), true);
    const viewer = preview.locator('.rsi-inline-preview');
    const wideViewer = await viewer.boundingBox();
    const wideTree = await navigator.boundingBox();
    assert(wideViewer && wideTree && wideViewer.x + wideViewer.width <= wideTree.x);
    if (process.env.RSI_WEB_REPORT) {
      await page.screenshot({path:join(process.env.RSI_WEB_REPORT, `files-beside-${locale}.png`)});
    }
    await notes.press('Escape');
    assert.equal(await toggleFiles.evaluate(el => document.activeElement === el), true);
    await divider.press('Home');
    await divider.press('ArrowLeft');
    assert.equal(await divider.getAttribute('aria-valuenow'), '316');
    await toggleFiles.click();
    assert.equal(await viewer.isVisible(), false);
    await notes.click();
    assert.equal(await viewer.isVisible(), true);
    assert.equal(await fileReads(), firstReads);
    await closeFile.click();
    assert.equal(await notes.evaluate(el => document.activeElement === el), true);
    const moreFiles = page.getByRole('button', {name: locale === 'en' ? 'Show more files' : '显示更多文件'});
    assert.deepEqual(await watchPaths(), ['', 'docs']);
    await page.evaluate(() => { window.__E2E__.holdFilePage = true; });
    await moreFiles.focus();
    await page.keyboard.press('Enter');
    await page.waitForFunction(() => typeof window.__E2E__.finishFilePage === 'function');
    assert(await moreFiles.evaluate(el => el === document.activeElement));
    await page.keyboard.press('Enter');
    assert.equal(await page.evaluate(() => window.__E2E__.rpcLog.filter(c =>
      c.path.endsWith('/files/tree/1/read') && c.req.input.offset).length), 1);
    await page.evaluate(() => {
      const docs = [...window.__E2E__.fileWatches].find(w => w.input.path === 'docs');
      docs.invalidate();
      docs.invalidate();
      window.__E2E__.holdFilePage = false;
      window.__E2E__.finishFilePage();
    });
    const iconFile = page.getByRole('button', { name: 'icon.svg', exact: true });
    await iconFile.waitFor();
    await page.waitForFunction(() => window.__E2E__.rpcLog.filter(c =>
      c.path.endsWith('/files/tree/1/read') && c.req.input.offset).length >= 2);
    assert.equal(await fileReads(), firstReads + 3, 'one refresh of the two loaded pages');
    assert(await iconFile.evaluate(el => el === document.activeElement));
    await notes.click();
    await divider.press('End');
    const handle = await divider.boundingBox();
    const grabX = handle.x + handle.width / 2, grabY = handle.y + 60;
    await page.mouse.move(grabX, grabY);
    await page.mouse.down();
    await page.mouse.move(grabX + Number(await divider.getAttribute('aria-valuenow')) - 500, grabY);
    await page.mouse.up();
    assert.equal(await divider.getAttribute('aria-valuenow'), '500');
    await toggleFiles.click();
    const overViewer = await viewer.boundingBox();
    const overTree = await navigator.boundingBox();
    assert(overViewer && overTree && overViewer.x < overTree.x && overViewer.x + overViewer.width > overTree.x);
    await iconFile.click();
    await frame.locator('img').waitFor();
    assert.equal(await frame.locator('img').evaluate(async img => { await img.decode(); return img.naturalWidth; }), 4);
    assert.equal(await iconFile.getAttribute('aria-current'), 'true');
    assert.equal(await notes.getAttribute('aria-current'), null);
    assert.equal(await iconFile.evaluate(el => document.activeElement === el), true);
    assert.equal(await fileReads(), firstReads + 5);
    assert.deepEqual(await watchPaths(), ['', 'docs', 'docs/icon.svg', 'docs/notes.txt']);
    const cachedDisplays = await notes.evaluate(async button => {
      const viewer = document.querySelector('.rsi-file-viewer .rsi-inline-preview');
      let count = 0;
      const changes = new MutationObserver(records => { count += records.length; });
      changes.observe(viewer, {attributeFilter:['title']});
      button.click();
      button.click();
      await new Promise(requestAnimationFrame);
      changes.disconnect();
      return count;
    });
    assert.equal(cachedDisplays, 1, 'one title update when switching back to a cached file');
    await frame.locator('pre').waitFor();
    await iconFile.click();
    await frame.locator('img').waitFor();
    const endNoteWatch = text => page.evaluate(value => {
      const mock = window.__E2E__;
      [...mock.fileWatches].find(w => w.input.path === 'docs/notes.txt').disconnect();
      mock.fileBody = value;
    }, text);
    assert.equal(await fileReads(), firstReads + 5);
    const beforeWatchEnd = await documentReads();
    await endNoteWatch('Changed while inactive');
    await notes.click();
    await frame.getByText('Changed while inactive').waitFor();
    await endNoteWatch('Changed while selected');
    await notes.press('Enter');
    await frame.getByText('Changed while selected').waitFor();
    assert.equal(await documentReads(), beforeWatchEnd + 2);
    await page.evaluate(() => { delete window.__E2E__.fileBody; });
    await iconFile.click();
    await frame.locator('img').waitFor();
    await page.evaluate(() => [...window.__E2E__.fileWatches].find(w => w.input.path === 'docs/notes.txt').invalidate());
    assert.deepEqual(await watchPaths(), ['', 'docs', 'docs/icon.svg']);
    assert.equal(await fileReads(), firstReads + 7);
    await closeFile.click();
    assert.equal(await iconFile.evaluate(el => document.activeElement === el), true);
    const beforeFailure = await documentReads();
    await page.evaluate(() => { window.__E2E__.failFileRead = true; });
    await notes.click();
    await preview.getByRole('status').filter({hasText:'File read interrupted'}).waitFor();
    await page.evaluate(() => { window.__E2E__.failFileRead = false; });
    await toggleFiles.click();
    await notes.press('Enter');
    await frame.locator('pre').waitFor();
    assert.equal(await frame.locator('pre').textContent(), '<strong>Workspace 文本</strong>');
    assert.equal(await documentReads(), beforeFailure + 2);
    await closeFile.click();
    assert(await notes.evaluate(el => document.activeElement === el));
    await page.evaluate(() => {
      for (const watch of window.__E2E__.fileWatches) watch.disconnect();
      window.__E2E__.controller.store.setState(s => ({...s, connected:false}));
    });
    assert.deepEqual(await watchPaths(), []);
    assert.deepEqual(await buttonsDisabled(), [true, true]);
    await page.evaluate(() => window.__E2E__.controller.store.setState(s => ({...s, connected:true})));
    await page.waitForFunction(() => window.__E2E__.fileWatches.size === 2);
    assert.deepEqual(await watchPaths(), ['', 'docs']);
    assert.deepEqual(await buttonsDisabled(), [false, false]);
    await iconFile.waitFor();
    const oldFiles = await preview.evaluateHandle(pane => ({
      pane,
      reveal: pane.querySelector('.rsi-file-nav-header button:last-child'),
      toggle: pane.querySelector('header [aria-controls^="rsi-file-navigator"]'),
      back: pane.querySelector('header button:last-child'),
    }));
    const beforeClose = await revealCalls();
    await fileInspector.locator('[data-action="close-inspector"]').click();
    await oldFiles.evaluate(({pane, reveal, toggle, back}) => {
      if (pane.isConnected || reveal.isConnected || toggle.isConnected || back.isConnected) {
        throw new Error("Files still mounted");
      }
      reveal.click();
      toggle.click();
      toggle.click();
      back.click();
    });
    await oldFiles.dispose();
    assert.deepEqual(await watchPaths(), [], 'closed navigator cannot restart a watch');
    assert.deepEqual(await revealCalls(), beforeClose, 'closed navigator cannot open the file manager');
    await chooseConversationAction(page, 'button[data-dock-tab="files"]');
    await page.locator('.rsi-file-dir-summary').first().waitFor();
    await reveal.waitFor();
    assert.equal(await catalogReads(), 1);
    assert.equal((await fileInspector.boundingBox()).width, 500);

    // 4. R14 + R10 + R20: Settings dialog preserves secret & focus across live refreshes, traps Tab, saves existing provider losslessly, supports Forget, and closes on Escape!
    assert.deepEqual(await page.evaluate(() => window.__E2E__.rpcLog.filter(({path}) =>
      /providers\/read|provider-credentials\/status|configuration\/plugins/.test(path))), []);
    await openSidebarSettings(page);
    await page.locator('dialog.rsi-modal[open]').waitFor({ state: 'visible' });
    assert.equal(await page.locator('[data-settings-tab="general"]').getAttribute('aria-selected'), 'true');
    assert.deepEqual(await page.evaluate(() => window.__E2E__.rpcLog.filter(({path}) =>
      /providers\/read|provider-credentials\/status/.test(path))), []);
    await page.locator('[data-settings-tab="models"]').click();

    // Edit existing `deepseek-prod` deployment (`R10`)
    await page.locator('button[data-action="edit-provider-deepseek-prod"]').click();
    const advBtn = page.locator('[data-section="provider-editor"] .rsi-models-fold-toggle', {
      hasText: locale === 'en' ? 'Advanced settings' : '高级设置',
    });
    if (await advBtn.getAttribute('aria-expanded') !== 'true') await advBtn.click();
    const secretField = page.locator('#rsi-prov-secret');
    const rowIdentity = page.locator('[data-deployment="deepseek-prod"] .rsi-models-row-identity');
    const keyHint = page.locator('[data-section="provider-editor"] .rsi-models-field').first().locator('p');
    for (const [kind, en, zh] of [
      ['unavailable','Key store unavailable','密钥存储不可用'],
      ['missing','API key missing','未配置 API 密钥'],
      ['configured','API key configured','API 密钥已配置'],
    ]) {
      await page.evaluate(kind => {
        const availability = kind === 'configured' ? {kind,source:{kind:'file'}} : {kind};
        const credentialByKey = kind ? {'deepseek:default':{availability,editable:kind!=='unavailable'}} : {};
        window.__E2E__.controller.setup.store.setState(s => ({...s, credentialByKey}));
      }, kind);
      const label = locale === 'en' ? en : zh;
      if (kind === 'configured') {
        assert.equal(await rowIdentity.locator('.rsi-models-cred-dot.is-configured').getAttribute('aria-label'), label);
        assert(await page.locator('[data-action="replace-credential"]').isVisible());
      } else {
        assert.ok((await rowIdentity.textContent()).includes(label));
        assert.equal(await secretField.isDisabled(), kind === 'unavailable');
      }
    }
    const nameField = page.getByRole('textbox',{name:locale === 'en' ? 'Key name' : '密钥名称',exact:true});
    const clearKey = page.locator('[data-action="unset-credential"]');
    const keyChecks = () => page.evaluate(() => window.__E2E__.rpcLog
      .filter(c => c.path.includes('provider-credentials/status/3')).map(c => c.req));
    const priorChecks = await keyChecks();
    assert(await clearKey.isVisible());
    await nameField.fill('  test-env  ');
    assert(await clearKey.isHidden());
    assert.deepEqual(await keyChecks(),priorChecks);
    await nameField.press('Tab');
    await keyHint.filter({hasText:'TEST_KEY_VARIABLE'}).waitFor();
    assert.equal(await nameField.inputValue(),'test-env');
    assert(await clearKey.isHidden());
    assert(await secretField.isEnabled());
    await nameField.fill('');
    assert(await clearKey.isVisible());
    await nameField.press('Tab');
    assert.equal(await nameField.inputValue(),'default');
    assert.deepEqual(await keyChecks(),[...priorChecks,[{provider:'deepseek',slot:'test-env'}]]);
    await page.locator('[data-action="replace-credential"]').click();
    await secretField.focus();
    assert.equal(await secretField.evaluate(el => el.dispatchEvent(new KeyboardEvent('keydown', {
      key: 'Escape', isComposing: true, bubbles: true, cancelable: true,
    }))), true);
    assert.equal(await page.locator('dialog.rsi-modal[open]').isVisible(), true);
    assert.equal(await secretField.evaluate(el => el.dispatchEvent(new KeyboardEvent('keydown', {
      key: 'Enter', ctrlKey: true, bubbles: true, cancelable: true,
    }))), true);
    await secretField.fill('sk-live-unwiped');
    await secretField.press('Control+/');
    const shortcuts = page.locator('dialog.rsi-shortcuts[open]');
    await shortcuts.waitFor();
    await shortcuts.getByRole('searchbox').press('Control+Comma');
    assert.equal(await shortcuts.isVisible(), true);
    assert.equal(await page.locator('dialog.rsi-modal[open]').isVisible(), true);
    await shortcuts.getByRole('searchbox').press('Control+/');
    await shortcuts.waitFor({state:'detached'});
    assert(await secretField.evaluate(el => el === document.activeElement));
    assert.equal(await secretField.inputValue(), 'sk-live-unwiped');
    await page.evaluate(() => {
      window.__savedDialog = document.querySelector('dialog.rsi-modal[open]');
      // Trigger live store refresh while user is typing in `#rsi-prov-secret`!
      window.__E2E__.controller.setup.store.setState(s => ({ ...s, lastDiagnostic: null }));
      window.__E2E__.controller.store.setState(s => ({ ...s, sessions: [...s.sessions] }));
    });
    const settingsPreserved = await page.evaluate(() => {
      const sec = document.getElementById('rsi-prov-secret');
      const dlg = document.querySelector('dialog.rsi-modal[open]');
      return {
        sameDialog: dlg === window.__savedDialog,
        activeIsSecret: document.activeElement === sec,
        secretVal: sec?.value,
      };
    });
    assert.equal(settingsPreserved.sameDialog, true);
    assert.equal(settingsPreserved.activeIsSecret, true);
    assert.equal(settingsPreserved.secretVal, 'sk-live-unwiped');

    const useDefault = page.getByRole('checkbox', {name: locale === 'en'
      ? 'Set first model as default for new conversations' : '将第一个模型设为新会话的默认模型'});
    await page.locator('[data-action="add-provider"]').click();
    assert.equal(await useDefault.isChecked(), false, 'preserve the existing default on Add Provider');
    if (await page.locator('[data-action="replace-credential"]').isVisible()) {
      await page.locator('[data-action="replace-credential"]').click();
    }
    assert.equal(await secretField.inputValue(), '');
    await secretField.fill('fixture-new-draft');
    await page.locator('button[data-action="edit-provider-deepseek-prod"]').click();
    await page.locator('[data-action="replace-credential"]').click();
    assert.equal(await secretField.inputValue(), '');
    await secretField.fill('fixture-uncommitted-key');
    await page.evaluate(() => { window.__E2E__.rejectProvider = true; });
    await page.locator('[data-action="save-provider"]').click();
    await page.getByRole('alert').filter({hasText:'Provider revision conflict'}).waitFor();
    if (await page.locator('[data-action="replace-credential"]').isVisible()) {
      await page.locator('[data-action="replace-credential"]').click();
    }
    assert.equal(await secretField.inputValue(), '');
    assert.equal(await page.evaluate(() => window.__E2E__.rpcLog.filter(c => c.path.includes('provider-credentials/set/3')).length), 0);
    await page.evaluate(() => { window.__E2E__.rejectProvider = false; });
    await secretField.fill('fixture-accepted-key');
    assert.equal(await useDefault.isChecked(), false);
    await useDefault.check();
    await page.locator('[data-action="toggle-model-row-0"]').click();
    assert.equal(await page.locator('#rsi-model-id-0').inputValue(), 'deepseek-reasoner');
    await page.locator('[data-action="add-model-row"]').click();
    await page.locator('#rsi-model-id-1').fill('__proto__');
    const advOpenBtn = page.locator('[data-section="provider-editor"] .rsi-models-fold-toggle', {
      hasText: locale === 'en' ? 'Advanced settings' : '高级设置',
    });
    if (await advOpenBtn.getAttribute('aria-expanded') !== 'true') await advOpenBtn.click();
    await page.locator('#rsi-prov-endpoint').fill('https://api.deepseek.com/');
    await page.evaluate(() => { window.__E2E__.providerSave = Promise.withResolvers(); });
    await page.locator('button[data-action="save-provider"]').click();
    await page.locator('[data-settings-tab="general"]').click();
    await page.locator('.rsi-font-toggle').click();
    const fontDraft = page.locator('#rsi-setting-textFontFamily');
    await fontDraft.fill('Uncommitted font');
    const fontEditor = await fontDraft.elementHandle();
    await page.evaluate(() => { window.__E2E__.providerSave.resolve(); delete window.__E2E__.providerSave; });
    await page.waitForFunction(() => window.__E2E__.rpcLog.some(c => c.path.includes('provider-credentials/set/3'))
      && !window.__E2E__.controller.setup.store.getSnapshot().busyOperation);
    assert.deepEqual(await fontEditor.evaluate(el => [el.isConnected, el === document.activeElement, el.value]),
      [true, true, 'Uncommitted font'], 'a completed model save preserves the open General editor');
    await fontEditor.dispose();
    await page.locator('[data-settings-tab="models"]').click();
    await page.locator('[data-section="provider-editor"]').waitFor({state:'hidden'});
    assert.deepEqual(await page.evaluate(() => window.__E2E__.rpcLog
      .filter(c => /providers\/replace|provider-credentials\/set/.test(c.path))
      .map(c => c.path.includes('providers/replace') ? 'provider' : 'key')), ['provider','provider','key']);
    const savedDep = JSON.parse(await page.evaluate(() =>
      JSON.stringify(window.__E2E__.rpcLog.findLast(c => c.path.includes('providers/replace/1')).req.deployments[0]),
    ));
    assert(Object.hasOwn(savedDep.config.language_models, '__proto__'));
    assert.equal(savedDep.config.language_models.__proto__.max_output_reserve_tokens, 8192);
    assert.deepEqual(savedDep.config.http_timeouts, { connect_ms: 5000, response_ms: 90000 });
    assert.equal(
      savedDep.config.language_models['deepseek-reasoner'].default_output_reserve_tokens,
      1200,
    );
    assert.deepEqual(savedDep.config.reasoning_efforts['deepseek-reasoner'], {
      supported: ['low', 'high'],
      default: 'high',
    });
    const setFieldsCountAfterEdit = await page.evaluate(
      () => window.__E2E__.rpcLog.filter(c => c.path.includes('settings/set_fields/2') && c.req.namespace === 'rsi.agent').length,
    );
    assert.equal(setFieldsCountAfterEdit, 0, 'saving the same default must not clear its effort');
    assert.equal(await page.evaluate(() => window.__E2E__.controller.setup.store.getSnapshot().defaultReasoningEffort), 'high');
    assert.equal(await page.evaluate(() => window.__E2E__.rpcLog.some(c => c.path.includes('session/select-model/1'))), false);

    // Tab wrap trap + Escape close (`R14`)
    await page.evaluate(() => {
      const focusables = Array.from(
        document.querySelectorAll('dialog.rsi-modal[open] button:not([disabled])'),
      );
      focusables.at(-1)?.focus();
    });
    await page.keyboard.press('Tab');
    const wrappedToFirst = await page.evaluate(() => {
      const dlg = document.querySelector('dialog.rsi-modal[open]');
      return dlg?.contains(document.activeElement) && document.activeElement?.getAttribute('data-action') === 'open-settings-file';
    });
    assert.equal(wrappedToFirst, true, 'Tab on last focusable element inside modal must wrap to first control');

    await page.keyboard.press('Escape');
    assert.equal(await page.locator('dialog.rsi-modal[open]').isHidden(), true, 'Escape must close Settings modal');
    const restoredOpener = await page.evaluate(
      () => document.activeElement?.getAttribute('data-action') === 'footer-menu',
    );
    assert.equal(restoredOpener, true, 'closing Settings must restore focus to opener button');

    await page.keyboard.press('Control+Comma');
    await page.locator('#rsi-setting-fontSize').press('Control+Comma');
    assert.equal(await page.locator('dialog.rsi-modal[open]').isVisible(), false,
      'the Settings binding must dismiss Settings from an editable control');
    assert.equal(await page.evaluate(() => document.activeElement?.dataset.action), 'footer-menu');

    await checkTeamIndicator(page, locale, false);
    await checkPlugins(page, locale, false);

    // 5. Two-level composer model control (no scope dropdown; follows selected model as default when allowed)
    const previousDescriptionCount = await page.evaluate(() =>
      window.__E2E__.rpcLog.filter(c => c.path.includes('models/describe/1')).length);
    const previousDefaultWrites = await page.evaluate(() =>
      window.__E2E__.rpcLog.filter(c => c.path.includes('settings/update')).length);
    assert.equal(await page.locator('[data-action="model-options"]').textContent(),
      locale === 'zh-CN' ? '选择模型' : 'Choose model');
    await page.locator('[data-action="model-options"]').click();
    assert.equal(await page.locator('.rsi-model-menu [role=status]').innerText(), 'offline');
    assert.equal(await page.locator('[data-action="select-effort"]').isHidden(), true);
    assert.equal(await page.locator('select[data-action="select-model-scope"]').count(), 0);
    const candidates = page.locator('.rsi-model-candidate');
    assert.equal(await page.locator('select[data-action="select-model"]').count(), 0);
    assert.equal(await candidates.and(page.locator('[aria-selected="true"]')).count(), 0);
    assert.equal(await page.evaluate(() =>
      window.__E2E__.rpcLog.filter(c => c.path.includes('models/describe/1')).length), previousDescriptionCount);
    const modelButton = page.locator('[data-action="model-options"]');
    await page.locator('.rsi-model-candidate[data-deployment="lab"][data-model="vendor/chat:v1"]').click();
    await page.waitForFunction(() =>
      window.__E2E__.rpcLog.some(c => c.path.includes('session/select-model/1')) &&
      window.__E2E__.controller.store.getSnapshot().sessionModelSelection?.model.model === 'vendor/chat:v1',
    );
    assert.deepEqual(await page.evaluate(() => window.__E2E__.rpcLog.findLast(c =>
      c.path.includes('session/select-model/1')).req.input.selection.model), {deployment:'lab',model:'vendor/chat:v1'});
    assert.equal(await page.evaluate(prev =>
      window.__E2E__.rpcLog.filter(c => c.path.includes('settings/update')).length >= prev, previousDefaultWrites), true);
    assert.equal(await modelButton.locator('.rsi-model-label > :first-child').textContent(), 'vendor/chat:v1');
    await modelButton.click();
    const effort = page.locator('[data-action="select-effort"]');
    await effort.waitFor({state:'visible'});
    assert.equal(await modelButton.textContent(), 'vendor/chat:v1 · high');
    await effort.click();
    const levels = page.locator('.rsi-model-menu [data-effort]');
    assert.equal(await levels.filter({hasText:'high'}).getAttribute('aria-checked'), 'true');
    await page.keyboard.press('Escape');
    assert(await effort.evaluate(el => el === document.activeElement));
    await effort.press('Enter');
    await page.locator('[data-effort="low"]').click();
    await page.waitForFunction(() =>
      window.__E2E__.rpcLog.findLast(c => c.path.includes('session/select-model/1'))?.req.input.selection.reasoning_effort === 'low' &&
      window.__E2E__.controller.store.getSnapshot().sessionModelSelection?.reasoning_effort === 'low',
    );
    assert.equal(await modelButton.textContent(), 'vendor/chat:v1 · low');
    assert.ok((await modelButton.getAttribute('aria-label')).endsWith('vendor/chat:v1 · low'));
    assert.equal(await candidates.count(), 0);

    const catalog = await page.evaluate(() => window.__E2E__.controller.setup.store.getSnapshot().configuredModels);
    await page.evaluate(() => {
      window.__E2E__.controller.setup.store.setState(s => ({...s, configuredModels:[], allowed:false}));
      window.__E2E__.controller.store.setState(s => ({...s, sessionModelUnavailableReason:'offline'}));
    });
    const trigger = page.locator('[data-action="model-options"]');
    await trigger.click();
    const menu = page.locator('.rsi-model-menu:popover-open');
    assert.equal(await menu.getByRole('status').textContent(), 'offline');
    assert.equal(await menu.getByRole('button').count(), 0);
    assert.equal(await menu.getByRole('combobox').count(), 0);
    await page.evaluate(() => window.__E2E__.controller.setup.store.setState(s => ({...s, allowed:true})));
    await menu.getByRole('button', {name:locale === 'en' ? 'Set up model' : '配置模型'}).click();
    assert.equal(await page.locator('dialog.rsi-modal[open] [role="tab"]:focus').getAttribute('data-settings-tab'), 'models');
    await page.keyboard.press('Escape');
    await trigger.evaluate(button => { if (document.activeElement !== button) throw Error('model picker lost focus'); });
    await page.evaluate(rows => window.__E2E__.controller.setup.store.setState(s => ({...s, configuredModels:rows})), catalog);

    // A bound browser picker streams 33 MiB and aborts the file on a length mismatch.
    await page.evaluate(() => {
      const {activeSessionId, historyLoaded} = window.__E2E__.controller.store.getSnapshot();
      window.__exportCapture = { bytes: 0, closed: false, aborted: false, activeSessionId, historyLoaded };
      window.showSaveFilePicker = (async () => {
        if (window.__exportCapture.activeSessionId) {
          window.__E2E__.controller.store.setState(s => ({...s, activeSessionId:"switched-while-choosing", historyLoaded:true}));
        }
        return {
          createWritable: async () => ({
            write: async chunk => {
              window.__exportCapture.bytes += chunk.byteLength;
            },
            close: async () => {
              window.__exportCapture.closed = true;
            },
            abort: async () => {
              window.__exportCapture.aborted = true;
            },
          }),
        };
      }).bind(window);
    });
    await chooseConversationAction(page, 'button[data-action="export-json"]');
    await page.waitForFunction(() => window.__exportCapture.closed === true);
    const validExportCapture = await page.evaluate(() => window.__exportCapture);
    assert.equal(validExportCapture.source, validExportCapture.activeSessionId);
    assert.equal(validExportCapture.bytes, 33 * 1024 * 1024);
    assert.equal(validExportCapture.aborted, false);
    assert.equal(await page.locator('.rsi-error-banner').isHidden(), true);

    await page.evaluate(() => {
      const {activeSessionId,historyLoaded} = window.__exportCapture;
      window.__E2E__.controller.store.setState(s => ({...s,activeSessionId,historyLoaded}));
      window.__exportCapture = { bytes: 0, closed: false, aborted: false };
      window.__E2E__.setExportMode('wrong_length');
    });
    await chooseConversationAction(page, 'button[data-action="export-markdown"]');
    await page.waitForFunction(() => window.__exportCapture.aborted === true);
    const corruptCapture = await page.evaluate(() => window.__exportCapture);
    assert.equal(corruptCapture.closed, false, 'incorrect total length must abort writable without closing');
    assert.equal(await page.locator('.rsi-error-banner').isVisible(), true);

    // 7. R19 + R7: Live `workspace-plugins/observe/1/stream` revocation & cross-workspace session click!
    assert.equal(await page.locator('[data-surface-id="ws_card_a"]').count(), 1);
    await page.evaluate(() => {
      const wsStream = window.__E2E__.streams.get(`ws:${window.__E2E__.wsA}`);
      wsStream.handlers.onItem({
        workspace_id: window.__E2E__.wsA,
        supported_location: true,
        plugins: [
          {
            plugin_id: 'ws_card_a',
            title: 'Workspace A Card',
            slot: 'transcript_card',
            kind: 'declarative',
            approval_state: 'disabled',
          },
        ],
      });
    });
    assert.equal(
      await page.locator('[data-surface-id="ws_card_a"]').count(),
      0,
      'observe/1 revocation must unmount workspace plugin card live',
    );

    // Re-approve via stream, then click Session B in sidebar (`R7`) -> Workspace switches to wsB and unmounts wsA plugin!
    await page.evaluate(() => {
      const wsStream = window.__E2E__.streams.get(`ws:${window.__E2E__.wsA}`);
      wsStream.handlers.onItem({
        workspace_id: window.__E2E__.wsA,
        supported_location: true,
        plugins: [
          {
            plugin_id: 'ws_card_a',
            title: 'Workspace A Card',
            slot: 'transcript_card',
            kind: 'declarative',
            content_sha256: 'a'.repeat(64),
            approval_state: 'approved',
            loaded: {
              workspace_id: window.__E2E__.wsA,
              plugin_id: 'ws_card_a',
              content_sha256: 'a'.repeat(64),
              slot: 'transcript_card',
              payload: {
                kind: 'declarative',
                view: { title: 'Workspace A Card', elements: [{ kind: 'text', text: 'Mounted in A' }] },
                actions: {},
              },
            },
          },
        ],
      });
    });
    assert.equal(await page.locator('[data-surface-id="ws_card_a"]').count(), 1);

    const olderSessions = page.locator('[data-action="page-sessions"]');
    await olderSessions.focus();
    await olderSessions.press('Enter');
    const olderSession = page.getByRole('button', {name:'A conversation from last week', exact:true});
    await olderSession.waitFor();
    assert.equal(await olderSession.evaluate(el => el === document.activeElement), true);
    assert.equal(await olderSessions.count(), 0);
    const secondGroup = page.locator('.rsi-workspace-group').filter({has:page.locator('[data-action="select-workspace"][data-workspace-id="' + await page.evaluate(() => window.__E2E__.wsB) + '"]')});
    const disclosure = secondGroup.locator('[data-action="toggle-workspace"]');
    if (await disclosure.getAttribute('aria-expanded') === 'false') await disclosure.press('Enter');
    // Non-current shared blank `extra_b_0` remains hidden until opened by New Session.
    assert.equal(await secondGroup.locator('.rsi-session-item').count(), 5);
    assert.equal(await secondGroup.locator('[data-session-id="extra_b_0"]').count(), 0);
    const unnamed = secondGroup.getByRole('button', {name:locale === 'en' ? 'Untitled' : '未命名', exact:true});
    assert.equal(await unnamed.getAttribute('aria-description'), 'extra_b_1');
    await secondGroup.locator('[data-action="more-in-workspace"]').press('Enter');
    assert.equal(await secondGroup.locator('.rsi-session-item').count(), 6);
    assert.equal(await secondGroup.locator('[data-session-id="extra_b_5"]').evaluate(el => el === document.activeElement), true);
    assert.equal(await page.locator('[data-surface-id="ws_card_a"]').count(), 1);
    const beforeSelection = await secondGroup.locator('[data-session-id="sess_b"]').elementHandle();
    await beforeSelection.click();
    assert.ok(await beforeSelection.evaluate(node => node.isConnected && document.activeElement === node));
    await page.waitForFunction(
      () => window.__E2E__.controller.store.getSnapshot().activeWorkspaceId === window.__E2E__.wsB,
    );
    assert.equal(
      await page.locator('[data-surface-id="ws_card_a"]').count(),
      0,
      'clicking recent session in Workspace B must immediately retire Workspace A plugins',
    );
    {
      // Workspace row omits the redundant window-draft pencil and exposes `...` menu + new-chat.
      assert.equal(await secondGroup.locator('[data-action=workspace-draft]').count(), 0);
      const actionsBtn = secondGroup.locator('[data-action="workspace-actions"]');
      const newChatBtn = secondGroup.locator('[data-action="new-workspace-session"]');
      assert.equal(await actionsBtn.count(), 1);
      assert.equal(await newChatBtn.count(), 1);
      assert.equal(await newChatBtn.locator('[data-icon="new-chat"]').count(), 1);
    }
    await page.setViewportSize({ width: 1440, height: 900 });
    await page.evaluate(() => {
      const { bridge } = window.__E2E__;
      bridge.isDesktop = true;
      const choices = [null, "/picked"];
      bridge.pickDirectory = async () => choices.shift();
    });
    const addWorkspace = page.locator('[data-action="add-workspace"]');
    await addWorkspace.click();
    const picker = page.locator('dialog.rsi-workspace-picker');
    const nativeFolder = picker.locator('[data-action="pick-native-directory"]');
    const openDir = picker.locator('.rsi-dir-footer-action.rsi-btn-primary');
    const editPath = async value => {
      await picker.locator('.rsi-dir-edit-zone').click();
      const input = picker.locator('.rsi-dir-path-input');
      await input.fill(value);
      await input.press('Enter');
    };
    const previousFolder = picker.getByRole('button', {name:'demo', exact:true});
    await previousFolder.waitFor();
    await nativeFolder.click();
    assert(await previousFolder.isVisible());
    assert(await openDir.isEnabled(), 'cancelling native chooser must not leave Open disabled');
    await nativeFolder.click();
    await page.waitForFunction(() =>
      window.__E2E__.rpcLog.some(c => c.path.endsWith('/directory-picker/list/2/read') && c.req.request.path === '/picked'));
    await editPath('/pending');
    await page.waitForFunction(() => Boolean(window.__E2E__.finishBrowse));
    if (await picker.locator('.rsi-dir-edit-zone').isVisible()) {
      await picker.locator('.rsi-dir-edit-zone').click();
    }
    const pathInput = picker.locator('.rsi-dir-path-input');
    await pathInput.fill('/typed');
    const aborted = await page.evaluate(() => {
      const fixture = window.__E2E__;
      fixture.finishBrowse();
      return fixture.browseSignal?.aborted ?? false;
    });
    assert.equal(await pathInput.inputValue(), '/typed');
    await page.setViewportSize({width:390,height:844});
    const shortTargets = await picker.locator('button:visible, input:visible, select:visible').evaluateAll(
      els => els.map(el => el.getBoundingClientRect().height).filter(h => h < 44));
    assert.deepEqual({aborted, shortTargets}, {aborted:true, shortTargets:[]});
    await page.keyboard.press('Escape');
    await page.keyboard.press('Escape');
    await picker.waitFor({state:'detached'});
    await page.evaluate(() => {
      const {bridge} = window.__E2E__;
      bridge.isDesktop = false;
      delete bridge.pickDirectory;
    });
    await page.setViewportSize({width:1440,height:900});
    await addWorkspace.click();
    await picker.waitFor({state:'visible'});
    await page.waitForFunction(() =>
      window.__E2E__.rpcLog.at(-1)?.path.endsWith('/directory-picker/list/2/read'));
    assert.equal(await picker.locator('[role="alert"]:visible').count(), 0);
    await picker.locator('select').selectOption('ssh');
    await picker.locator('input[name="sshTarget"]').fill('build-machine');
    await picker.locator('.rsi-dir-ssh-browse').click();
    await picker.getByRole('button', {name:'demo', exact:true}).click();
    await page.waitForFunction(() =>
      window.__E2E__.rpcLog.filter(c => c.path.endsWith('/directory-picker/list/2/read')).at(-1)?.req.request.path === '/srv/demo');
    assert.deepEqual(await page.evaluate(() => window.__E2E__.rpcLog.filter(c => c.path.endsWith('/directory-picker/list/2/read')).at(-1).req), {
      location:{kind:'ssh',target:'build-machine'}, request:{path:'/srv/demo'},
    });
    await openDir.click();
    await picker.waitFor({state:'detached'});
    assert.equal(await page.locator('[data-action="select-workspace"][aria-current]').getAttribute('data-workspace-id'), 'ws_extra');
    assert.equal(await page.locator('[data-action="add-workspace"]').evaluate(button =>
      button === button.ownerDocument.activeElement), true);
    const addWorkspaceControl = await page.locator('[data-action="add-workspace"]').elementHandle();
    await page.keyboard.press('Control+Alt+k');
    const search = page.locator('search.rsi-history-search');
    const query = search.getByRole('searchbox');
    assert.equal(await query.evaluate(el => el === document.activeElement && Boolean(el.closest('#rsi-navigation'))), true);
    assert.equal(await page.locator('.rsi-session-scroll').isVisible(), false);
    assert.equal(await page.locator('textarea[name="prompt"]').evaluate(el => !el.closest('[inert]')), true);
    await query.fill('EXTRA_B_1');
    await page.keyboard.press('Control+Alt+k');
    assert.equal(await query.inputValue(), 'EXTRA_B_1');
    const unnamedHit = search.locator('[data-history="recent"] [data-session-id="extra_b_1"]');
    assert.equal(await unnamedHit.textContent(), locale === 'en' ? 'Untitled' : '未命名');
    await query.evaluate(el => {
      el.dispatchEvent(new CompositionEvent('compositionstart', {bubbles:true}));
      el.value = '候';
      el.dispatchEvent(new InputEvent('input', {bubbles:true, isComposing:true}));
    });
    await new Promise(resolve => setTimeout(resolve, 350));
    assert.equal(await page.evaluate(() => window.__E2E__.rpcLog.some(c => c.req?.filter?.query === '候')), false);
    await query.evaluate(el => {
      el.value = 'delayed';
      el.dispatchEvent(new CompositionEvent('compositionend', {bubbles:true}));
    });
    await page.waitForFunction(() => typeof window.__E2E__.releaseTitleSearch === 'function');
    await query.fill('older');
    await search.getByRole('button', {name:'Older pinned conversation'}).waitFor({timeout:3000});
    assert.equal(await search.getByText('Missing pin').count(), 0);
    await search.locator('[data-action="more-conversations"]').click();
    await search.getByRole('button', {name:'Older saved conversation'}).waitFor();
    assert.equal(await search.getByRole('button', {name:'Older saved conversation'}).evaluate(el => el === document.activeElement), true);
    await page.evaluate(() => window.__E2E__.releaseTitleSearch());
    assert.equal(await search.getByRole('button', {name:'Stale conversation'}).count(), 0);
    assert.deepEqual(await page.evaluate(() => window.__E2E__.rpcLog.filter(c =>
      c.path.endsWith('/navigation/query/6/read') && c.req.filter.query === 'older').map(c => c.req.after)), [null, {token:'next-cut'}]);
    await query.fill('ssnb');
    assert.equal(await search.locator('[data-history="recent"] button').count(), 1);
    assert.equal(await search.locator('[data-history="recent"] button').textContent(), 'Session B');
    await page.evaluate(() => window.__E2E__.controller.store.setState(s => ({
      ...s, sessions:s.sessions.map(row => row.sessionId === 'sess_b' ? {...row,title:'Renamed during search'} : row),
    })));
    await query.fill('renamed during search');
    assert.deepEqual(await search.locator('[data-history="recent"] button').allTextContents(), ['Renamed during search']);
    const sessionOpener = page.locator('.rsi-session-item[data-session-id="sess_b"]');
    assert.equal(await sessionOpener.count(), 0);
    assert.equal(await addWorkspaceControl.evaluate(button => button.isConnected), false);
    await query.press('Enter');
    await search.getByText('indexed excerpt', {exact: true}).waitFor();
    await search.getByRole('button', {name:'External conversation'}).click();
    await search.getByText('Source-owned original', {exact: true}).waitFor();
    assert.equal(await search.locator('[data-history=recent]').isVisible(), false);
    await query.fill('paged query');
    await query.press('Enter');
    await search.getByRole('button', {name:locale === 'en' ? 'More results' : '更多结果'}).click();
    assert.equal(await search.locator('[data-history="messages"] mark').textContent(), 'page');
    const grouped = search.locator('[data-history="messages"] > div');
    assert.equal(await grouped.count(), 1);
    assert.equal(await grouped.locator('button[data-session-id="sess_b"]').count(), 1);
    assert.deepEqual(await grouped.locator('p').allTextContents(), ['indexed excerpt','second page']);
    if (process.env.RSI_WEB_REPORT) await page.screenshot({path:join(process.env.RSI_WEB_REPORT,'history-group-'+locale+'.png')});
    await search.locator('[data-action="index-history"]').click();
    await search.locator('[data-action="index-history"]').waitFor({state:'detached'});
    assert.equal(await search.locator('[data-history="messages"] > div').count(), 1);
    assert.deepEqual(await page.evaluate(() => window.__E2E__.rpcLog
      .filter(({path,req}) => path.endsWith("/history/search-stream/1/stream") && req?.query === 'paged query')
      .map(({req}) => [req.after, req.continuation])), [
      [null, null], [{after:'64'},null], [null,'resume-after-page-two'],
    ]);
    await query.press('Escape');
    await search.waitFor({state:'detached'});
    assert.equal(await addWorkspaceControl.evaluate(button =>
      button === button.ownerDocument.activeElement), true);
    await addWorkspaceControl.dispose();
    assert.deepEqual(pageErrors, []);

    assert.equal(await sessionOpener.textContent(), 'Renamed during search');
    const checkSidebarFocus = async row => {
      assert(await row.evaluate(el => {
        const box = el.getBoundingClientRect();
        return el === document.activeElement &&
          el.contains(document.elementFromPoint(box.x + box.width / 2, box.y + box.height / 2));
      }), 'a focused sidebar row must remain reachable in a short window');
    };
    await sessionOpener.focus();
    const beforeResize = page.viewportSize();
    await page.setViewportSize({width:1200, height:300});
    await page.evaluate(() => new Promise(requestAnimationFrame));
    await checkSidebarFocus(sessionOpener);
    await page.keyboard.press('Control+Alt+k');
    await query.waitFor();
    await query.evaluate(el => {
      el.dispatchEvent(new CompositionEvent('compositionstart', {bubbles:true}));
      el.value = 'EXTRA_B_1';
      el.dispatchEvent(new CompositionEvent('compositionend', {bubbles:true}));
      el.dispatchEvent(new InputEvent('input', {bubbles:true}));
    });
    await unnamedHit.focus();
    await checkSidebarFocus(unnamedHit);
    await query.focus();
    await page.setViewportSize(beforeResize);
    await page.evaluate(() => window.__E2E__.controller.store.setState(s => ({...s,sessions:[...s.sessions]})));
    await query.press('Escape');
    await search.waitFor({state:'detached'});
    assert.equal(await sessionOpener.evaluate(button => button === document.activeElement), true);

    await page.keyboard.press('Control+Alt+k');
    await query.fill('older');
    await search.locator('[data-action="more-conversations"]').click();
    const olderRow = page.locator('.rsi-session-item[data-session-id="old-id"]');
    assert.equal(await olderRow.count(), 0);
    await search.getByRole('button', {name:'Older saved conversation'}).click();
    await page.getByRole('heading', {level:1, name:'Older saved conversation'}).waitFor();
    assert.equal(await olderRow.textContent(), 'Older saved conversation');
    assert.equal(await olderRow.getAttribute('aria-current'), 'page');

    const { wsA, wsB, beforeCreates } = await page.evaluate(() => {
      const { controller, wsA, wsB, rpcLog } = window.__E2E__;
      controller.selectWorkspace(wsA, 'blank');
      return { wsA, wsB, beforeCreates: rpcLog.filter(r => r.path.includes('/session/create/')).length };
    });
    const blankWorkspace = page.getByRole('button', {name: locale === 'en' ? /^Choose workspace · / : /^选择工作区 · /});
    await blankWorkspace.waitFor({timeout:3000});
    const switcher = page.locator('.rsi-workspace-menu');
    assert.equal(await switcher.locator('button').count(), 0);
    const originals = await page.evaluate(() => {
      const {store} = window.__E2E__.controller;
      const original = store.getSnapshot().workspaces;
      store.setState(state => ({...state,workspaces:[
        ...original,
        ...['one','two'].map((dir,i) => ({name:'Docs', id:String(3+i).repeat(64),
          location:{kind:'local'},path:'/projects/'+dir+'/guides/docs'})),
        {name:'Docs',id:'5'.repeat(64),location:{kind:'ssh',target:'build-host'},path:'/projects/one/guides/docs'},
      ]}));
      return original;
    });
    for (const name of ['Docs · one/guides/docs', 'Docs · two/guides/docs', 'Docs · build-host']) {
      const heading = page.getByRole('group',{name,exact:true});
      await heading.getByRole('button',{name,exact:true}).waitFor({timeout:3000});
    }
    await blankWorkspace.press('Enter');
    const findWorkspace = switcher.getByRole('searchbox');
    await findWorkspace.waitFor();
    assert(await findWorkspace.evaluate(el => el === document.activeElement));
    assert.equal(await switcher.getByText('one/guides/docs',{exact:true}).count(),1);
    assert.equal(await switcher.getByText('two/guides/docs',{exact:true}).count(),1);
    assert.equal(await switcher.getByText('build-host',{exact:true}).count(),1);
    if (process.env.RSI_WEB_REPORT) await page.screenshot({path:join(process.env.RSI_WEB_REPORT,'workspace-choices-'+locale+'.png')});
    await findWorkspace.fill('/TWO/');
    assert.equal(await switcher.getByRole('button',{name:/Docs/}).count(),1);
    assert(await switcher.getByText('two/guides/docs',{exact:true}).isVisible());
    await findWorkspace.fill('build-h');
    assert.equal(await switcher.getByRole('button',{name:/Docs/}).count(),1);
    await findWorkspace.fill('missing');
    assert(await switcher.getByRole('status').isVisible());
    assert(await switcher.getByRole('button',{name:locale==='en'?'Add workspace':'添加工作区'}).isVisible());
    await findWorkspace.press('Escape');
    await switcher.waitFor({state:'hidden'});
    assert(await blankWorkspace.evaluate(el => el === document.activeElement));
    assert.equal(await switcher.locator('button').count(),0);
    await blankWorkspace.click();
    await findWorkspace.fill('two/guides');
    await findWorkspace.press('Enter');
    assert.equal(await blankWorkspace.textContent(),'Docs · two/guides/docs');
    await page.evaluate(workspaces => {
      const {controller,wsA} = window.__E2E__;
      controller.selectWorkspace(wsA,'blank');
      controller.store.setState(s => ({...s,workspaces}));
    },originals);
    const preset = page.locator('[data-action="choose-agent-preset"]');
    const presetReads = () => page.evaluate(() => window.__E2E__.rpcLog.filter(c => c.path.includes('/agent-presets/list/')).length);
    assert.equal(await presetReads(), 0);
    await preset.focus();
    await preset.press('Enter');
    const notesPreset = page.getByRole('button', {name:'Notebook',exact:true});
    await notesPreset.waitFor();
    assert.equal(await notesPreset.getAttribute('aria-description'), 'For taking notes');
    assert(await page.getByRole('button',{name:/broken · Invalid preset source/}).isDisabled());
    await page.keyboard.press('ArrowUp');
    assert(await notesPreset.evaluate(el => el === document.activeElement));
    await page.keyboard.press('Home');
    assert(await page.locator('[data-preset=""]').evaluate(el => el === document.activeElement));
    assert.equal(await page.locator('[data-preset=""]').getAttribute('aria-pressed'), 'true');
    await notesPreset.click();
    assert.equal(await preset.textContent(), 'Notebook');
    assert(await preset.evaluate(el => el === document.activeElement));
    await prompt.fill('Draft in workspace A');
    await blankWorkspace.click();
    await findWorkspace.fill('rpB');
    await findWorkspace.press('Enter');
    assert.equal(await blankWorkspace.getAttribute('value'), wsB);
    assert(await blankWorkspace.evaluate(el => el === document.activeElement));
    assert.equal(await preset.textContent(), locale === 'en' ? 'Default preset' : '默认预设');
    assert.equal(await page.evaluate(() => window.__E2E__.controller.store.getSnapshot().activeSessionId), null);
    assert.equal(await prompt.inputValue(), '');
    await prompt.fill('Draft in workspace B');
    await selectBlankWorkspace(page, wsA);
    assert.equal(await preset.textContent(), 'Notebook');
    await preset.click();
    await notesPreset.waitFor();
    assert.equal(await notesPreset.getAttribute('aria-pressed'), 'true');
    await page.keyboard.press('Escape');
    assert(await preset.evaluate(el => el === document.activeElement));
    assert.equal(await presetReads(), 2);
    assert.equal(await prompt.inputValue(), 'Draft in workspace A');
    await selectBlankWorkspace(page, wsB);
    assert.equal(await prompt.inputValue(), 'Draft in workspace B');
    assert.equal(await page.evaluate(() => window.__E2E__.rpcLog.filter(r => r.path.includes('/session/create/')).length), beforeCreates);
    await blankWorkspace.press('Enter');
    await page.locator('.rsi-workspace-menu').getByRole('searchbox').press('ArrowDown');
    await page.keyboard.press('End');
    await page.keyboard.press('Enter');
    await picker.waitFor();
    await page.keyboard.press('Escape');
    await picker.waitFor({state:'detached'});
    assert.equal(await blankWorkspace.getAttribute('value'), wsB);
    assert.equal(await blankWorkspace.evaluate(el => el === document.activeElement), true);

    await page.evaluate(() => window.__E2E__.controller.startNewSession(window.__E2E__.wsA));
    await page.waitForFunction(() => window.__E2E__.controller.localSessionWorkspace === '/repo/a/checkout');
    await page.keyboard.press('Control+Shift+O');
    await page.waitForFunction(() => window.__E2E__.rpcLog.filter(call =>
      call.path.endsWith('/directory-picker/open-app/1/mutation')).at(-1)?.req?.path === '/repo/a/checkout');
    assert.deepEqual((await appLaunches()).at(-1), {app_id:'vscode',path:'/repo/a/checkout'});
    assert.equal(await catalogReads(), 1);
    await page.evaluate(() => window.__E2E__.controller.selectWorkspace(null, "blank"));

    await page.evaluate(() => window.__E2E__.controller.store.setState(state => ({
      ...state, workspaces: [], sessions: [], entries: [], liveEntries: [],
      activeSessionId: null, historyLoaded: null, activeWorkspaceId: null, activeWorkspace: undefined,
    })));
    const choose = page.locator('[data-action="choose-workspace"]');
    assert.match(await prompt.getAttribute('placeholder'), locale === 'en' ? /workspace/ : /工作区/);
    await page.setViewportSize({ width: 390, height: 844 });
    await page.waitForFunction(() => window.__E2E__.app.dock.store.getSnapshot().isCompactViewport);
    await page.evaluate(() => window.__E2E__.app.dock.selectRightTab({kind:"builtin",tab:"files"}));
    const inspector = page.locator('#rsi-inspector');
    const dismiss = inspector.locator('[data-action="close-inspector"]');
    await dismiss.waitFor();
    assert(await choose.evaluate(el => Boolean(el.closest('[inert]'))));
    await dismiss.press('Enter');
    const tools = page.locator('.rsi-topbar [data-action="open-inspector"]');
    await tools.waitFor({timeout:3000});
    const header = page.locator('.rsi-topbar');
    assert.equal((await header.boundingBox()).height, 40);
    assert.equal(await header.locator('.rsi-seg-btn:visible').count(), 0);
    await tools.focus();
    await page.keyboard.press('Enter');
    await inspector.waitFor();
    assert(await tools.isHidden());
    assert(await header.evaluate(el => Boolean(el.closest('[inert]'))));
    assert.equal(await dismiss.evaluate(el => el === document.activeElement), true);
    await dismiss.press('Enter');
    await inspector.waitFor({state:'hidden'});
    assert.equal(await tools.evaluate(el => el === document.activeElement), true);
    const leftAction = await add.boundingBox();
    const rightAction = await send.boundingBox();
    assert(Math.abs(leftAction.y - rightAction.y) < 3, 'idle composer actions share a row at 390px');
    for (const width of [767, 768, 1023, 1024, 1440]) {
      await page.setViewportSize({ width, height: 900 });
      await page.waitForFunction(compact => window.__E2E__.app.dock.store.getSnapshot().isCompactViewport === compact, width < 768);
      const gap = await tools.evaluate(button => {
        const header = button.closest('.rsi-topbar');
        return header.getBoundingClientRect().right - button.getBoundingClientRect().right
          - parseFloat(getComputedStyle(header).paddingRight);
      });
      assert(Math.abs(gap) < 1, `Workspace tools moved away from the right edge at ${width}px by ${gap}px`);
    }
    await tools.click();
    await inspector.locator('[data-dock-strip-tab="files"][aria-selected="true"]').waitFor();
    await dismiss.click();
    await inspector.waitFor({state:'hidden'});
    await choose.click();
    await picker.getByRole('heading', {name: locale === 'en' ? 'Select Workspace Directory' : '选择工作区目录'}).waitFor();
    await page.keyboard.press('Escape');
    const compose = page.locator('textarea[name="prompt"]');
    await compose.fill('Keep my text while choosing a workspace');
    await page.locator('[data-action="send-prompt"]').click();
    await picker.locator('.rsi-dir-edit-zone').click();
    await picker.locator('.rsi-dir-path-input').fill('/new');
    await picker.locator('.rsi-dir-path-input').press('Enter');
    await picker.locator('.rsi-dir-footer-action.rsi-btn-primary:enabled').click();
    await picker.waitFor({state:'detached'});
    assert.equal(await compose.inputValue(), 'Keep my text while choosing a workspace');
    assert.equal(await choose.isVisible(), false);
    await page.evaluate(() => window.__E2E__.controller.selectSession("paged-fixture"));
    const earlier = page.getByRole('button', {name:locale === 'en' ? 'Load earlier messages' : '加载更早的消息'});
    await earlier.scrollIntoViewIfNeeded();
    const firstCurrent = page.locator('[data-entry-id="user-33"]');
    const before = await firstCurrent.boundingBox();
    await earlier.click();
    await page.locator('[data-entry-id="user-1"]').waitFor({state:'attached'});
    assert.equal(await earlier.isVisible(), false);
    assert(Math.abs((await firstCurrent.boundingBox()).y - before.y) <= 1);
    assert.equal(await page.locator('[data-entry-id="user-64"]').count(), 1);
    assert.deepEqual(pageErrors, []);

    await context.close();
  } finally {
    await browser.close();
    await new Promise(resolveClose => server.close(resolveClose));
  }
}

async function checkComposerControls(context, origin, locale) {
  const page = await context.newPage();
  try {
    await page.setViewportSize({width:1440, height:900});
    await page.goto(origin + '/workbench');
    await page.waitForFunction(() => Boolean(window.__E2E__));
    const prompt = page.locator('textarea[name=prompt]');
    const send = page.locator('[data-action="send-prompt"]');
    await prompt.fill('Unsent draft');
    assert(await send.isEnabled());
    await page.evaluate(() => {
      const {app:{slots}, controller} = window.__E2E__;
      const plugin = slots.forGeneration('controls@1', 'controls');
      window.__sends = [];
      controller.submitPrompt = async text => {
        window.__sends.push(text);
        return {};
      };
      window.__releaseInspector = plugin.register({
        slot:'conversation.composer.toolbar', id:'inspect', order:0,
        render(host) {
          const inspect = document.createElement('button');
          inspect.textContent = 'Inspect';
          inspect.onclick = () => { host.dataset.inspected = 'true'; };
          host.append(inspect);
        },
      });
    });
    const inspect = page.getByRole('button',{name:'Inspect', exact:true});
    await inspect.click();
    assert.equal(await inspect.evaluate(el => el.parentNode.dataset.inspected), 'true');
    assert.deepEqual(await page.evaluate(() => window.__sends), []);
    assert.equal(await prompt.inputValue(), 'Unsent draft');
    await inspect.evaluate(el => {
      const field = document.createElement('input');
      field.required = true;
      el.after(field);
    });
    await send.click();
    assert.deepEqual(await page.evaluate(() => window.__sends), ['Unsent draft']);
    await prompt.fill('Composed input');
    const composing = await prompt.evaluate(el => {
      const primary = /Mac|iPhone|iPad|iPod/i.test(navigator.platform) ? 'metaKey' : 'ctrlKey';
      const press = extra => el.dispatchEvent(new KeyboardEvent('keydown', {
        key: 'Enter', [primary]: true, bubbles: true, cancelable: true, ...extra,
      }));
      const allowed = [press({ isComposing: true }), press({ keyCode: 229 })];
      el.dispatchEvent(new CompositionEvent('compositionstart', { bubbles: true }));
      allowed.push(press({}));
      el.dispatchEvent(new CompositionEvent('compositionend', { bubbles: true }));
      allowed.push(press({}));
      el.dispatchEvent(new KeyboardEvent('keyup', { key: 'Enter', bubbles: true }));
      const before = el.value;
      const ordinaryEnter = press({});
      return { allowed, before, ordinaryEnter, sends:window.__sends };
    });
    assert.deepEqual(composing, {
      allowed:[true,true,true,true], before:'Composed input', ordinaryEnter:false,
      sends:['Unsent draft','Composed input'],
    });
    await page.evaluate(() => window.__releaseInspector());
    await prompt.fill('Keep editing');
    await page.evaluate(() => {
      const controls = window.__E2E__.app.slots.forGeneration('buttons@1', 'buttons');
      window.__mounts = [];
      window.__release = {};
      for (const [name, label] of [
        ['header.leading','A'], ['session.header.utilities','B'], ['session.header.corner','C'],
        ['input.left','D'], ['input.right','E'], ['input.overlay','F'],
      ]) {
        window.__release[label] = controls.register({
          slot:'conversation.' + name, id:label, order:0,
          render(host, ctx) {
            const button = document.createElement('button');
            button.className = 'rsi-btn-ghost';
            button.setAttribute('aria-label', 'Inspect ' + label);
            button.textContent = label;
            if (label === 'F') button.style.cssText = 'position:absolute; right:12px; top:4px';
            button.onclick = () => { button.dataset.clicked = String(ctx.isActionValid()); };
            host.append(button);
            window.__mounts.push({label, ctx});
          },
        });
      }
    });
    const button = label => page.getByRole('button', {name:'Inspect ' + label, exact:true});
    for (const width of [1440,390,320]) {
      await page.setViewportSize({width, height:844});
      for (const label of 'ABCDEF') {
        await button(label).click({timeout:3500});
        assert.equal(await button(label).getAttribute('data-clicked'), 'true');
        assert(await button(label).evaluate(el => {
          if (!matchMedia('(pointer:coarse)').matches) return true;
          const {x,width,height} = el.getBoundingClientRect();
          return width >= 44 && height >= 44 && x >= 0 && x + width <= innerWidth;
        }), 'touch target ' + label + ' at ' + width);
      }
      assert(await send.evaluate(el => {
        const {x,y,width,height} = el.getBoundingClientRect();
        return x >= 0 && x + width <= innerWidth && el.contains(document.elementFromPoint(x + width/2,y + height/2));
      }), 'extensions leave Send reachable at ' + width);
      assert(await page.locator('.rsi-conversation-identity h1').evaluate(el => el.clientWidth >= 40),
        'extensions leave a readable title at ' + width);
      assert.equal(await prompt.inputValue(), 'Keep editing');
      if (process.env.RSI_WEB_REPORT) await page.screenshot({path:join(process.env.RSI_WEB_REPORT,`composer-controls-${width}-${locale}.png`)});
    }
    assert.deepEqual(await page.evaluate(() => window.__sends), ['Unsent draft','Composed input']);
    await page.evaluate(() => window.__E2E__.controller.selectSession('sess_b'));
    assert.deepEqual(await page.evaluate(() => window.__mounts.map(({label,ctx}) =>
      [label, ctx.sessionId, ctx.isActionValid()]).sort()),
      [['A', null, true], ...Array.from('BCDEF', label =>
        [[label,'sess_a',false],[label,'sess_b',true]]).flat()].sort());
    await button('D').focus();
    await page.evaluate(() => window.__release.D());
    assert(await prompt.evaluate(el => el === document.activeElement));
    await button('C').focus();
    await page.evaluate(() => window.__release.C());
    assert(await page.locator('.rsi-tools-trigger').evaluate(el => el === document.activeElement));
    await page.evaluate(() => window.__E2E__.controller.selectWorkspace(window.__E2E__.wsA, 'blank'));
    assert(await button('A').isVisible());
    assert.deepEqual(await page.evaluate(() => window.__mounts.filter(({ctx}) =>
      ctx.isActionValid()).map(({label}) => label)), ['A']);
    await button('A').focus();
    await page.evaluate(() => window.__release.A());
    assert(await page.locator('[data-action="open-inspector"]').evaluate(el => el === document.activeElement));
  } finally {
    await page.close();
  }
}

async function checkContributedViews(context, origin, locale) {
  const page = await context.newPage();
  try {
    await page.setViewportSize({width:1440, height:900});
    await page.goto(origin + '/workbench');
    const prompt = page.locator('textarea[name=prompt]');
    await prompt.fill('Unsent notes');
    const chat = page.locator('#rsi-tab-chat');
    const alt = page.getByRole('tab', {name:'Notes', exact:true});
    const notes = page.getByRole('textbox', {name:'Editor'});
    const more = page.locator('[data-action=more-views]');
    await page.evaluate(() => {
      const plugin = window.__E2E__.app.slots.forGeneration('extra@1','extra');
      window.__retireTitle = plugin.register({
        slot:'conversation.session.header.lineage', id:'lineage', order:1,
        render(host, ctx) {
          window.__titleContext = ctx;
          const button = document.createElement('button');
          button.textContent = '+';
          button.className = 'rsi-btn-ghost';
          button.setAttribute('aria-label', 'Related to ' + ctx.props.displayTitle);
          button.dataset.current = ctx.props.lineageSessionId;
          host.append(button);
        },
      });
      window.__views = [];
      window.__retireNotes = plugin.register({
        slot:'conversation.view', id:'notes', title:'Notes', order:4,
        render(host, ctx) {
          const input = document.createElement('textarea');
          input.className = 'rsi-input';
          input.setAttribute('aria-label', 'Editor');
          const back = document.createElement('button');
          back.className = 'rsi-btn-ghost';
          back.textContent = 'Show chat';
          back.onclick = () => ctx.props.openView('chat');
          host.append(input, back);
          window.__views.push(ctx);
        },
      });
      window.__addPeer = () => plugin.register({
        slot:'conversation.view', id:'activity', title:'Activity', order:5,
        render(host) { host.textContent = 'Activity log'; },
      });
    });
    const related = page.getByRole('button',{name:'Related to Session A'});
    assert(await related.evaluate(el => el.getBoundingClientRect().left -
      document.querySelector('.rsi-session-rename').getBoundingClientRect().right < 32),
      'lineage remains adjacent to the conversation title');
    assert.equal(await related.getAttribute('data-current'), 'sess_a');
    await page.evaluate(() => {
      const slots = window.__E2E__.app.slots;
      const plugin = slots.forGeneration('jump@1','jump');
      window.__removeJump = plugin.register({
        slot:'conversation.view', id:'jump', title:'Jump', order:7,
        render(host, ctx) {
          window.__jump = ctx;
          ctx.props.openView('chat');
        },
      });
    });
    await page.getByRole('tab',{name:'Jump',exact:true}).click();
    assert(await page.locator('.rsi-transcript').isVisible(), 'a view may redirect while mounting');
    assert(await page.evaluate(() => !window.__jump.isActionValid()));
    await page.evaluate(() => window.__removeJump());
    assert.equal(await page.evaluate(() => window.__views.length), 0);
    assert(!(await more.isVisible()));
    const validTargets = () => page.locator('.rsi-view-navigation [aria-controls]').evaluateAll(controls =>
      controls.every(button => document.getElementById(button.getAttribute('aria-controls')) !== null));
    assert(await validTargets(), 'a hidden view has no mounted panel');
    await chat.press('End');
    assert(await alt.evaluate(el => el === document.activeElement && el.ariaSelected === 'true'));
    assert(await validTargets());
    await notes.fill('keep');
    const input = await notes.elementHandle();
    await page.evaluate(() => { window.__removePeer = window.__addPeer(); });
    assert(await input.evaluate(el => el.isConnected && el === document.activeElement && el.value === 'keep'));
    await page.getByRole('button',{name:'Show chat'}).click();
    assert.equal(await notes.count(), 0);
    assert(await page.evaluate(() => !window.__views[0].isActionValid()));
    assert.equal(await prompt.inputValue(), 'Unsent notes');
    await page.evaluate(() => {
      const plugin = window.__E2E__.app.slots.forGeneration('pin@1','pin');
      window.__retireMore = plugin.register({
        slot:'conversation.session.header.views.actions', id:'pin', order:0,
        render(host, ctx) {
          window.__menuContext = ctx;
          const {entries, onOpen, onPinnedChange} = ctx.props;
          for (const {id,label,pinned} of entries) {
            const button = document.createElement('button');
            button.textContent = label;
            button.onclick = () => onOpen(id);
            const pin = document.createElement('button');
            pin.textContent = (pinned ? 'Hide ' : 'Show ') + label;
            pin.onclick = () => onPinnedChange(id, !pinned);
            const row = document.createElement('div');
            row.style.display = 'flex';
            row.style.justifyContent = 'space-between';
            button.className = pin.className = 'rsi-btn-ghost';
            row.append(button, pin);
            host.append(row);
          }
        },
      });
    });
    await page.setViewportSize({width:390, height:844});
    await alt.waitFor({state:'hidden'});
    await more.click();
    const openNotes = page.getByRole('button',{name:'Notes',exact:true});
    await openNotes.waitFor();
    if (process.env.RSI_WEB_REPORT) await page.screenshot({path:join(process.env.RSI_WEB_REPORT,`folded-views-${locale}.png`)});
    await page.getByRole('button',{name:'Hide Notes'}).click();
    await more.click();
    assert(await page.getByRole('button',{name:'Show Notes'}).isVisible());
    await openNotes.click();
    await notes.waitFor();
    assert((await more.getAttribute('aria-label')).includes('Notes'));
    await page.evaluate(() => window.__menuContext.props.onOpen('activity'));
    assert(await notes.isVisible(), 'a closed menu cannot switch views');
    await page.setViewportSize({width:1440, height:900});
    await page.getByRole('tab',{name:'Activity'}).waitFor();
    assert(!(await alt.isVisible()), 'the explicit pin choice survives a resize');
    await more.click();
    await page.getByRole('button',{name:'Show Notes'}).click();
    await alt.waitFor();
    await notes.focus();
    if (process.env.RSI_WEB_REPORT) await page.screenshot({path:join(process.env.RSI_WEB_REPORT,`active-view-${locale}.png`)});
    await page.locator('[data-action=open-plugins]').click();
    assert(await page.evaluate(() => !window.__views.at(-1).isActionValid()), 'hiding a view retires its actions');
    await page.locator('[data-action=close-plugins]').click();
    await notes.waitFor();
    await notes.focus();
    await page.evaluate(() => window.__retireNotes());
    assert(await chat.evaluate(el => el === document.activeElement && el.ariaSelected === 'true'));
    assert.equal(await prompt.inputValue(), 'Unsent notes');
    await page.getByRole('tab',{name:'Activity'}).click();
    await page.evaluate(() => window.__E2E__.controller.selectSession('sess_b'));
    assert(await page.locator('.rsi-transcript').isVisible());
    assert(await page.evaluate(() => window.__views.every(ctx => !ctx.isActionValid())));
    await page.evaluate(() => {
      window.__removePeer();
      window.__retireTitle();
      window.__retireMore();
    });
    assert(!(await more.isVisible()));
    assert(await page.evaluate(() => !window.__titleContext.isActionValid()));
  } finally {
    await page.close();
  }
}

async function checkRowPreview(page, selected) {
  const tip = page.locator('[role=tooltip]:has([data-slot="sidebar.session.row.hover"])');
  const slot = "sidebar.session.row.hover";
  await page.evaluate(slot => {
    const {slots} = window.__E2E__.app;
    slots.forGeneration("details@1","details").register({
      slot, id:"details", order:0,
      render(host, ctx) {
        window.__details = ctx;
        host.textContent = "09:00 · " + ctx.props.sessionId;
      },
    });
  }, slot);
  await page.mouse.move(700, 200);
  await selected.hover();
  assert(await tip.isHidden());
  await tip.waitFor();
  assert.equal(await selected.getAttribute("aria-describedby"), await tip.getAttribute("id"));
  assert.equal(await selected.getAttribute("title"),null);
  assert.equal(await tip.innerText(), "Session 2\n/repo/2\n09:00 · browse-2");
  assert.equal(await page.evaluate(() => window.__details.sessionId), null);
  const archive = page.locator('[data-archive-session="browse-2"]');
  assert(await archive.evaluate(el => {
    const rect = el.getBoundingClientRect();
    return el.contains(document.elementFromPoint(rect.x + rect.width / 2, rect.y + rect.height / 2));
  }), "the preview must leave Archive reachable");
  await archive.hover();
  assert(await tip.isVisible());
  await tip.hover();
  assert(await tip.isVisible());
  if (process.env.RSI_WEB_REPORT) await page.screenshot({path:join(process.env.RSI_WEB_REPORT,`row-preview-${await page.evaluate(() => navigator.language)}.png`)});
  await page.keyboard.press("Escape");
  assert(await tip.isHidden());
  assert.equal(await selected.getAttribute("title"), "Session 2");
  assert.equal(await page.evaluate(() => window.__details.isActionValid()),false);
  await selected.dispatchEvent("pointerover", {pointerType:"touch"});
  assert.equal(await selected.getAttribute("title"), "Session 2");
  await selected.dispatchEvent("pointerover", {pointerType:"mouse",buttons:1});
  assert.equal(await selected.getAttribute("title"), "Session 2");
  await page.keyboard.press("Tab");
  await page.locator('[data-action="new-session"]').focus();
  await selected.dispatchEvent("pointerover", {pointerType:"mouse"});
  assert.equal(await selected.getAttribute("title"), null);
  await selected.focus();
  assert(await tip.isVisible(), "keyboard focus describes the row without a hover delay");
  await page.evaluate(() => window.__E2E__.app.slots.discardGeneration("details@1"));
  assert.equal(await page.evaluate(() => window.__details.isActionValid()),false);
  assert.equal(await selected.getAttribute("aria-describedby"), null);
  assert(await selected.evaluate(el => el === document.activeElement));
  assert.equal(await tip.count(),0);
}

async function checkPreviewLifetime(page) {
  const tip = page.locator('[role=tooltip]:has([data-slot="sidebar.session.row.hover"])');
  const selected = page.locator('.rsi-session-item[data-session-id="browse-2"]');
  const nav = page.locator('[data-action="toggle-navigation"]:visible');
  await page.setViewportSize({width:390, height:700});
  await nav.click();
  await page.evaluate(() => {
    const {slots} = window.__E2E__.app;
    slots.forGeneration("details@2","details").register({
      slot:"sidebar.session.row.hover", id:"details", order:0,
      render(host, ctx) {
        window.__details = ctx;
        host.textContent = "09:00 · " + "scheduled-".repeat(8) + ctx.props.sessionId;
      },
    });
  });
  await selected.hover();
  await tip.waitFor();
  const box = await tip.boundingBox();
  const row = await selected.boundingBox();
  assert(box.x >= 0 && box.y >= 0 && box.x + box.width <= 390 && box.y + box.height <= 700);
  assert(box.y >= row.y + row.height || box.y + box.height <= row.y);
  if (process.env.RSI_WEB_REPORT) await page.screenshot({path:join(process.env.RSI_WEB_REPORT,`narrow-preview-${await page.evaluate(() => navigator.language)}.png`)});
  await nav.click();
  assert.equal(await tip.count(),0);
  assert.equal(await page.evaluate(() => window.__details.isActionValid()),false);
  await nav.click();
  await page.locator('[data-action="session-view-options"]').click();
  await page.locator('[data-action="toggle-session-grouping"]').click();
  await page.evaluate(() => {
    const {controller, wsA} = window.__E2E__;
    controller.store.setState(s => ({...s, sessions:Array.from({length:3000}, (_, i) => ({
      workspaceId:wsA, sessionId:"browse-" + i, title:"Session " + i, lastActivityMs:4000-i, cwd:"/repo",
    }))}));
  });
  await selected.hover();
  await tip.waitFor();
  await page.locator('.rsi-session-scroll').evaluate(list => list.scrollTo(0,list.scrollHeight));
  await tip.waitFor({state:"detached"});
  assert.equal(await page.evaluate(() => window.__details.isActionValid()), false);
  await page.evaluate(() => {
    const {slots} = window.__E2E__.app;
    slots.discardGeneration("details@2");
    slots.forGeneration("details@3","details").register({
      slot:"sidebar.session.row.hover", id:"details", order:0,
      render(host, ctx) {
        window.__retired = ctx;
        slots.discardGeneration("details@3");
      },
    });
  });
  await page.keyboard.press("Tab");
  await page.locator('.rsi-session-item').last().focus();
  assert.equal(await page.evaluate(() => window.__retired?.isActionValid()), false);
  assert.equal(await tip.count(), 0);
  await page.evaluate(() => {
    const {slots} = window.__E2E__.app;
    const owner = slots.forGeneration("replace@1","replace");
    owner.register({
      slot:"contextMenu.content", id:"details", key:"session", order:0,
      render(host, ctx) {
        const action = document.createElement("button");
        action.setAttribute("role","menuitem");
        action.textContent = "Schedule";
        host.append(action);
        window.__recycled = ctx;
      },
    });
    owner.registerFactory("contextMenu.button", {
      render(host, ctx) {
        const trigger = document.createElement("button");
        trigger.dataset.external = ctx.props.target.value.sessionId;
        trigger.textContent = "…";
        trigger.setAttribute("aria-label", ctx.props.label);
        trigger.setAttribute("aria-haspopup", "menu");
        trigger.onclick = () => ctx.props.toggle(trigger);
        window.__factory = ctx;
        host.append(trigger);
      },
    });
  });
  const external = page.locator("button[data-external]").last();
  await external.click();
  const menu = page.locator(".rsi-context-menu:visible");
  await menu.getByRole("menuitem",{name:"Schedule"}).waitFor();
  await menu.getByRole("menuitem",{name:"Schedule"}).evaluate(action => {
    action.textContent = navigator.language === "en"
      ? "Schedule another check for this conversation tomorrow morning"
      : "安排明天上午再次检查此会话及其所有待处理任务";
  });
  const fits = await menu.evaluate(el => {
    const {left, top, right, bottom} = el.getBoundingClientRect();
    return left >= 0 && top >= 0 && right <= innerWidth && bottom <= innerHeight;
  });
  if (process.env.RSI_WEB_REPORT) await page.screenshot({path:join(process.env.RSI_WEB_REPORT,`grown-menu-${await page.evaluate(() => navigator.language)}.png`)});
  assert(fits, "a menu that grows after opening must remain inside the drawer viewport");
  const id = await external.getAttribute("data-external");
  assert.equal(await page.evaluate(() => window.__recycled.props.target.value.sessionId),id);
  await page.locator('.rsi-session-scroll').evaluate(list => list.scrollTo(0,0));
  await menu.waitFor({state:"hidden"});
  assert.equal(await page.evaluate(() => window.__recycled.isActionValid()),false);
  await page.evaluate(() => window.__E2E__.app.slots.discardGeneration("replace@1"));
  await page.evaluate(() => window.__factory.props.toggle(document.createElement("button")));
  assert(await menu.isHidden());
}

async function checkSessionMenu(page, row) {
  const menu = page.locator(".rsi-context-menu:visible");
  const custom = menu.getByRole("menuitem", {name:"Schedule for later"});
  const more = row.locator('..').locator('[data-factory="contextMenu.button"]');
  const focused = control => control.evaluate(el => el === document.activeElement);
  const active = () => page.evaluate(() => window.__E2E__.controller.store.getSnapshot().activeSessionId);
  assert.equal(await more.count(), 1);
  await page.evaluate(() => {
    const {slots} = window.__E2E__.app;
    const flash = slots.forGeneration("flash@1","flash");
    flash.registerFactory("contextMenu.button", {render() { slots.discardGeneration("flash@1"); }});
    flash.register({slot:"sidebar.workspaces.session.menu.item",id:"temporary",order:0,render() {}});
  });
  assert.equal(await more.count(), 1, "discard during installation restores the native menu trigger");
  await row.press("Shift+F10");
  assert(await menu.isVisible(), "the row must offer a keyboard menu");
  const rename = menu.locator('[data-menu-action="rename"]');
  assert(await focused(rename));
  assert(await menu.locator('[data-menu-action="fork"]').isVisible());
  assert(await menu.locator('[data-menu-action="copy-id"]').isVisible());
  await page.evaluate(() => {
    const {controller} = window.__E2E__;
    controller.renameTarget = async session => ({session, title:"title for " + session});
  });
  await rename.click();
  const dialog = page.locator(".rsi-rename-session");
  await dialog.locator("input").waitFor();
  assert.equal(await dialog.locator("input").inputValue(), "title for browse-2");
  await dialog.press("Escape");
  assert.equal(await active(), "browse-4");
  assert.equal(await row.getAttribute("aria-expanded"), null, "opening a context menu must not turn a leaf into a group");

  await page.evaluate(() => {
    const {slots} = window.__E2E__.app;
    const extra = slots.forGeneration("menu@1", "extras");
    extra.register({
      slot:"contextMenu.icon", key:"workspace.rename", id:"pen", order:0,
      render(host, ctx) { host.textContent = "✐"; window.__pen = ctx; },
    });
    extra.register({
      slot:"sidebar.workspaces.session.menu.item", id:"schedule", order:0,
      render(host, ctx) {
        const button = document.createElement("button");
        button.setAttribute("role","menuitem");
        button.textContent = "Schedule for later";
        button.onclick = ctx.props.dismiss;
        window.__schedule = ctx;
        host.append(button);
      },
    });
  });
  assert.equal(await more.getAttribute("aria-haspopup"), "menu");
  await more.click();
  assert.equal(await more.getAttribute("aria-expanded"), "true");
  assert.deepEqual(await page.evaluate(() => [
    window.__schedule.props.sessionId, window.__schedule.props.displayTitle,
    window.__schedule.sessionId, window.__pen.props.icon.key,
  ]), ["browse-2", "Session 2", null, "workspace.rename"]);
  await page.keyboard.press("ArrowDown");
  assert(await focused(menu.locator('[data-menu-action="mark-unread"]')));
  await page.keyboard.press("ArrowDown");
  assert(await focused(menu.locator('[data-menu-action="fork"]')));
  await page.keyboard.press("ArrowDown");
  assert(await focused(menu.locator('[data-menu-action="copy-id"]')));
  await page.keyboard.press("ArrowDown");
  if (await menu.locator('[data-menu-action="open-in"]').isVisible()) await page.keyboard.press("ArrowDown");
  assert(await focused(custom));
  await custom.hover();
  assert((await more.boundingBox()).width >= 24, "the open menu keeps its trigger visible");
  if (process.env.RSI_WEB_REPORT) await page.screenshot({path:join(process.env.RSI_WEB_REPORT,`session-menu-${await page.evaluate(() => navigator.language)}.png`)});
  await page.evaluate(() => { window.__prior = window.__schedule; });
  await custom.click();
  assert(await focused(more));
  assert.equal(await page.evaluate(() => window.__prior.isActionValid() || window.__pen.isActionValid()),false);

  await row.click({button:"right"});
  await page.evaluate(() => window.__prior.props.dismiss());
  assert(await custom.isVisible(), "a stale dismissal cannot close another menu");
  await page.evaluate(() => {
    const {slots} = window.__E2E__.app;
    slots.forGeneration("submenu@1","replace").register({
      slot:"contextMenu.content", key:"session", id:"details", order:-10,
      render(host, ctx) {
        const button = document.createElement("button");
        button.setAttribute("role","menuitem");
        button.textContent = ctx.props.target.kind + " " + ctx.props.target.value.sessionId;
        button.onclick = ctx.props.dismiss;
        window.__detailsMenu = ctx;
        host.append(button);
      },
    });
  });
  assert(await menu.getByRole("menuitem",{name:"session browse-2"}).isVisible());
  assert.equal(await page.evaluate(() => window.__schedule.isActionValid()), false);
  await page.evaluate(() => window.__E2E__.app.slots.discardGeneration("submenu@1"));
  assert(await custom.isVisible());
  await page.keyboard.press("Escape");
  assert(await focused(row));
  await more.click();
  await custom.focus();
  await page.evaluate(() => window.__E2E__.app.slots.discardGeneration("menu@1"));
  assert.equal(await more.count(),1);
  assert(await focused(rename));
  await page.keyboard.press("Escape");
  assert(await focused(more));
  assert(await menu.isHidden());
  assert.equal(await page.evaluate(() => window.__schedule.isActionValid()),false);
  assert.equal(await active(), "browse-4");
  await row.press("ContextMenu");
  assert(await menu.locator('[data-menu-action="archive"]').isVisible());
  await page.evaluate(() => window.__E2E__.controller.store.setState(s => ({...s,canArchive:false})));
  assert(await menu.isHidden(), "retiring Archive must also retire its menu");
  await page.evaluate(() => window.__E2E__.controller.store.setState(s => ({...s,canArchive:true})));
}

async function checkHistoryDemand(context, origin) {
  const page = await context.newPage();
  try {
    await page.setViewportSize({width:1440, height:900});
    await page.goto(origin + '/workbench');
    await page.waitForFunction(() => Boolean(window.__E2E__));
    const rows = page.locator('.rsi-session-item[data-session-id^="browse-"]');
    await page.locator('.rsi-session-item[data-session-id="sess_a"]').waitFor();
    await page.evaluate(() => {
      const {controller, wsA} = window.__E2E__;
      const sessions = Array.from({length:5}, (_, i) => ({
        workspaceId:wsA, sessionId:"browse-" + i, title:"Session " + i, cwd:"/repo/" + i,
      }));
      controller.store.setState(s => ({...s, sessions, activeSessionId:null, activeWorkspaceId:wsA}));
    });
    const reads = () => page.evaluate(() => window.__E2E__.rpcLog.filter(({req,path}) =>
      path.includes("/conversation-history/") && String(req.target).startsWith("browse-")).length);
    assert.equal(await rows.count(),5);
    for (let i = 0; i < 5; i++) await rows.nth(i).hover();
    const hover = await reads();
    for (let i = 4; i >= 0; i--) await rows.nth(i).focus();
    const focus = await reads();
    await rows.nth(1).dispatchEvent("pointerdown", {pointerType:"touch", button:0});
    await rows.nth(1).dispatchEvent("pointercancel", {pointerType:"touch"});
    await rows.nth(0).hover();
    await page.mouse.down();
    await page.mouse.move(700, 180);
    await page.mouse.up();
    const cancel = await reads();
    const selected = rows.nth(2);
    await selected.click({trial:true});
    const trial = await reads();
    await checkRowPreview(page, selected);
    assert.equal(await reads(), 0);
    await selected.click();
    const opened = id => page.waitForFunction(sessionId => {
      const s = window.__E2E__.controller.store.getSnapshot();
      return s.activeSessionId === sessionId && s.historyLoaded;
    }, id);
    await opened("browse-2");
    const open = await reads();
    await rows.nth(4).press("Enter");
    await opened("browse-4");
    const keyboard = await reads();
    console.info("directory history reads", JSON.stringify({hover, focus, cancel, trial, open, keyboard}));
    assert.deepEqual([hover, focus, cancel, trial, open, keyboard], [0,0,0,0,1,2]);
    await checkSessionMenu(page, selected);
    await checkPreviewLifetime(page);
    assert.equal(await reads(), 2);
  } finally { await page.close(); }
}

async function checkSidebarPanels(context, origin, locale, touch = false) {
  const page = await context.newPage();
  try {
    await page.setViewportSize({width:1440, height:900});
    await page.goto(origin + '/workbench');
    await page.waitForFunction(() => Boolean(window.__E2E__));
    const action = id => page.locator(`[data-action="${id}"]`);
    const more = action('more-panels');
    const pin = action('pin-schedules');
    const schedule = action('open-schedules');
    const nav = page.locator('[data-action="toggle-navigation"]:visible');
    const focused = control => control.evaluate(el => el === document.activeElement);
    const published = page.locator('.rsi-session-item[data-session-id="sess_a"]');
    await published.waitFor();
    const startButton = action("new-session");
    const originalIcon = await schedule.locator("svg").elementHandle();
    const checkTargets = async (...buttons) => {
      for (const button of buttons) {
        const {width, height} = await button.boundingBox();
        assert(width >= 44 && height >= 44, `panel target ${width} by ${height}`);
      }
    };
    await startButton.focus();
    await page.evaluate(() => {
      const {slots} = window.__E2E__.app;
      const plugin = slots.forGeneration("marks@1", "marks");
      slots.forGeneration("panels@1", "panels").register({
        slot:"sidebar.panellist", id:"tasks", order:0,
        render(host, ctx) {
          window.__panelGlyph = ctx;
          host.textContent = ctx.props.active ? "●" : "◷";
          host.style.fontSize = ctx.props.size + "px";
        },
      });
      plugin.register({
        slot:"sidebar.toggle.badge", id:"status", order:0,
        render(host, ctx) {
          host.textContent = "4";
          window.__railBadge = ctx;
        },
      });
      plugin.register({
        slot:"sidebar.session.action", id:"decorate", order:0,
        render(host, ctx) {
          const inner = document.createElement("div");
          host.dataset.wrap = String(ctx.props.wide);
          host.append(inner);
          ctx.renderChildren(inner);
          window.__sessionWrap = ctx;
        },
      });
      for (const [id, number] of [["tasks","2"],["plugins","3"]]) plugin.register({
        slot:"sidebar.panellist.trailing", id, order:0,
        render(host, {props:{wide,active}}) {
          host.textContent = wide ? number : "•";
          host.dataset.current = String(active);
        },
      });
      for (const place of ["leading","trailing"]) plugin.register({
        slot:"sidebar.session.row." + place, id:place, order:0,
        render(host) { host.textContent = place === "leading" ? "!" : "2"; },
      });
      plugin.register({
        slot:"sidebar.workspaces.session.row.action", id:"open", order:0,
        render(host, ctx) {
          const control = document.createElement('button');
          control.textContent = "+";
          control.setAttribute("aria-label", "Track " + ctx.props.displayTitle);
          control.onclick = () => { window.__tracked = ctx; };
          host.append(control);
          return () => { control.onclick = null; };
        },
      });
    });
    const glyph = schedule.locator('[data-slot="sidebar.panellist"]');
    const wrap = page.locator('[data-wrap]');
    assert.equal(await glyph.textContent(),"◷");
    assert.equal(await schedule.locator("svg").count(),0);
    const pluginIcon = action("open-plugins").locator("svg");
    assert(await pluginIcon.isVisible());
    assert.equal(await page.evaluate(() => {
      const {slots} = window.__E2E__.app;
      slots.forGeneration("alternative@1", "alternative").registerFactory("sidebar.panel.icon", {
        render(host, ctx) {
          host.textContent = ctx.props.id === "tasks" ? "T" : "P";
          if (ctx.props.id === "tasks") window.__alternative = ctx;
        },
      });
      return window.__panelGlyph.isActionValid();
    }), false);
    assert.equal(await glyph.innerText(), "T");
    assert(await glyph.isVisible());
    assert(await focused(startButton));
    assert.equal(await page.evaluate(() => {
      window.__E2E__.app.slots.discardGeneration("alternative@1");
      return window.__alternative.isActionValid();
    }), false);
    assert.equal(await glyph.innerText(),"◷");
    assert(await pluginIcon.isVisible());
    assert.equal(await wrap.getAttribute("data-wrap"),"true");
    assert(await focused(startButton), "wrapping keeps the active button");
    assert.deepEqual(await page.evaluate(() => window.__panelGlyph.props), {size:16,active:false});
    const mark = schedule.locator('[data-slot="sidebar.panellist.trailing"]');
    const pluginMark = action("open-plugins").locator('[data-slot="sidebar.panellist.trailing"]');
    assert.equal(await mark.textContent(), "2");
    assert.equal(await pluginMark.textContent(), "3");
    assert.equal(await schedule.getAttribute("aria-describedby"), await mark.getAttribute("id"));
    const start = published.locator('[data-slot="sidebar.session.row.leading"]');
    const end = published.locator('[data-slot="sidebar.session.row.trailing"]');
    await start.waitFor();
    await end.waitFor();
    await published.focus();
    const quick = page.getByRole("button", {name:"Track Session A"});
    if (touch) {
      assert(await page.evaluate(() => matchMedia("(pointer: coarse)").matches));
      assert(await end.isVisible());
      await checkTargets(schedule, pin, more);
      assert(await quick.evaluate(el => {
        const {x, y, width, height} = el.getBoundingClientRect();
        return width >= 44 && height >= 44 && el.contains(document.elementFromPoint(x + 22, y + 22));
      }));
    } else assert(await end.isHidden());
    await quick.focus();
    await quick.press("Enter");
    assert.deepEqual(await page.evaluate(() => window.__tracked.props), {sessionId:"sess_a",displayTitle:"Session A"});
    if (process.env.RSI_WEB_REPORT) await page.screenshot({path:join(process.env.RSI_WEB_REPORT,`marks-${touch ? 'touch-' : ''}${locale}.png`)});
    await nav.click();
    assert.equal(await page.evaluate(() => window.__tracked.isActionValid()), false);
    assert.equal(await mark.textContent(), "•");
    assert.deepEqual(await page.evaluate(() => window.__panelGlyph.props), {size:18,active:false});
    assert(await glyph.isVisible());
    assert.equal(await wrap.getAttribute("data-wrap"),"false");
    const badge = nav.locator('[data-slot="sidebar.toggle.badge"]');
    assert.equal(await badge.textContent(),"4");
    assert.equal(await nav.getAttribute("aria-describedby"), await badge.getAttribute("id"));
    if (touch) await checkTargets(schedule, more, startButton);
    if (process.env.RSI_WEB_REPORT) await page.screenshot({path:join(process.env.RSI_WEB_REPORT,`marks-rail-${touch ? 'touch-' : ''}${locale}.png`)});
    await nav.click();
    assert.equal(await page.evaluate(() => window.__railBadge.isActionValid()), false);
    await action("open-plugins").click();
    assert.equal(await pluginMark.locator("[data-current]").getAttribute("data-current"),"true");
    await action("close-plugins").click();
    assert.equal(await pluginMark.locator("[data-current]").getAttribute("data-current"),"false");
    await published.focus();
    await quick.focus();
    await quick.press("Enter");
    assert.equal(await page.evaluate(() => window.__tracked.isActionValid()), true);
    assert.equal(await page.evaluate(() => {
      window.__E2E__.app.slots.discardGeneration("panels@1");
      window.__E2E__.app.slots.discardGeneration("marks@1");
      return window.__tracked.isActionValid();
    }), false);
    assert(await focused(published));
    assert.equal(await start.count() + await end.count() + await quick.count(), 0);
    assert(await originalIcon.isVisible(), "the launcher restores its original glyph");
    assert.equal(await wrap.count(),0);
    assert.equal(await page.evaluate(() => window.__sessionWrap.isActionValid() || window.__panelGlyph.isActionValid()), false);
    if (touch) return;
    await pin.focus();
    await pin.press('Enter');
    assert(await focused(more));
    assert(await schedule.isHidden());
    assert(await action('open-plugins').isVisible());
    await nav.click();
    const launcherFill = () => more.evaluate(button => getComputedStyle(button).backgroundColor);
    const closedFill = await launcherFill();
    await more.press('Enter');
    assert(await focused(schedule));
    await schedule.hover();
    assert.notEqual(await launcherFill(), closedFill, 'open launcher stays highlighted over its menu');
    await schedule.press('End');
    assert(await focused(action('draft-plugin')));
    await action('draft-plugin').press('ArrowDown');
    assert(await focused(schedule));
    await schedule.press('ArrowUp');
    assert(await focused(action('draft-plugin')));
    await action('draft-plugin').press('Home');
    await schedule.press('ArrowDown');
    assert(await focused(pin));
    const menu = page.getByRole('menu', {name:await more.getAttribute('aria-label')});
    assert.equal(await menu.getByRole('menuitem').count(), 4);
    const groupLine = menu.getByRole('separator');
    assert.equal(await groupLine.count(), 1, 'hidden launchers form a distinct group');
    const menuFill = await menu.evaluate(el => {
      const mat = el.querySelector(".rsi-menu-material") ?? el;
      const style = getComputedStyle(mat);
      if (!style.backgroundColor.startsWith("rgba")) return style.backgroundColor;
      if (!style.backdropFilter.includes("blur(40px)")) throw Error("unfiltered sidebar text");
      const [r,g,b,a] = style.backgroundColor.match(/[\d.]+/g).map(Number);
      const base = getComputedStyle(document.querySelector(".rsi-pane-left")).backgroundColor.match(/[\d.]+/g).map(Number);
      return "rgb(" + [r,g,b].map((value,i) => Math.round(value*a + base[i]*(1-a))).join(",") + ")";
    });
    assert.match(menuFill, /^rgb\(\d+,\s*\d+,\s*\d+\)$/);
    await page.emulateMedia({contrast:"more"});
    assert.match(await menu.evaluate(el => getComputedStyle(el.querySelector(".rsi-menu-material") ?? el).backgroundColor), /^rgb\(/);
    await page.emulateMedia({contrast:"no-preference"});
    const labelColor = await schedule.evaluate(el => getComputedStyle(el).color);
    assert(colorContrast(labelColor, menuFill) >= 4.5, labelColor + ' on ' + menuFill);
    assert((await groupLine.boundingBox()).height >= 1, 'the separator must paint at 1x');
    await pin.press('Home');
    assert.equal(await pin.getAttribute('aria-label'), locale === 'en'
      ? 'Pin Automation tasks to sidebar' : '将「自动化任务」固定到侧栏');
    if (process.env.RSI_WEB_REPORT) {
      await mkdir(process.env.RSI_WEB_REPORT, {recursive:true});
      await page.screenshot({path: join(process.env.RSI_WEB_REPORT, `sidebar-more-${locale}.png`)});
    }
    await schedule.press('Escape');
    assert(await focused(more));
    await more.press('Enter');
    await schedule.press('Shift+Tab');
    assert(await menu.isHidden() && await focused(more), 'Shift+Tab dismisses More to its launcher');
    await more.click();
    await schedule.press('ArrowDown');
    await pin.press('Tab');
    assert(await focused(schedule));
    await more.press('Enter');
    assert.equal(await groupLine.count(), 0);
    assert(await focused(action('browse-plugins')));
    await action('browse-plugins').press('Escape');
    await nav.click();
    await pin.click();
    await page.setViewportSize({width:390, height:844});
    await more.waitFor({state:'hidden'});
    const opener = await nav.elementHandle();
    await nav.click();
    const drawer = page.locator('#rsi-navigation');
    assert.equal((await drawer.boundingBox()).width, 280);
    await page.setViewportSize({width:300, height:844});
    assert.equal((await drawer.boundingBox()).width, 252);
    await page.setViewportSize({width:390, height:844});
    await more.click();
    const choices = page.locator('.rsi-panel-choices:not([hidden])');
    const popup = await choices.boundingBox();
    assert.equal(popup.width, 288);
    const strokes = await choices.evaluate(menu => [document.body, document.querySelector('.rsi-composer'), menu].map(el => {
      const style = getComputedStyle(el);
      return {
        color:style.getPropertyValue('--rsi-elevation-stroke-color').trim(),
        stroke:style.getPropertyValue('--rsi-elevation-stroke').trim(),
      };
    }));
    assert.equal(new Set(strokes.map(s => s.color)).size, 3);
    assert(strokes.every(s => s.stroke.endsWith(s.color)), JSON.stringify(strokes));
    const anchor = await more.boundingBox();
    assert.equal(popup.y, anchor.y + anchor.height + 4);
    await schedule.click();
    assert(await focused(page.locator('#rsi-schedules-title')));
    const panel = page.locator('#rsi-main-panel');
    const panelNav = panel.locator('[data-action="toggle-navigation"]');
    assert(await opener.evaluate(el => !!el.closest('#rsi-main-panel')),
      'the drawer opener follows the active header');
    await action('filter-paused').click();
    await panel.getByRole('searchbox', {name:locale === 'en' ? 'Search automation tasks' : '搜索自动化任务'}).fill('unmatched');
    await panelNav.click();
    assert(await focused(drawer.locator('[data-action="toggle-navigation"]')));
    assert(await panel.evaluate(el => el.inert));
    await drawer.locator('[data-action="toggle-navigation"]').click();
    assert(await focused(panelNav));
    assert.equal(await panel.getByRole('searchbox').inputValue(), 'unmatched');
    assert.equal(await action('filter-paused').getAttribute('aria-pressed'), 'true');
    await action('close-schedules').click();
    if (!await more.isVisible()) await nav.click();
    await more.click();
    await action('browse-plugins').click();
    assert(await focused(page.locator('#rsi-plugins-title')));
    assert(await opener.evaluate(el => !!el.closest('#rsi-main-panel')));
    await action('close-plugins').click();
    assert(await opener.evaluate(el => !!el.closest('.rsi-topbar')));
    await opener.dispose();
    const prompt = page.locator('textarea[name="prompt"]');
    await page.evaluate(() => window.__E2E__.controller.selectWorkspace(window.__E2E__.wsA, 'blank'));
    await prompt.fill('Existing draft');
    await nav.click();
    await more.click();
    await schedule.click();
    await panel.getByRole('button', {name:locale === 'en' ? 'Create in a session' : '在会话中创建', exact:true}).click();
    assert.equal(await prompt.inputValue(), 'Existing draft\n\n' + (locale === 'en' ? 'Schedule a task to ' : '请安排一个自动化任务，'));
    assert(await focused(prompt));
    await prompt.fill('Existing draft');
    await nav.click();
    await more.click();
    await page.keyboard.press('End');
    await page.keyboard.press('Tab');
    assert(await focused(prompt));
    assert.equal(await prompt.inputValue(), 'Existing draft\n\n' + (locale === 'en'
      ? 'Create an RSIversi workspace plugin.' : '创建一个 RSIversi 工作区插件。'));
    await page.reload();
    await page.waitForFunction(() => Boolean(window.__E2E__));
    await nav.click();
    assert(await schedule.isVisible());
    const pinName = locale === 'en' ? 'Move reminders' : '移动提醒';
    await page.evaluate(pinName => {
      const slots = window.__E2E__.app.slots;
      const registrar = slots.forGeneration('panel-actions@1', 'notebook');
      const probe = window.__panelAction = {mounts:0, cleanups:0};
      registrar.register({id:'toggle-pin', slot:'sidebar.panellist.actions', order:10, render(host, ctx) {
        probe.mounts++;
        probe.ctx = ctx;
        const button = document.createElement('button');
        button.setAttribute('role', 'menuitem');
        button.textContent = pinName;
        button.onclick = () => {
          const [entry] = ctx.props.entries;
          ctx.props.onDismiss();
          ctx.props.onPinnedChange(entry.id, !entry.pinned);
        };
        host.append(button);
        return () => { probe.cleanups++; };
      }});
    }, pinName);
    assert.equal(await page.evaluate(() => window.__panelAction.mounts), 0);
    await more.click();
    const togglePin = menu.getByRole('menuitem', {name:pinName});
    await page.keyboard.press('End');
    assert(await focused(togglePin));
    assert.deepEqual(await page.evaluate(() => {
      const {ctx} = window.__panelAction;
      const {id, label, pinned} = ctx.props.entries[0];
      return [ctx.sessionId, id, label, pinned, ctx.isActionValid()];
    }), [null, 'tasks', await schedule.getAttribute('aria-label'), true, true]);
    await page.evaluate(() => {
      const probe = window.__panelAction;
      probe.removePeer = window.__E2E__.app.slots.register({pluginId:'peer', id:'open', order:0,
        slot:'sidebar.panellist.actions', render(host, ctx) {
          for (let i = 0; i < 24; ++i) {
            const action = document.createElement('button');
            action.setAttribute('role', 'menuitem');
            action.textContent = 'Plugin action ' + i;
            host.append(action);
          }
          const button = document.createElement('button');
          button.setAttribute('role', 'menuitem');
          button.textContent = 'Open reminders';
          button.onclick = () => ctx.props.onOpen('tasks');
          host.append(button);
        },
      });
    });
    assert(await focused(togglePin), 'adding an earlier menu action kept the focused item mounted');
    await page.setViewportSize({width:390, height:430});
    await page.keyboard.press('Home');
    await page.keyboard.press('End');
    assert(await togglePin.evaluate(button => {
      const box = button.getBoundingClientRect();
      return button.contains(document.elementFromPoint(box.x + box.width / 2, box.y + box.height / 2));
    }), 'the last contributed action must stay reachable after shrinking the viewport');
    await page.setViewportSize({width:390, height:844});
    await togglePin.evaluate(button => button.setAttribute('aria-disabled', 'true'));
    await page.keyboard.press('Tab');
    assert(await focused(more) && await schedule.isVisible(), 'a disabled action closes without changing the pin');
    assert.deepEqual(await page.evaluate(() => {
      const {ctx, mounts, cleanups} = window.__panelAction;
      return [ctx.isActionValid(), mounts, cleanups];
    }), [false, 1, 1]);
    const retired = await page.evaluateHandle(() => window.__panelAction.ctx);
    await more.click();
    await retired.evaluate(ctx => ctx.props.onDismiss());
    await retired.dispose();
    assert(await menu.isVisible(), 'a previous opening cannot close this menu');
    await togglePin.focus();
    await togglePin.evaluate(button => {
      const modal = document.createElement("dialog");
      modal.id = "panel-editor";
      modal.append(document.createElement("input"));
      document.body.append(modal);
      button.onclick = () => {
        window.__panelAction.ctx.props.onDismiss();
        modal.dataset.opener = document.activeElement.dataset.action;
        modal.showModal();
      };
    });
    await page.keyboard.press("Enter");
    const modal = page.locator("#panel-editor");
    assert.equal(await modal.getAttribute("data-opener"), "more-panels");
    assert(await menu.isHidden() && await focused(modal.locator("input")));
    await page.keyboard.press("Escape");
    await modal.waitFor({state:"hidden"});
    assert(await focused(more),"a dialog opened on dismissal returns to More");
    await modal.evaluate(el=>el.remove());
    await more.click();
    await togglePin.click();
    assert(await schedule.isHidden());
    assert(await focused(more));
    await more.click();
    await togglePin.focus();
    await page.evaluate(() => {
      const {ctx} = window.__panelAction;
      window.__E2E__.app.slots.discardGeneration('panel-actions@1');
      ctx.props.onDismiss();
      ctx.props.onPinnedChange('tasks', true);
      ctx.props.onOpen('tasks');
    });
    assert(await menu.isVisible(), 'retired callbacks cannot dismiss the menu or navigate');
    assert(await menu.locator('[data-action=open-schedules]').isVisible(), 'a retired action cannot pin the launcher');
    assert.equal(await togglePin.count(), 0);
    assert(await focused(schedule), 'unloading the focused plugin must keep keyboard navigation in the menu');
    await page.keyboard.press('End');
    assert(await focused(menu.getByRole('menuitem', {name:'Open reminders'})));
    await page.keyboard.press('Enter');
    assert(await focused(page.locator('#rsi-schedules-title')));
    await page.evaluate(() => window.__panelAction.removePeer());
  } finally {
    await page.close();
  }
}

async function checkShortcutConflict(browser, origin, locale, userAgent) {
  const page = await browser.newPage({locale, userAgent, viewport:{width:1100,height:820}});
  try {
    await page.goto(origin + '/workbench');
    await page.waitForFunction(() => Boolean(window.__E2E__));
    const header = page.locator('.rsi-workspace-actions');
    const add = header.locator('[data-action="add-workspace"]');
    const search = header.locator('[data-action="search-history"]');
    const addName = locale === 'en' ? 'Add workspace' : '添加工作区';
    const searchName = locale === 'en' ? 'Search sessions' : '搜索会话';
    async function checkHint(button, name, key) {
      assert.equal(await button.getAttribute('aria-label'), name);
      assert.equal(await button.getAttribute('aria-keyshortcuts'), key ? 'Control+Alt+' + key : null);
      assert.equal(await button.getAttribute('title'), key ? name + ' (Ctrl + Alt + ' + key + ')' : name);
    }
    await checkHint(search, searchName, 'K');
    await checkHint(add, addName, 'O');
    const savedSearch = await search.elementHandle();
    const prompt = page.locator('textarea[name="prompt"]');
    await prompt.press('Control+Alt+b');
    const rail = page.locator('#rsi-navigation.is-rail [data-action="search-history"]');
    await checkHint(rail, searchName, 'K');
    assert(await rail.evaluate((current, previous) => current === previous, savedSearch));
    await prompt.press('Control+Alt+b');
    await prompt.press('Control+/');
    const dialog = page.locator('dialog.rsi-shortcuts[open]');
    const command = dialog.locator('[data-shortcut="search-history"]');
    await command.click();
    // A peer committed this binding after the editor opened, before its broadcast arrived.
    const initial = await page.evaluate(async () => {
      const dir = await navigator.storage.getDirectory();
      const file = await dir.getFileHandle('rsi-shortcuts.json',{create:true});
      const writer = await file.createWritable();
      const saved = JSON.stringify({'add-workspace':'Control+Alt+KeyJ'});
      await writer.write(saved);
      await writer.close();
      return saved;
    });
    await page.keyboard.press('Control+Alt+j');
    const status = dialog.locator('.rsi-shortcut-status');
    await status.filter({hasText:/\S/}).waitFor();
    assert.equal(await status.textContent(), locale === 'en' ? 'Already used by “Add workspace”' : '已被「添加工作区」占用');
    assert(await command.evaluate(el => el === document.activeElement && el.getAttribute('aria-pressed') === 'true'));
    assert.equal(await page.evaluate(async () => {
      const file = await (await navigator.storage.getDirectory()).getFileHandle('rsi-shortcuts.json');
      return (await file.getFile()).text();
    }), initial);
    await checkHint(add, addName, 'J');
    if (process.env.RSI_WEB_REPORT) await dialog.screenshot({path:join(process.env.RSI_WEB_REPORT,'shortcut-conflict-'+locale+'.png')});
    await dialog.locator('[data-clear-shortcut="search-history"]').click();
    await dialog.locator('[data-reset-shortcut="search-history"]').waitFor();
    await checkHint(search, searchName);
    await page.keyboard.press('Escape');
    await dialog.waitFor({state:'detached'});
    if (process.env.RSI_WEB_REPORT) await header.screenshot({path:join(process.env.RSI_WEB_REPORT,'header-shortcuts-'+locale+'.png')});
    await page.evaluate(other => window.__E2E__.controller.preferences.saveLocale(other), locale === 'en' ? 'zh-CN' : 'en');
    await checkHint(search, locale === 'en' ? '搜索会话' : 'Search sessions');
    await checkHint(add, locale === 'en' ? '添加工作区' : 'Add workspace', 'J');
    assert(await search.evaluate((current, previous) => current === previous, savedSearch));
    await page.locator('textarea[name="prompt"]').press('Control+Alt+j');
    await page.locator('dialog.rsi-workspace-picker[open]').waitFor();
  } finally {
    await page.close();
  }
}

async function checkFailedContributions(context, origin) {
  const page = await context.newPage();
  try {
    await page.setViewportSize({width:1440,height:900});
    await page.goto(origin + '/workbench');
    await page.waitForFunction(() => Boolean(window.__E2E__));
    const panel = page.locator('[data-session-panel]');
    await panel.waitFor();
    assert.deepEqual(await page.evaluate(async () => {
      const {slots, controller} = window.__E2E__;
      const failed = window.__failed = {};
      let calls = 0;
      controller.registerWorkspace = async () => { ++calls; throw Error('unexpected registration'); };
      for (const [id, slot] of [
        ['workspace', 'sidebar.workspaces.header.action'],
        ['section', 'conversation.session.panel.section'],
        ['row', 'conversation.session.panel.environment.row'],
        ['probe', 'settings.section'],
      ]) {
        slots.forGeneration(id+'@1', 'setup').register({id, slot, title:'Probe', order:0, render(host, ctx) {
          failed[id] = ctx;
          throw Error('failed contribution');
        }});
      }
      return [await failed.workspace.props.addWorkspace('/retired'), calls];
    }), [false, 0]);
    await openSidebarSettings(page);
    await page.getByRole('tab', {name:'Probe'}).click();
    await page.evaluate(() => window.__failed.probe.props.close());
    assert(await page.locator('dialog.rsi-modal[open]').isVisible());
    await page.keyboard.press('Escape');
    await page.setViewportSize({width:390,height:844});
    await panel.waitFor({state:'hidden'});
    await page.locator('[data-action=toggle-session-panel]').click();
    await panel.waitFor();
    for (const id of ['section','row']) {
      await page.evaluate(id => window.__failed[id].props.dismissOverlay(), id);
      assert(await panel.isVisible(), id);
    }
  } finally {
    await page.close();
  }
}

async function checkWorkspaceActions(context, origin, locale) {
  const page = await context.newPage();
  try {
    await page.setViewportSize({width:1440,height:900});
    await page.goto(origin + '/workbench');
    await page.waitForFunction(() => Boolean(window.__E2E__));
    const title = locale === 'en' ? 'Add shared folder' : '添加共享目录';
    const header = page.locator('.rsi-workspace-actions');
    for (const scheme of ['dark', 'light']) {
      await emulateTheme(page, scheme);
      const colors = await header.getByRole('heading').evaluate(el => [
        getComputedStyle(el).color, getComputedStyle(el.closest('#rsi-navigation')).backgroundColor,
      ]);
      assert(colorContrast(...colors) >= 3.5, colors.join(' on '));
    }
    const add = header.locator('[data-action="add-workspace"]');
    if (await page.evaluate(() => navigator.platform.startsWith('Linux'))) {
      for (const button of [add, header.locator('[data-action="search-history"]')]) {
        assert.equal(await button.getAttribute('aria-keyshortcuts'), null);
        const name = await button.getAttribute('aria-label');
        assert(name);
        assert.equal(await button.getAttribute('title'), name);
      }
    }
    const action = header.getByRole('button',{name:title});
    await page.evaluate(title => {
      const {slots} = window.__E2E__;
      window.__folders = [];
      slots.forGeneration('shared@1','shared').register({
        slot:'sidebar.workspaces.header.action', id:'shared', order:0,
        render(host,ctx) {
          const button = document.createElement('button');
          button.className = 'rsi-btn';
          button.setAttribute('aria-label',title);
          button.title = title;
          button.textContent = '↗';
          button.onclick = () => {window.__folderResult = ctx.props.addWorkspace('/shared')};
          host.append(button);
          window.__folders.push(ctx);
        },
      });
    }, title);
    assert(await action.isVisible(), 'The expanded workspace header must mount its registered actions');
    await add.focus();
    await page.keyboard.press('Tab');
    assert(await action.evaluate(el => document.activeElement === el));
    const snapshot = async mode => {
      const box = await header.boundingBox();
      assert(await header.locator('h2').evaluate(el => el.scrollWidth <= el.clientWidth), 'A single extra action must leave room for the heading');
      assert(await action.evaluate(el => {
        const r = el.getBoundingClientRect();
        return el.contains(document.elementFromPoint(r.x+r.width/2, r.y+r.height/2));
      }));
      if (process.env.RSI_WEB_REPORT) await page.screenshot({
        path:join(process.env.RSI_WEB_REPORT,'workspace-actions-'+mode+'-'+locale+'.png'),
        clip:{x:box.x-6,y:box.y-6,width:box.width+12,height:box.height+12},
      });
    };
    await snapshot('wide');
    const busy = () => page.evaluate(() => window.__folders.at(-1).props.busy);
    const tryAdding = path => page.evaluate(path => window.__folders.at(-1).props.addWorkspace(path), path);
    await add.click();
    assert(await action.isDisabled());
    assert.equal(await busy(), true);
    assert.equal(await tryAdding('/duplicate'), false);
    await page.keyboard.press('Escape');
    await page.waitForFunction(() => !window.__folders.at(-1).props.busy);
    assert(await add.evaluate(el => document.activeElement === el));
    await action.press('Enter');
    assert.equal(await busy(), true);
    assert(await add.isDisabled());
    assert(await action.isDisabled());
    assert.equal(await tryAdding('/duplicate'), false);
    await page.evaluate(() => window.__E2E__.acceptShared());
    assert.equal(await page.evaluate(() => window.__folderResult), true);
    await page.waitForFunction(() => window.__E2E__.rpcLog.some(r => r.path.includes('/session/create/')));
    assert.equal(await busy(), false);
    assert.equal(await page.evaluate(() => window.__folders.length), 1);
    assert.equal(await tryAdding('/denied'), false);
    const error = page.getByRole('alertdialog');
    assert(await error.getByText('Folder unavailable').isVisible());
    assert.equal(await error.getByRole('button').count(), 1);
    await error.getByRole('button').click();
    await action.tap();
    await header.locator('[data-action="search-history"]').click();
    await page.evaluate(() => window.__E2E__.acceptShared());
    assert.equal(await page.evaluate(() => window.__folderResult), false);
    assert.equal(await tryAdding('/hidden'), false);
    await page.keyboard.press('Escape');
    await action.waitFor();
    const navigation = page.locator('.rsi-pane-left [data-action="toggle-navigation"]');
    await navigation.click();
    assert.equal(await action.count(), 0);
    assert.equal(await tryAdding('/collapsed'), false);
    await page.setViewportSize({width:390,height:844});
    await page.locator('[data-action="toggle-navigation"]:visible').click();
    await action.focus();
    await snapshot('drawer');
    assert(await action.evaluate(el => {
      const r = el.getBoundingClientRect();
      return r.width >= 44 && r.height >= 44 && [[-21,0],[21,0],[0,-21],[0,21]].every(
        ([x,y]) => el.contains(document.elementFromPoint(r.x+r.width/2+x,r.y+r.height/2+y)));
    }));
    await page.evaluate(() => window.__E2E__.slots.discardGeneration('shared@1'));
    assert(await add.evaluate(el => document.activeElement === el));
    assert.equal(await tryAdding('/retired'), false);
    const requests = await page.evaluate(() => window.__E2E__.rpcLog.filter(r =>
      r.path.includes('/workspace/register/') || r.path.includes('/session/create/')).map(r =>
      r.path.includes('/session/create/') ? 'create' : r.req));
    assert.deepEqual(requests, [{location:{kind:'local'},path:'/shared'},'create',
      {location:{kind:'local'},path:'/denied'},{location:{kind:'local'},path:'/shared'}]);
  } finally {
    await page.close();
  }
}

async function checkConnectorTabs(context, origin, locale) {
  const page = await context.newPage();
  try {
    await page.setViewportSize({width:390, height:844});
    await page.goto(origin + '/workbench');
    await page.waitForFunction(() => Boolean(window.__E2E__));
    await page.evaluate(() => {
      const env = window.__E2E__;
      const mux = env.controller.mux;
      const call = mux.call.bind(mux);
      mux.call = async (path, req, signal) => {
        if (path.includes('/settings/read/') && req.namespace === 'rsi.mcp') {
          const settings = await call(path, req, signal);
          const [oauth, token] = settings.value.servers;
          oauth.transport.oauth = {};
          token.transport.credential = {owner:'rsi.mcp', slot:'fixture'};
          return settings;
        }
        if (path.includes('/mcp-configuration/credential-status/')) {
          return {availability:{kind:'missing'}, editable:true};
        }
        if (path.includes('/mcp-configuration/oauth-start/')) {
          return new Promise(resolve => {
            env.finishSignIn = () => resolve({authorization_url:'https://example.invalid/authorize'});
          });
        }
        return call(path, req, signal);
      };
    });
    await page.locator('[data-action="toggle-navigation"]:visible').click();
    await page.locator('[data-action="open-plugins"]').click();
    const installed = page.locator('[data-plugin-tab="installed"]');
    const tab = page.locator('[data-plugin-tab="connectors"]');
    await tab.click();
    const servers = page.locator('#rsi-plugins-connectors');
    const oauth = servers.locator('[data-server="sample"] details');
    const token = servers.locator('[data-server="inactive"] details');
    const review = servers.locator('[name="candidate"]');
    await servers.locator('input[type=file]').setInputFiles({
      name:'.claude.json', mimeType:'application/json', buffer:Buffer.from(JSON.stringify({
        mcpServers:{notes:{type:'http',url:'https://example.invalid/notes'}, docs:{type:'http',url:'https://example.invalid/docs'}},
      })),
    });
    await review.first().uncheck();
    await installed.click();
    await tab.click();
    assert.equal(await review.count(), 2);
    assert.deepEqual(await review.evaluateAll(inputs => inputs.map(input => input.checked)), [false, true]);
    assert(await tab.evaluate(node => node === document.activeElement || Boolean(document.querySelector('#rsi-plugins-connectors')?.contains(document.activeElement))));
    if (process.env.RSI_WEB_REPORT) await page.screenshot({path:join(process.env.RSI_WEB_REPORT, 'connector-review-'+locale+'.png')});
    await servers.getByRole('button', {name:locale === 'en' ? 'Cancel' : '取消'}).click();
    await token.locator('summary').click();
    const input = token.locator('input');
    await input.fill('discard');
    const held = await input.elementHandle();
    await oauth.locator('summary').click();
    await oauth.getByRole('button').click();
    await page.waitForFunction(() => !!window.__E2E__.finishSignIn);
    await installed.click();
    assert(await held.evaluate(node => !node.isConnected && !node.value));
    await held.dispose();
    await tab.click();
    await oauth.locator('summary').click();
    await oauth.getByRole('button').waitFor();
    await page.evaluate(() => window.__E2E__.finishSignIn());
    const calls = await page.evaluate(() => window.__E2E__.rpcLog.filter(({path, req}) =>
      req?.namespace === 'rsi.mcp' || path.includes('/mcp-configuration/')).map(({path}) => path.split('/').at(-3)));
    assert.deepEqual(calls, ['read','status','oauth-cancel']);
    assert.equal(await oauth.locator('a').count(), 0);
  } finally {
    await page.close();
  }
}

async function checkAuxiliaryMasks(context, origin) {
  const page=await context.newPage();
  try {
    await page.setViewportSize({width:1440,height:900});
    await page.goto(origin+"/workbench");
    await page.evaluate(async()=>{
      const env=window.__E2E__;
      const {controller}=env;
      const example="gh"+"p_"+"q".repeat(36);
      const request=controller.mux.call.bind(controller.mux);
      controller.mux.call=(path,...args)=>path.endsWith("/session/conversation-history/14/read") && args[0].target==="child"
        ? Promise.resolve({target:"child",body:{is_root:true,durable_seq:1,durable_control_seq:0,entries:[{role:"user",fact_seq:1,text:example}]}})
        : request(path,...args);
      const subscribe=controller.mux.subscribe.bind(controller.mux);
      controller.mux.subscribe=(path,body,handlers)=>{
        if (!path.endsWith("/history/search-stream/1/stream")) return subscribe(path,body,handlers);
        handlers.onItem({type:"matches",matches:[{scope:{conversation:{kind:"external",id:"source"}},
          hit:{preview:example},highlights:[{start:0,end:example.length}],label:"History"}]});
        handlers.onItem({type:"done",progress:{discovery_complete:true,pending_sources:0}});
        handlers.onEnd?.();
        return ()=>{};
      };
      env.openHistory=env.app.dock;
    });
    const inspect=async root=>{
      const control=root.locator(".rsi-mask-toggle");
      await control.first().press("Enter");
      assert.equal(await control.first().getAttribute("aria-pressed"),"true");
      return control.first().elementHandle();
    };
    const expired=async control=>{
      assert(await control.evaluate(eye=>{
        eye.click();
        return !eye.isConnected && eye.getAttribute("aria-pressed")==="false" &&
          !eye.previousElementSibling?.textContent.includes("q".repeat(36));
      }));
    };
    await page.locator('[data-action="search-history"]:visible').first().click();
    const search=page.locator("search.rsi-history-search");
    const input=search.getByRole("searchbox");
    await input.fill("History");
    await input.press("Enter");
    const match=await inspect(search);
    await input.fill("Other");
    await expired(match);
    await input.press("Escape");
    await page.evaluate(()=>window.__E2E__.openHistory.openChatTab({id:"child",title:"Child"}));
    const child=page.locator(".rsi-child-chat");
    const initial=await inspect(child);
    await child.locator(".rsi-child-history-actions button:visible").first().click();
    await expired(initial);
    const again=await inspect(child);
    await page.evaluate(()=>window.__E2E__.openHistory.closeChatTabs());
    await expired(again);
    console.info("mask retirement",JSON.stringify({search:1,child:2}));
  } finally { await page.close(); }
}

async function checkReviewRows(context, origin, locale) {
  const page=await context.newPage();
  try {
    await page.setViewportSize({width:390,height:800});
    await page.goto(origin+"/workbench");
    await page.evaluate(()=>{
      const env=window.__E2E__;
      env.app.dock.selectRightTab({kind:"builtin",tab:"review"});
      env.reviewSummary={id:"short-fragments"};
      env.largeReview={counts:{added:180,removed:0},text:Array.from({length:180},(_,i)=>
        "@@ -0,0 +"+(i+1)+" @@\n+fragment "+(i+1)+(i===1?" sample".repeat(32):"")+"\n").join("")};
      return env.controller.loadDiffReview({kind:"open",path:"two.txt"});
    });
    const pageBody=page.locator('[data-diff-view="unified"]');
    const lines=pageBody.locator(".rsi-diff-add");
    await lines.first().waitFor();
    assert.equal(await lines.count(),48);
    const metrics=await pageBody.evaluate(el=>{
      const rows=el.querySelectorAll(".rsi-diff-add");
      const range=new Range();
      range.selectNodeContents(rows[0]);
      const selection=window.getSelection();
      selection.removeAllRanges();
      selection.addRange(range);
      const text=selection.toString();
      selection.removeAllRanges();
      el.scrollLeft=96;
      return {elements:el.querySelectorAll("*").length,scroll:el.scrollLeft,
        full:Math.abs(rows[0].offsetWidth-el.scrollWidth)<=1 && rows[0].offsetWidth===rows[1].offsetWidth,text};
    });
    console.info("review rows",JSON.stringify(metrics));
    assert(metrics.full && metrics.scroll===96);
    assert.equal(metrics.text,"+fragment 1");
    const touchTargets=await page.locator(".rsi-diff-toolbar button,.rsi-review-files button,.rsi-review-files select").evaluateAll(nodes=>
      nodes.map(el=>el.getBoundingClientRect().height));
    console.info("review targets",JSON.stringify(touchTargets));
    if(await page.evaluate(()=>matchMedia("(pointer:coarse)").matches)) assert(touchTargets.every(h=>h>=44));
    const pager=page.locator(".rsi-diff-pager");
    await pager.locator("button").last().click();
    await lines.first().filter({hasText:"+fragment 49"}).waitFor();
    assert.equal(await pageBody.evaluate(el=>el.scrollLeft),0);
    await pager.locator("button").first().click();
    await page.locator('[data-diff-mode="split"]').click();
    const split=page.locator('[data-diff-view="split"]');
    assert.equal(await split.locator(".rsi-diff-empty").count(),48);
    const first=split.locator(".rsi-diff-add").first();
    const blank=split.locator(".rsi-diff-empty").first();
    const [left,right]=await Promise.all([blank.boundingBox(),first.boundingBox()]);
    assert.equal(left.y,right.y);
    assert.equal(left.height,right.height);
    if(process.env.RSI_WEB_REPORT) await split.screenshot({path:join(process.env.RSI_WEB_REPORT,"review-grid-"+locale+".png")});
    await page.locator('[data-diff-mode="unified"]').click();
    if(process.env.RSI_WEB_REPORT) await page.screenshot({path:join(process.env.RSI_WEB_REPORT,"review-one-"+locale+".png")});
  } finally { await page.close(); }
}

async function openSettingsPage(page) {
  await openSidebarSettings(page);
}

async function checkNativePicker(context,origin,locale) {
  const page=await context.newPage();
  try {
    const size=page.viewportSize();
    await page.setViewportSize({width:1280,height:900});
    await page.goto(origin+"/workbench");
    await page.waitForFunction(()=>Boolean(window.__E2E__));
    await page.evaluate(()=>{
      const env=window.__E2E__;
      env.pickCalls=0;
      env.nativeViews=[];
      env.bridge.pickDirectory=()=>{
        env.pickCalls++;
        return new Promise(resolve=>{env.finishPick=resolve;});
      };
      const plugin=env.slots.forGeneration("native@1","native");
      env.installChooser=()=>plugin.registerFactory("directory.browser.native",{
        render(host,ctx) {
          env.nativeViews.push(ctx);
          host.textContent=ctx.props.label;
          host.onclick=ctx.props.choose;
          return ()=>{host.onclick=null;};
        },
      });
      env.dropChooser=env.installChooser();
    });
    const opener=page.locator('[data-action="add-workspace"]:visible').first();
    const picker=page.locator("dialog.rsi-workspace-picker");
    const native=picker.locator('[data-action="pick-native-directory"]');
    await opener.click();
    assert.equal(await native.count(),0);
    await page.keyboard.press("Escape");
    await picker.waitFor({state:"detached"});
    await page.evaluate(()=>{window.__E2E__.bridge.isDesktop=true;});
    await opener.click();
    await picker.waitFor();
    await page.setViewportSize(size);
    const counts=()=>page.evaluate(()=>[window.__E2E__.pickCalls,window.__E2E__.nativeViews.length]);
    console.log("chooser start",JSON.stringify(await counts()));
    assert.deepEqual(await counts(),[0,1]);
    if (process.env.RSI_WEB_REPORT) await picker.screenshot({path:join(process.env.RSI_WEB_REPORT,"native-"+locale+".png")});
    await native.click();
    assert(await native.isDisabled());
    await page.evaluate(async()=>{
      const env=window.__E2E__;
      await env.nativeViews[0].props.choose();
      env.dropChooser();
      env.finishPick("/old");
    });
    assert.deepEqual(await counts(),[1,1]);
    await page.evaluate(()=>window.__E2E__.nativeViews[0].props.choose());
    assert.deepEqual(await counts(),[1,1]);
    await native.click();
    await page.evaluate(()=>window.__E2E__.finishPick(null));
    assert(await picker.locator('.rsi-dir-footer-action.rsi-btn-primary').isEnabled());
    await native.click();
    await page.evaluate(()=>window.__E2E__.finishPick("/selected"));
    await page.waitForFunction(()=>
      window.__E2E__.rpcLog.some(r=>r.path.includes("/directory-picker/list/") && r.req.request.path==="/selected"));
    await page.evaluate(()=>{window.__E2E__.installChooser();});
    await native.click();
    const location=picker.locator("select");
    await location.selectOption("ssh");
    assert.equal(await native.count(),0);
    await page.evaluate(()=>window.__E2E__.finishPick("/ignored"));
    await location.selectOption("local");
    await native.click();
    await page.keyboard.press("Escape");
    await picker.waitFor({state:"detached"});
    const result=await page.evaluate(async()=>{
      const env=window.__E2E__;
      env.finishPick("/closed");
      await env.nativeViews.at(-1).props.choose();
      return [env.pickCalls,env.nativeViews.map(ctx=>ctx.isActionValid())];
    });
    console.log("chooser release",JSON.stringify(result));
    assert.deepEqual(result,[5,[false,false,false]]);
  } finally {
    await page.close();
  }
}

async function checkDirectorySources(context,origin,locale) {
  const page=await context.newPage();
  try {
    const size=page.viewportSize();
    await page.setViewportSize({width:1280,height:900});
    await page.goto(origin+"/workbench");
    await page.waitForFunction(()=>Boolean(window.__E2E__));
    await page.evaluate(()=>{
      const env=window.__E2E__;
      const plugin=env.slots.forGeneration("sources@1","sources");
      env.sources=[];
      for (const name of ["web","dialog"]) {
        env[name+"Drop"]=plugin.registerFactory("directory.browser."+name,{
          render(host,ctx) {
            env.sources.push({name,ctx});
            ctx.props.placeContent(host);
          },
        });
      }
    });
    const picker=page.locator("dialog.rsi-workspace-picker");
    await page.locator('[data-action="add-workspace"]:visible').first().click();
    await picker.waitFor();
    await page.setViewportSize(size);
    const location=picker.locator("select");
    const reads=()=>page.evaluate(()=>window.__E2E__.rpcLog.filter(r=>r.path.includes("/directory-picker/list/")).length);
    const readsAfterOpen=await reads();
    await location.selectOption("ssh");
    const selected=await page.evaluate(()=>window.__E2E__.sources.map(({name,ctx})=>[name,ctx.isActionValid()]));
    console.log("folder sources",JSON.stringify(selected));
    assert.deepEqual(selected,[["web",false],["dialog",true]]);
    assert.equal(await reads(),readsAfterOpen);
    await page.evaluate(async()=>{
      const [web,ssh]=window.__E2E__.sources;
      web.ctx.props.onPicked("/wrong");
      await ssh.ctx.props.listDirectory(null);
    });
    assert.equal(await reads(),readsAfterOpen);
    await picker.locator("[name=sshTarget]").fill("remote");
    const listing=await page.evaluate(()=>window.__E2E__.sources[1].ctx.props.listDirectory(null));
    assert.equal(listing.path,"/srv");
    await page.evaluate(()=>window.__E2E__.sources[1].ctx.props.onPicked("/srv/demo"));
    await page.waitForFunction(()=>window.__E2E__.sources[1].ctx.props.path==="/srv/demo");
    if (process.env.RSI_WEB_REPORT) await picker.screenshot({path:join(process.env.RSI_WEB_REPORT,"source-"+locale+".png")});
    await page.evaluate(()=>{
      const env=window.__E2E__;
      env.waiting=env.sources[1].ctx.props.listDirectory("/pending");
    });
    await page.waitForFunction(()=>Boolean(window.__E2E__.finishBrowse));
    const cleared=await page.evaluate(async()=>{
      const env=window.__E2E__;
      env.dialogDrop();
      env.finishBrowse();
      env.sources[1].ctx.props.onPicked("/late");
      return [env.browseSignal.aborted,(await env.waiting)===undefined,env.sources[1].ctx.isActionValid()];
    });
    assert.deepEqual(cleared,[true,true,false]);
    await location.selectOption("local");
    await page.keyboard.press("Escape");
    await picker.waitFor({state:"detached"});
    const after=await page.evaluate(()=>window.__E2E__.sources.map(({name,ctx})=>[name,ctx.isActionValid()]));
    console.log("folder requests",JSON.stringify([await reads(),after]));
    assert.deepEqual(after,[["web",false],["dialog",false],["web",false]]);
  } finally {
    await page.close();
  }
}

async function checkDirectoryRouter(context,origin,locale) {
  const page=await context.newPage();
  try {
    const size=page.viewportSize();
    await page.setViewportSize({width:1280,height:900});
    await page.goto(origin+"/workbench");
    await page.waitForFunction(()=>Boolean(window.__E2E__));
    await page.evaluate(()=>{
      const env=window.__E2E__;
      env.routes=[];
      env.folderPlugin=env.slots.forGeneration("route@1","route");
      env.dropRoute=env.folderPlugin.registerFactory("directory.browser",{
        render(host,ctx) {
          env.routes.push(ctx);
          if (env.routes.length===1) ctx.props.placeContent(host);
          else {
            const pick=document.createElement("button");
            pick.type="button";
            pick.textContent="Local";
            pick.onclick=()=>ctx.props.onPicked("/chosen");
            host.append(pick);
          }
        },
      });
    });
    await page.locator('[data-action="add-workspace"]:visible').first().click();
    const dialog=page.locator("dialog.rsi-workspace-picker[open]");
    await dialog.waitFor();
    await page.setViewportSize(size);
    const opens=await page.evaluate(()=>window.__E2E__.routes.length);
    console.log("folder route",opens);
    assert.equal(opens,1);
    await dialog.locator("select").selectOption("ssh");
    await dialog.locator('[name=sshTarget]').fill("site");
    await dialog.locator(".rsi-dir-edit-zone").click();
    await dialog.locator(".rsi-dir-path-input").fill("/pending");
    await dialog.locator(".rsi-dir-path-input").press("Enter");
    await page.waitForFunction(()=>Boolean(window.__E2E__.finishBrowse));
    const covered=await page.evaluate(async ()=>{
      const env=window.__E2E__;
      const drop=env.folderPlugin.register({slot:"sidebar.workspaces.directoryFlow",id:"route",order:0,
        render(host) {host.textContent="Project";}});
      env.finishBrowse();
      const [old]=env.routes;
      await old.props.onPicked("/late");
      old.props.onCancel();
      const snapshot=[env.browseSignal.aborted,old.isActionValid(),env.routes.length];
      drop();
      return snapshot;
    });
    assert.deepEqual(covered,[true,false,1]);
    assert.equal(await dialog.locator(".rsi-dir-footer-action.rsi-btn-primary").count(),0);
    assert(await dialog.locator("#rsi-workspace-heading").isVisible());
    await dialog.getByRole("button",{name:"Local"}).click();
    await page.locator("dialog.rsi-workspace-picker").waitFor({state:"detached"});
    const after=await page.evaluate(()=>{
      const env=window.__E2E__;
      return [env.routes.map(ctx=>ctx.isActionValid()),env.rpcLog.filter(r=>r.path.includes("/workspace/register/")).map(r=>r.req.path)];
    });
    console.log("folder release",JSON.stringify(after));
    assert.deepEqual(after,[[false,false],["/chosen"]]);
  } finally {
    await page.close();
  }
}

async function checkWorkspacePicker(context,origin,locale) {
  const page=await context.newPage();
  try {
    const size=page.viewportSize();
    await page.setViewportSize({width:1280,height:900});
    await page.goto(origin+"/workbench");
    await page.waitForFunction(()=>Boolean(window.__E2E__));
    const action=name=>page.locator('[data-action="'+name+'"]:visible').first();
    const editor=page.locator("dialog.rsi-schedule-editor");
    await page.evaluate(()=>{
      const env=window.__E2E__;
      const plugin=env.slots.forGeneration("schedule@1","schedule");
      env.pickViews=[];
      env.dropPicker=plugin.registerFactory("workspace.picker",{
        render(host,ctx) {
          env.pickViews.push(ctx);
          ctx.props.placeContent(host);
        },
      });
    });
    await action("open-schedules").click();
    await action("reminder-options").click();
    await action("manual-reminder").click();
    await editor.waitFor();
    await page.setViewportSize(size);
    const destination=editor.locator("select[name=destination]");
    const add=action("schedule-workspace");
    const before=[await add.count(),await page.evaluate(()=>window.__E2E__.pickViews.length)];
    console.log("task picker",JSON.stringify(before));
    assert.deepEqual(before,[1,1]);
    const text=editor.locator("textarea");
    await text.fill(locale==="en"?"Weekly summary":"每周小结");
    await destination.selectOption("sess_b");
    assert(await page.evaluate(()=>window.__E2E__.pickViews[0].props.selectedId===undefined));
    await destination.evaluate(el=>{window.destination=el;});
    const count=await destination.locator("option").count();
    for (let i=0;i<2;i++) {
      await add.click();
      const dialog=page.locator("dialog.rsi-workspace-picker[open]");
      await dialog.locator(".rsi-dir-edit-zone").click();
      await dialog.locator(".rsi-dir-path-input").fill("/new");
      await dialog.locator(".rsi-dir-path-input").press("Enter");
      await dialog.locator(".rsi-dir-footer-action.rsi-btn-primary:enabled").click();
      await dialog.waitFor({state:"detached"});
      assert.equal(await destination.inputValue(),"ws_extra");
      assert.equal(await destination.locator("option").count(),count+1);
    }
    assert(await page.evaluate(()=>window.__E2E__.pickViews[0].props.selectedId==="ws_extra"));
    if (process.env.RSI_WEB_REPORT) await editor.screenshot({path:join(process.env.RSI_WEB_REPORT,"picker-"+locale+".png")});
    assert(await editor.evaluate(el=>el.scrollWidth<=el.clientWidth));
    await destination.focus();
    const result=await page.evaluate(()=>{
      const env=window.__E2E__;
      env.dropPicker();
      return [document.activeElement===window.destination,env.controller.store.getSnapshot().activeWorkspaceId===env.wsA,
        env.pickViews.length,env.pickViews[0].isActionValid(),window.destination.value];
    });
    console.log("task selection",JSON.stringify(result));
    assert.deepEqual(result,[true,true,1,false,"ws_extra"]);
    assert.equal(await text.inputValue(),locale==="en"?"Weekly summary":"每周小结");
    await page.keyboard.press("Escape");
    await editor.waitFor({state:"detached"});
  } finally {
    await page.close();
  }
}

async function checkActivityFold(context,origin,locale) {
  const page=await context.newPage();
  try {
    await page.goto(origin+"/workbench");
    await page.evaluate(()=>{window.__E2E__.childPaneProbe=true;});
    const toggle=page.locator('[data-action="toggle-session-panel"]');
    if(await toggle.getAttribute("aria-expanded")==="true") await toggle.click();
    await toggle.click();
    const section=page.locator('[data-panel-section="activity"]');
    const fold=section.locator(".rsi-activity-fold");
    await fold.waitFor();
    const before=await fold.elementHandle();
    const summary=section.locator("li summary").first();
    await page.evaluate(()=>{
      const env=window.__E2E__,plugin=env.slots.forGeneration("fold@1","fold");
      env.folds=[];
      plugin.register({
        slot:"conversation.session.panel.activity.item.details",id:"task",key:"subagents",
        render(host) { host.id="parent-facts"; host.textContent="Parent task"; },
      });
      env.dropFold=plugin.registerFactory("conversation.session.panel.fold",{
        render(host,ctx) {
          env.folds.push(ctx);
          host.textContent=ctx.props.label;
        },
      });
    });
    await summary.click();
    await page.locator("#parent-facts").waitFor();
    const initial=await page.evaluate(()=>{
      const facts=document.getElementById("parent-facts"), list=facts.closest("details").querySelector("ul");
      return [window.__E2E__.folds.length,!!(facts.compareDocumentPosition(list)&Node.DOCUMENT_POSITION_FOLLOWING)];
    });
    console.info("parent before children",JSON.stringify(initial));
    assert.deepEqual(initial,[1,true]);
    await fold.press("Enter");
    assert.equal(await section.locator("li").count(),14);
    assert.ok(await before.evaluate(el=>el===document.activeElement));
    await page.evaluate(()=>window.__E2E__.dropFold());
    assert.ok(await before.evaluate(el=>el===document.activeElement&&el.getAttribute("aria-expanded")==="true"));
    await fold.press("Space");
    assert.equal(await section.locator("li").count(),2);
    assert.equal(await fold.getAttribute("aria-expanded"),"false");
    if (process.env.RSI_WEB_REPORT) await page.screenshot({path:join(process.env.RSI_WEB_REPORT,"fold-"+locale+".png")});
    const retired=await page.evaluate(()=>window.__E2E__.folds.map(ctx=>[ctx.props.expanded,ctx.isActionValid()]));
    console.info("fold labels",JSON.stringify(retired));
    assert.deepEqual(retired,[[false,false],[true,false]]);
  } finally { await page.close(); }
}

async function checkActivityDetails(context,origin,locale) {
  const page=await context.newPage();
  try {
    await page.goto(origin+"/workbench");
    await page.evaluate(()=>{window.__E2E__.childPaneProbe=true;});
    const toggle=page.locator('[data-action="toggle-session-panel"]');
    if(await toggle.getAttribute("aria-expanded")==="true") await toggle.click();
    await toggle.click();
    const section=page.locator('[data-panel-section="activity"]');
    const fold=section.locator(".rsi-activity-fold");
    await fold.waitFor();
    await fold.click();
    const closed=await section.locator("li details code").count();
    console.info("closed identity nodes",closed);
    assert.equal(closed,0);
    await page.evaluate(()=>{
      const env=window.__E2E__;
      env.openParts=[];
      const plugin=env.slots.forGeneration("identity@1","identity");
      for(const kind of ["details","content"]) plugin.register({
        slot:"conversation.session.panel.activity.item."+kind,id:kind,key:"subagents",
        render(host,ctx) { env.openParts.push(ctx); host.textContent=kind; },
      });
      env.removeIdentity=plugin.registerFactory("conversation.session.panel.details",{
        render(host,ctx) {
          env.openParts.push(ctx);
          const copy=document.createElement("button");
          copy.id="identity";
          copy.textContent=ctx.props.title;
          host.append(copy);
        },
      });
    });
    const summary=section.locator("li summary").first();
    await summary.click();
    const id=page.locator("#identity");
    assert.equal(await id.textContent(),"sess_child_1");
    await id.focus();
    await page.evaluate(()=>window.__E2E__.removeIdentity());
    assert.ok(await summary.evaluate(el=>el===document.activeElement));
    assert.equal(await section.locator("li details code").textContent(),"sess_child_1");
    if (process.env.RSI_WEB_REPORT) await page.screenshot({path:join(process.env.RSI_WEB_REPORT,"identity-"+locale+".png")});
    await summary.click();
    await section.locator("li details code").waitFor({state:"detached"});
    const end=await page.evaluate(()=>{
      const views=window.__E2E__.openParts;
      return [views.length,views.filter(ctx=>ctx.isActionValid()).length];
    });
    console.info("activity views",JSON.stringify(end));
    assert.deepEqual(end,[3,0]);
  } finally { await page.close(); }
}

async function checkAccountSection(context,origin,locale) {
  const page=await context.newPage();
  try {
    await page.goto(origin+"/workbench");
    const opener=page.locator('[data-action="open-plugins"]');
    if (!await opener.isVisible()) await page.locator('[data-action="toggle-navigation"]:visible').click();
    await opener.click();
    const installed=page.locator('[data-plugin-tab="installed"]');
    await installed.waitFor();
    const baseTabCount=await page.locator(".rsi-plugins-tabs").getByRole("tab").count();
    await page.evaluate(()=>{
      const env=window.__E2E__,mux=env.controller.mux,call=mux.call.bind(mux);
      env.credentialReads=0;
      mux.call=(path,...args)=>{
        if(!path.includes("/exa-credential/status/")) return call(path,...args);
        ++env.credentialReads;
        return Promise.resolve({availability:{kind:"missing"},editable:true});
      };
      env.accountContexts=[];
      env.cover=()=>env.slots.forGeneration("account@1","account").registerFactory("connector.account",{
        render(host,ctx) {
          env.accountContexts.push(ctx);
          host.textContent=ctx.props.account;
        },
      });
      env.uncover=env.cover();
    });
    await page.locator('[data-settings-page="search"]').click();
    const account=page.locator("details.rsi-connector");
    const summary=account.locator("summary");
    const reads=()=>page.evaluate(()=>window.__E2E__.credentialReads);
    assert.equal(await reads(),0);
    await summary.click();
    await page.waitForFunction(()=>window.__E2E__.credentialReads||window.__E2E__.accountContexts.length);
    console.info("covered status reads",await reads());
    assert.equal(await reads(),0);
    const props=await page.evaluate(()=>{
      const ctx=window.__E2E__.accountContexts[0];
      return [Object.keys(ctx.props).sort(),ctx.props.account,ctx.props.presentation];
    });
    assert.deepEqual(props,[["account","placeContent","presentation"],"exa","section"]);
    await page.evaluate(()=>window.__E2E__.uncover());
    const input=account.locator('input[type="password"]');
    await input.fill("transient");
    const removed=await input.evaluate(node=>{
      const env=window.__E2E__;
      env.uncover=env.cover();
      env.accountContexts[0].props.placeContent(document.createElement("div"));
      return [node.isConnected,!!node.value,env.credentialReads];
    });
    console.info("account removed",JSON.stringify(removed));
    assert.deepEqual(removed,[false,false,1]);
    assert.ok(await summary.evaluate(el=>el===document.activeElement));
    await page.locator('[data-plugin-tab="discover"]').click();
    assert.deepEqual(await page.evaluate(()=>window.__E2E__.accountContexts.map(ctx=>ctx.isActionValid())),[false,false]);
  } finally { await page.close(); }
}

async function checkSelectionGuide(context,origin,locale) {
  const page=await context.newPage();
  try {
    await page.goto(origin+"/workbench");
    const opener=page.locator('[data-action="open-plugins"]');
    if (!await opener.isVisible()) await page.locator('[data-action="toggle-navigation"]:visible').click();
    await opener.click();
    const installed=page.locator('[data-plugin-tab="installed"]');
    await installed.waitFor();
    const baseTabCount=await page.locator(".rsi-plugins-tabs").getByRole("tab").count();
    await page.evaluate(()=>{
      const env=window.__E2E__,mux=env.controller.mux;
      const call=mux.call.bind(mux);
      env.marketOps=[];
      env.installed=false;
      mux.call=(path,...args)=>{
        if (!path.includes("/package-market/")) return call(path,...args);
        const op=path.split("/").at(-3);
        env.marketOps.push(op);
        const plan={operation_id:"review1",source_id:"Library",name:"paper",manifest_sha256:"current",
          dependency_closure_digests:{ink:"signed-ink"}};
        if (op==="review") return Promise.resolve(plan);
        if (op==="install") {
          env.approvedReview=args[0];
          env.installed=true;
        }
        return Promise.resolve({
          installed:[{name:"planner",digest:"saved"}],more:false,default_source:null,
          listing:{id:"fixture",source:{name:"Library",url:"https://example.invalid/",public_key:"fixture"},
            packages:[{name:"paper",digest:"current",selected:env.installed?"current":null}]},
        });
      };
    });
    const market=page.locator("#rsi-plugins-discover");
    const discover=page.locator('[data-plugin-tab="discover"]');
    await discover.click();
    await market.locator('[data-package="planner"]').waitFor();
    await page.evaluate(()=>{
      const env=window.__E2E__,scope=env.slots.forGeneration("guide@1","guide");
      env.guides=[];
      scope.register({
        slot:"plugins.bundle.config",id:"config",key:"paper",
        render(host) { host.textContent="Paper setup"; },
      });
      scope.register({
        slot:"plugins.bundle.activation",id:"intro",key:"paper",
        render(host,ctx) {
          env.guides.push(ctx);
          const open=document.createElement("button");
          open.id="start-package";
          open.className="rsi-btn";
          const zh=document.documentElement.lang.startsWith("zh");
          open.textContent=zh?"查看设置":"Review settings";
          open.onclick=ctx.props.onOpenDetails;
          const dismiss=document.createElement("button");
          dismiss.id="dismiss-guide";
          dismiss.className="rsi-btn-ghost";
          dismiss.textContent=zh?"关闭":"Dismiss";
          dismiss.onclick=ctx.props.onDismiss;
          const note=document.createElement("p");
          note.textContent=ctx.props.packageName+(zh?" 将在下次启动时可用。":" will be available on next launch.");
          host.append(note,open,dismiss);
        },
      });
    });
    const count=()=>page.evaluate(()=>window.__E2E__.guides.length);
    const install=market.locator('[data-package="paper"] button');
    const review=market.locator("dialog");
    await install.click();
    await review.getByRole("button").first().click();
    assert.equal(await count(),0);
    await install.click();
    await review.getByRole("button").last().click();
    await market.locator('[data-configure-package="paper"]').waitFor();
    const seen=await count();
    console.info("guide after selection",seen);
    assert.equal(seen,1);
    const open=market.locator("#start-package");
    assert.equal(await open.textContent(),locale==="en"?"Review settings":"查看设置");
    if (process.env.RSI_WEB_REPORT) await page.screenshot({path:join(process.env.RSI_WEB_REPORT,"guide-"+locale+".png")});
    await open.click();
    assert.ok(await market.getByText("Paper setup",{exact:true}).isVisible());
    assert.equal(await open.count(),0);
    await market.getByRole("button",{name:locale==="en"?"Back to Discover":"返回 发现",exact:true}).click();
    await page.evaluate(()=>window.__E2E__.guides[0].props.onOpenDetails());
    await market.locator(".rsi-market-header button").click();
    const result=await page.evaluate(()=>{
      const env=window.__E2E__;
      return [env.marketOps,env.guides.length,env.guides[0].isActionValid()];
    });
    console.info("selection lifetime",JSON.stringify(result));
    assert.deepEqual(result,[["status","review","cancel","review","install","status"],1,false]);
    assert.deepEqual(await page.evaluate(()=>window.__E2E__.approvedReview),{
      operation_id:"review1",source_id:"Library",name:"paper",manifest_sha256:"current",
      dependency_closure_digests:{ink:"signed-ink"} });
    assert.equal(await open.count(),0);
    for (const mode of ["dismiss","unload"]) {
      await page.evaluate(()=>{ window.__E2E__.installed=false; });
      await market.locator(".rsi-market-header button").click();
      await install.click();
      await review.getByRole("button").last().click();
      await open.focus();
      if (mode==="dismiss") await market.locator("#dismiss-guide").click();
      else await page.evaluate(()=>window.__E2E__.slots.discardGeneration("guide@1"));
      assert.equal(await open.count(),0);
      assert.ok(await market.locator(".rsi-market-notice:focus").count());
    }
    const released=await page.evaluate(()=>window.__E2E__.guides.map(ctx=>ctx.isActionValid()));
    console.info("retired guides",JSON.stringify(released));
    assert.deepEqual(released,[false,false,false]);
  } finally { await page.close(); }
}

async function checkBundleSettings(context,origin,locale) {
  const page=await context.newPage();
  try {
    await page.goto(origin+"/workbench");
    const opener=page.locator('[data-action="open-plugins"]');
    if (!await opener.isVisible()) await page.locator('[data-action="toggle-navigation"]:visible').click();
    await opener.click();
    const installed=page.locator('[data-plugin-tab="installed"]');
    await installed.waitFor();
    const baseTabCount=await page.locator(".rsi-plugins-tabs").getByRole("tab").count();
    await page.evaluate(()=>{
      const env=window.__E2E__,mux=env.controller.mux;
      const call=mux.call.bind(mux);
      env.marketOps=[];
      env.installed=false;
      mux.call=(path,...args)=>{
        if (!path.includes("/package-market/")) return call(path,...args);
        const op=path.split("/").at(-3);
        env.marketOps.push(op);
        const plan={operation_id:"review1",source_id:"Library",name:"paper",manifest_sha256:"current",
          dependency_closure_digests:{ink:"signed-ink"}};
        if (op==="review") return Promise.resolve(plan);
        if (op==="install") {
          env.approvedReview=args[0];
          env.installed=true;
        }
        return Promise.resolve({
          installed:[{name:"planner",digest:"saved"}],more:false,default_source:null,
          listing:{id:"fixture",source:{name:"Library",url:"https://example.invalid/",public_key:"fixture"},
            packages:[{name:"paper",digest:"current",selected:env.installed?"current":null}]},
        });
      };
    });
    const market=page.locator("#rsi-plugins-discover");
    const discover=page.locator('[data-plugin-tab="discover"]');
    await discover.click();
    await market.locator('[data-package="planner"]').waitFor();
    const search=market.locator(".rsi-market > input");
    await search.fill("plan");
    await page.evaluate(()=>{
      const env=window.__E2E__,scope=env.slots.forGeneration("package@1","package");
      env.bundleVisits=[];
      for(const name of ["planner","paper"]) {
        scope.register({
          id:name,slot:"plugins.bundle.config",key:name,
          render(host,ctx) {
            env.bundleVisits.push(ctx);
            const field=document.createElement("input");
            field.className="rsi-input";
            field.id="package-field";
            field.setAttribute("aria-label",name);
            host.append(field);
          },
        });
      }
      scope.register({
        id:"facts",slot:"plugins.detail.section",
        render(host,ctx) {
          const {subject}=ctx.props;
          if (subject.kind==="bundle"&&subject.pkg.installed) host.textContent="Local "+subject.pkg.name;
        },
      });
    });
    const configure=market.locator("[data-configure-package]");
    const buttons=await configure.count();
    console.info("package settings",buttons);
    assert.equal(buttons,1);
    assert.equal(await page.evaluate(()=>window.__E2E__.bundleVisits.length),0);
    await configure.click();
    const title=market.locator('[data-factory="plugins.detail.shell"] h2');
    assert.ok(await title.evaluate(el=>el===document.activeElement&&el.textContent==="planner"));
    const section=market.getByText("Local planner",{exact:true});
    assert.ok(await section.isVisible());
    const field=market.locator("#package-field");
    await field.fill("Label");
    const rect=await field.boundingBox();
    const gap=(await section.boundingBox()).y-rect.y-rect.height;
    console.info("package spacing",gap);
    assert.ok(gap>=12);
    if (process.env.RSI_WEB_REPORT) await page.screenshot({path:join(process.env.RSI_WEB_REPORT,"bundle-"+locale+".png")});
    await market.getByRole("button",{name:locale==="en"?"Back to Discover":"返回 发现",exact:true}).click();
    assert.ok(await configure.evaluate(el=>el===document.activeElement));
    await configure.click();
    await field.focus();
    const reads=await page.evaluate(()=>{
      const env=window.__E2E__;
      env.slots.discardGeneration("package@1");
      return [env.bundleVisits.map(ctx=>ctx.props.view),env.bundleVisits.filter(ctx=>ctx.isActionValid()).length,env.marketOps];
    });
    console.info("package lifetime",JSON.stringify(reads));
    assert.deepEqual(reads,[["page","page"],0,["status"]]);
    assert.equal(await configure.count(),0);
    assert.equal(await search.inputValue(),"plan");
    assert.ok(await search.evaluate(el=>el===document.activeElement));
  } finally { await page.close(); }
}

async function checkMarketPages(context,origin,locale) {
  const page=await context.newPage();
  try {
    await page.goto(origin+"/workbench");
    const opener=page.locator('[data-action="open-plugins"]');
    if (!await opener.isVisible()) await page.locator('[data-action="toggle-navigation"]:visible').click();
    await opener.click();
    const installed=page.locator('[data-plugin-tab="installed"]');
    await installed.waitFor();
    const baseTabCount=await page.locator(".rsi-plugins-tabs").getByRole("tab").count();
    await page.evaluate(()=>{
      const env=window.__E2E__,mux=env.controller.mux;
      const call=mux.call.bind(mux);
      env.pagesRead=0;
      mux.call=(path,...args)=>{
        if (!path.includes("/package-market/status/")) return call(path,...args);
        const start=32*env.pagesRead++;
        return Promise.resolve({
          more:start<64,listing:null,default_source:null,
          installed:Array.from({length:32},(_,i)=>({name:"tool-"+(start+i),digest:"fixture"})),
        });
      };
    });
    const market=page.locator("#rsi-plugins-discover");
    await page.locator('[data-plugin-tab="discover"]').click();
    const search=market.locator(".rsi-market > input"),more=market.locator(".rsi-market > button");
    await search.fill(" TOOL-6 ");
    const visible=market.locator("[data-package]:visible");
    assert.equal(await visible.count(),1);
    await market.locator("[data-package]").evaluateAll(nodes=>{
      const env=window.__E2E__;
      env.scans=0;
      for (const row of nodes) {
        const dataset=row.dataset;
        Object.defineProperty(row,"dataset",{get(){ ++env.scans; return dataset; }});
      }
    });
    await more.click();
    const reads=await page.evaluate(()=>window.__E2E__.scans);
    console.info("old package reads",reads);
    assert.equal(reads,0);
    assert.equal(await visible.count(),5);
    assert.equal(await market.locator("[data-package] button:focus").evaluate(el=>el.closest("[data-package]").dataset.package),"tool-60");
    await search.fill("missing");
    await more.click();
    assert.equal(await visible.count(),0);
    assert.ok(await market.locator(".rsi-market-header button:focus").count());
    await search.clear();
    assert.equal(await visible.count(),96);
    assert.equal(await page.evaluate(()=>window.__E2E__.pagesRead),3);
  } finally { await page.close(); }
}

async function checkAddActions(context,origin,locale) {
  const page=await context.newPage();
  try {
    await page.goto(origin+"/workbench");
    const opener=page.locator('[data-action="open-plugins"]');
    if (!await opener.isVisible()) await page.locator('[data-action="toggle-navigation"]:visible').click();
    await opener.click();
    const installed=page.locator('[data-plugin-tab="installed"]');
    await installed.waitFor();
    const discover=page.locator('[data-plugin-tab="discover"]');
    const market=page.locator("#rsi-plugins-discover");
    await discover.click();
    await market.getByRole("button",{name: locale==="en"?"Refresh":"刷新"}).click();
    const summary=market.locator("summary");
    const openSource=market.locator("summary:visible, .rsi-discover-empty button:visible").first();
    await openSource.waitFor();
    const form=await market.locator("form").elementHandle();
    await page.evaluate(()=>{
      const env=window.__E2E__;
      env.sources=[];
      env.slots.forGeneration("source@1","source").register({
        slot:"plugins.add.actions",id:"custom",
        render(host,ctx) {
          env.sources.push(ctx);
          const action=document.createElement("button");
          action.type="button";
          action.className="rsi-btn";
          action.id="custom-source";
          action.textContent="Read guide";
          action.onclick=ctx.props.onDismiss;
          host.append(action);
        },
      });
    });
    const action=market.locator("#custom-source");
    assert.equal(await action.count(),0);
    await openSource.click();
    const input=market.locator('input[name="name"]');
    await input.fill("Library");
    await action.waitFor();
    if (process.env.RSI_WEB_REPORT) await page.screenshot({path:join(process.env.RSI_WEB_REPORT,"source-"+locale+".png")});
    await action.click();
    assert.ok(await summary.evaluate(el=>el===document.activeElement));
    await summary.click();
    await action.waitFor();
    await installed.click();
    assert.equal(await action.count(),0);
    await discover.click();
    await action.waitFor();
    await page.evaluate(()=>window.__E2E__.sources[0].props.onDismiss());
    assert.equal(await input.inputValue(),"Library");
    await action.focus();
    await page.evaluate(()=>window.__E2E__.slots.discardGeneration("source@1"));
    assert.ok(await summary.evaluate(el=>el===document.activeElement));
    await page.locator('[data-action="close-plugins"]').click();
    const retired=await form.evaluate(node=>{
      const env=window.__E2E__;
      const count=()=>env.rpcLog.filter(call=>call.path.includes("/package-market/discover/")).length;
      const before=count();
      node.dispatchEvent(new Event("submit",{cancelable:true}));
      return [env.sources.length,env.sources.filter(ctx=>ctx.isActionValid()).length,count()-before];
    });
    console.info("source retired",JSON.stringify(retired));
    assert.deepEqual(retired,[3,0,0]);
  } finally { await page.close(); }
}

async function checkPluginRows(context,origin,locale) {
  const page=await context.newPage();
  try {
    await page.goto(origin+"/workbench");
    const opener=page.locator('[data-action="open-plugins"]');
    if (!await opener.isVisible()) await page.locator('[data-action="toggle-navigation"]:visible').click();
    await opener.click();
    const installed=page.locator('[data-plugin-tab="installed"]');
    await installed.waitFor();
    const inventory=page.locator(".rsi-plugin-status");
    const summary=inventory.locator("summary");
    await summary.click();
    await inventory.getByText("fixture-0 (rsi.fixture)",{exact:true}).waitFor();
    const link=inventory.locator("[data-configure-row]");
    assert.equal(await link.count(),0);
    await page.evaluate(()=>{
      const env=window.__E2E__;
      const scope=env.slots.forGeneration("entry@1","entry");
      env.rowVisits=[];
      env.dropRow=scope.register({
        slot:"plugins.row.config",key:"rsi.fixture#fixture-0",id:"color",
        render(host,ctx) {
          env.rowVisits.push(ctx);
          const input=document.createElement("input");
          input.className="rsi-input";
          input.id="config-field";
          input.setAttribute("aria-label","Label");
          host.append(input);
        },
      });
      scope.register({
        slot:"plugins.detail.badge",id:"row",
        render(host,ctx) {
          const {subject}=ctx.props;
          if(subject.kind==="row"&&subject.row.enabled&&subject.row.moduleName==="rsi.fixture") host.textContent="Local "+subject.row.rowId;
        },
      });
    });
    const matches=await link.count();
    console.info("config rows",matches);
    assert.equal(matches,1);
    assert.equal(await page.evaluate(()=>window.__E2E__.rowVisits.length),0);
    await link.click();
    const title=page.locator('[data-factory="plugins.detail.shell"] h2');
    assert.equal(await title.textContent(),"fixture-0");
    assert.ok(await title.evaluate(el=>el===document.activeElement));
    assert.ok(await page.getByText("Local fixture-0",{exact:true}).isVisible());
    const field=page.locator("#config-field");
    await field.fill("Ocean");
    if (process.env.RSI_WEB_REPORT) await page.screenshot({path:join(process.env.RSI_WEB_REPORT,"row-"+locale+".png")});
    await page.evaluate(()=>window.__E2E__.slots.forGeneration("unused@1","unused").register({
      slot:"plugins.row.config",key:"rsi.fixture#absent",id:"unused", render(){},
    }));
    assert.equal(await field.inputValue(),"Ocean");
    await page.getByRole("button",{name:locale==="en"?"Back to plugins":"返回插件列表",exact:true}).click();
    assert.ok(await link.evaluate(el=>el===document.activeElement));
    await link.click();
    await field.focus();
    const end=await page.evaluate(()=>{
      const env=window.__E2E__;
      env.dropRow();
      return [env.rowVisits.map(ctx=>ctx.props.view),env.rowVisits.filter(ctx=>ctx.isActionValid()).length,
        env.rpcLog.filter(call=>call.path.includes("configuration/plugins/3")).length];
    });
    console.info("row visits",JSON.stringify(end));
    assert.deepEqual(end,[["page","page"],0,1]);
    assert.ok(await summary.evaluate(el=>el===document.activeElement));
    assert.equal(await link.count(),0);
    assert.equal(await field.count(),0);
  } finally { await page.close(); }
}

async function checkPluginSubjects(context,origin,locale) {
  const page=await context.newPage();
  try {
    await page.goto(origin+"/workbench");
    const opener=page.locator('[data-action="open-plugins"]');
    if (!await opener.isVisible()) await page.locator('[data-action="toggle-navigation"]:visible').click();
    await opener.click();
    const installed=page.locator('[data-plugin-tab="installed"]');
    await installed.waitFor();
    const baseTabCount=await page.locator(".rsi-plugins-tabs").getByRole("tab").count();
    await page.evaluate(()=>{
      const env=window.__E2E__,slots=env.slots;
      env.subjectViews=[];
      const scope=slots.forGeneration("library@1","library");
      for(const id of ["Tasks","Notes"]) scope.register({
        slot:"plugins.item",id,title:id,
        render(host,ctx) {
          if (ctx.props.view==="summary") { host.textContent="Planner"; return; }
          return slots.mountFactory("plugins.detail.shell",host,{title:id,description:"Planner"});
        },
      });
      const changes=slots.forGeneration("info@1","info");
      for (const [part,tag,label] of [["actions","button","Open notes"],["badge","span","Local"],["section","p","Saved on this device"]]) {
        changes.register({
          slot:"plugins.detail."+part,id:part,
          render(host,ctx) {
            env.subjectViews.push(ctx);
            const subject=ctx.props.subject;
            if (subject.kind!=="item"||subject.pluginId!=="library"||subject.id!=="Tasks") return;
            const node=document.createElement(tag);
            node.textContent=label;
            node.dataset.part=part;
            node.className=part==="badge"?"rsi-pill":part==="actions"?"rsi-btn":"rsi-muted-note";
            host.append(node);
          },
        });
      }
    });
    const total=()=>page.locator(".rsi-plugin-detail [data-part]").count();
    assert.equal(await page.evaluate(()=>window.__E2E__.subjectViews.length),0);
    const task=page.locator('[data-plugin-entry="Tasks"]');
    const back=page.getByRole("button",{name:locale==="en"?"Back to plugins":"返回插件列表",exact:true});
    await task.click();
    const count=await total();
    console.info("detail parts",count);
    assert.equal(count,3);
    const action=page.locator('[data-part="actions"]');
    const first=await action.elementHandle();
    if (process.env.RSI_WEB_REPORT) await page.screenshot({path:join(process.env.RSI_WEB_REPORT,"parts-"+locale+".png")});
    await page.evaluate(()=>window.__E2E__.slots.forGeneration("body@1","body").register({
      slot:"plugins.section.detail",id:"body",key:"library",render(host) { host.textContent="Tasks"; },
    }));
    assert.ok(await first.evaluate(el=>el.isConnected));
    await back.click();
    await page.locator('[data-plugin-entry="Notes"]').click();
    assert.equal(await total(),0);
    await back.click();
    await task.click();
    await action.focus();
    const counts=await page.evaluate(()=>{
      const env=window.__E2E__;
      env.slots.discardGeneration("info@1");
      return [env.subjectViews.length,env.subjectViews.filter(ctx=>ctx.isActionValid()).length];
    });
    console.info("detail retired",JSON.stringify(counts));
    assert.deepEqual(counts,[9,0]);
    assert.ok(await back.evaluate(el=>el===document.activeElement));
    await back.click();
    assert.ok(await task.evaluate(el=>el===document.activeElement));
  } finally { await page.close(); }
}

async function checkPluginDetail(context,origin,locale) {
  const page=await context.newPage();
  try {
    await page.goto(origin+"/workbench");
    const opener=page.locator('[data-action="open-plugins"]');
    if (!await opener.isVisible()) await page.locator('[data-action="toggle-navigation"]:visible').click();
    await opener.click();
    const installed=page.locator('[data-plugin-tab="installed"]');
    await installed.waitFor();
    const baseTabCount=await page.locator(".rsi-plugins-tabs").getByRole("tab").count();
    await page.evaluate(()=>{
      const env=window.__E2E__,slots=env.slots;
      env.detailVisits=[];
      const render=(host,ctx,name)=>{
        env.detailVisits.push(ctx);
        const title=document.createElement("h2"),field=document.createElement("input");
        title.textContent=name;
        title.id="current-detail";
        field.id="current-field";
        field.setAttribute("aria-label",name);
        host.append(title,field);
      };
      slots.forGeneration("book@1","book").register({
        slot:"plugins.item",id:"chapter",title:"Chapter",
        render(host,ctx) {
          if (ctx.props.view==="summary") host.textContent="Read";
          else render(host,ctx,"Book");
        },
      });
      env.installDetail=()=>slots.forGeneration("extra@1","extra").register({
        slot:"plugins.section.detail",key:"book",id:"chapters",
        render(host,ctx) { render(host,ctx,"Report"); },
      });
    });
    const row=page.locator('[data-plugin-entry="chapter"]');
    const before=await row.elementHandle();
    await row.click();
    const field=page.locator("#current-field"),title=page.locator("#current-detail");
    await field.focus();
    await page.evaluate(()=>{
      const env=window.__E2E__;
      env.releaseDetail=env.installDetail();
    });
    const late=await title.textContent();
    console.info("late detail",late);
    assert.equal(late,"Report");
    assert.ok(await title.evaluate(el=>el===document.activeElement));
    await field.focus();
    await page.evaluate(()=>window.__E2E__.releaseDetail());
    assert.equal(await title.textContent(),"Book");
    assert.ok(await title.evaluate(el=>el===document.activeElement));
    assert.ok(await before.evaluate(el=>el.isConnected));
    const retired=await page.evaluate(()=>{
      const env=window.__E2E__;
      env.detailVisits[1].props.clearSelection();
      return env.detailVisits.map(ctx=>ctx.isActionValid());
    });
    console.info("live details",JSON.stringify(retired));
    assert.deepEqual(retired,[false,false,true]);
    await page.evaluate(()=>window.__E2E__.detailVisits.at(-1).props.clearSelection());
    assert.ok(await row.evaluate(el=>el===document.activeElement));
    await page.evaluate(()=>window.__E2E__.installDetail());
    await row.click();
    assert.equal(await title.textContent(),"Report");
    await page.evaluate(()=>window.__E2E__.slots.discardGeneration("extra@1"));
    assert.equal(await title.textContent(),"Book");
    await field.focus();
    await page.evaluate(()=>window.__E2E__.slots.discardGeneration("book@1"));
    assert.equal(await title.count(),0);
    assert.ok(await page.locator(".rsi-mine-rail input:focus").count());
  } finally { await page.close(); }
}

async function checkPluginTabs(context,origin,locale) {
  const page=await context.newPage();
  try {
    await page.goto(origin+"/workbench");
    const opener=page.locator('[data-action="open-plugins"]');
    if (!await opener.isVisible()) await page.locator('[data-action="toggle-navigation"]:visible').click();
    await opener.click();
    const installed=page.locator('[data-plugin-tab="installed"]');
    await installed.waitFor();
    const baseTabCount=await page.locator(".rsi-plugins-tabs").getByRole("tab").count();
    await page.evaluate(()=>{
      const env=window.__E2E__;
      env.tabVisits=[];
      const scope=env.slots.forGeneration("boards@1","boards");
      env.addBoard=(id,title,order)=>scope.register({
        id,title,slot:"plugins.tab",order,
        render(host,ctx) {
          env.tabVisits.push(ctx);
          const board=document.createElement("button");
          board.className="rsi-btn";
          board.id="board-open";
          board.textContent=ctx.props.page??"Sprint";
          board.onclick=()=>ctx.props.openPage("Issues");
          host.append(board);
        },
      });
      env.endBoard=env.addBoard("board","Board",10);
    });
    const board=page.getByRole("tab",{name:"Board",exact:true});
    const seen=await board.count();
    console.info("board tab",seen);
    assert.equal(seen,1);
    await installed.focus();
    await installed.press("End");
    assert.ok(await board.evaluate(el=>el===document.activeElement));
    assert.equal(await page.evaluate(()=>window.__E2E__.tabVisits.length),0);
    await board.press("Enter");
    const open=page.locator("#board-open");
    await open.click();
    assert.equal(await open.textContent(),"Issues");
    const nav=page.locator(".rsi-plugins-tabs");
    const placement=await open.evaluate(el=>{
      const panel=el.closest('[role="tabpanel"]');
      return document.getElementById(panel.getAttribute("aria-labelledby")).getAttribute("aria-controls")===panel.id;
    });
    assert.ok(placement);
    if (process.env.RSI_WEB_REPORT) await page.screenshot({path:join(process.env.RSI_WEB_REPORT,"board-"+locale+".png")});
    await page.evaluate(()=>{
      const env=window.__E2E__;
      env.tabVisits[0].props.openPage("Retired");
      env.otherBoards=Array.from({length:72},(_,index)=>env.addBoard("rows"+index,"Other "+index,index));
    });
    assert.equal(await open.textContent(),"Issues");
    assert.ok(await nav.evaluate(el=>el.clientHeight<el.scrollHeight&&el.clientWidth>=el.scrollWidth-1));
    const panel=page.locator('[role="tabpanel"]:visible').filter({has:open});
    assert.ok(await panel.evaluate(el=>el.clientHeight>100));
    const back=panel.getByRole("button").first();
    const named=await back.textContent();
    console.info("tab destination",named);

    await back.click();
    assert.equal(await open.textContent(),"Sprint");
    const writes=await page.evaluate(()=>{
      const bar=document.querySelector(".rsi-plugins-tabs");
      const observer=new MutationObserver(()=>{});
      observer.observe(bar,{subtree:true,attributes:true,attributeFilter:["aria-selected","tabindex"]});
      bar.querySelector('[data-plugin-tab="installed"]').click();
      const count=observer.takeRecords().length;
      observer.disconnect();
      return count;
    });
    console.info("tab writes",writes);
    assert.ok(writes<=4);
    assert.equal(named,locale==="en"?"Back to Board":"返回 Board");
    assert.equal(await open.count(),0);
    await board.click();
    await open.focus();
    await page.evaluate(()=>window.__E2E__.endBoard());
    assert.equal(await installed.getAttribute("aria-selected"),"true");
    assert.ok(await installed.evaluate(el=>el===document.activeElement));
    const retired=await page.evaluate(()=>{
      const env=window.__E2E__;
      env.slots.discardGeneration("boards@1");
      return [env.tabVisits.length,env.tabVisits.filter(ctx=>ctx.isActionValid()).length];
    });
    console.info("board visits",JSON.stringify(retired));
    assert.deepEqual(retired,[4,0]);
    assert.equal(await nav.getByRole("tab").count(),baseTabCount);
  } finally { await page.close(); }
}

async function checkProviderSlots(context, origin, locale) {
  const page=await context.newPage();
  try {
    await page.goto(origin+"/workbench");
    await openSettingsPage(page);
    const tab=page.locator('[data-settings-tab="models"]');
    await tab.click();
    const card=page.locator('[data-deployment="deepseek-prod"]');
    const edit=card.locator('[data-action="edit-provider-deepseek-prod"]');
    await edit.click();
    await page.evaluate(()=>{
      const env=window.__E2E__, scope=env.slots.forGeneration("extras@1","extras");
      env.extraVisits=[];
      env.extraRetired=0;
      env.otherCard=false;
      scope.register({
        id:"other",slot:"settings.models.provider-card",key:"rsi.ai.provider.openai",
        render() { env.otherCard=true; },
      });
      env.dropExtra=scope.register({
        id:"deepseek",slot:"settings.models.provider-card",key:"rsi.ai.provider.deepseek",
        render(host,ctx) {
          env.extraVisits.push(ctx);
          const button=document.createElement("button");
          button.className="rsi-btn";
          button.id="provider-extra";
          button.textContent=document.documentElement.lang.startsWith("zh")?"管理套餐":"Manage plan";
          host.append(button);
          return ()=>env.extraRetired++;
        },
      });
      scope.register({
        id:"notes",slot:"settings.models.footer",
        render(host) {
          const input=document.createElement("input");
          input.id="models-note";
          input.setAttribute("aria-label","Notes");
          host.append(input);
        },
      });
    });
    const before=await card.elementHandle();
    const note=page.locator("#models-note");
    if (await note.count()) await note.fill("remember");
    if (await page.locator('[data-action="replace-credential"]').isVisible()) {
      await page.locator('[data-action="replace-credential"]').click();
    }
    await page.locator("#rsi-prov-secret").fill("fixture-only");
    await page.locator('[data-action="add-model-row"]').click();
    const kept=await before.evaluate(el=>el.isConnected);
    console.info("saved card retained",kept);
    assert.ok(kept);
    assert.ok(await page.locator("#rsi-model-id-1:focus").count());
    const extra=card.locator("#provider-extra");
    await extra.scrollIntoViewIfNeeded();
    if (process.env.RSI_WEB_REPORT) await page.screenshot({path:join(process.env.RSI_WEB_REPORT,"extra-"+locale+".png")});
    const target=await card.evaluate(el=>Math.min(...Array.from(el.querySelectorAll("button"),button=>{
      const rect=button.getBoundingClientRect();
      return Math.min(rect.height,rect.width);
    })));
    console.info("provider target",target);
    if (await page.evaluate(()=>matchMedia("(pointer: coarse)").matches)) assert.ok(target>=44);
    await page.locator('[data-action="remove-model-row-1"]').click();
    assert.ok(await page.locator('[data-action="toggle-model-row-0"]:focus').count());
    if (await page.locator('[data-action="replace-credential"]').isVisible()) {
      await page.locator('[data-action="replace-credential"]').click();
    }
    assert.equal(await page.locator("#rsi-prov-secret").inputValue(),"fixture-only");
    const facts=()=>page.evaluate(()=>{
      const env=window.__E2E__;
      const ctx=env.extraVisits.at(-1);
      const p=ctx.props;
      return [env.extraVisits.length,env.extraRetired,env.otherCard,ctx.isActionValid(),
        Object.keys(p).sort().join()==="configured,keyConfigured,provider"&&
        Object.keys(p.provider).sort().join()==="id,kind"&&
        p.provider.id==="deepseek-prod"&&p.provider.kind==="deepseek",p.configured,p.keyConfigured];
    });
    assert.deepEqual(await facts(),[1,0,false,true,true,true,true]);
    await page.evaluate(()=>{
      window.__E2E__.controller.setup.store.setState(s=>({...s,credentialByKey:{}}));
    });
    assert.deepEqual(await facts(),[2,1,false,true,true,true,false]);
    assert.equal(await note.inputValue(),"remember");
    await extra.focus();
    await page.evaluate(()=>window.__E2E__.dropExtra());
    assert.ok(await card.locator('[data-action^="edit-provider-"], [data-action^="remove-provider-"]').first().evaluate(e=>e===document.activeElement));
    const retired=await facts();
    console.info("card retired",JSON.stringify(retired));
    assert.deepEqual(retired,[2,2,false,false,true,true,false]);
    await note.focus();
    await page.evaluate(()=>window.__E2E__.slots.discardGeneration("extras@1"));
    assert.ok(await tab.evaluate(e=>e===document.activeElement));
    assert.equal(await note.count(),0);
  } finally { await page.close(); }
}

async function checkOnboarding(context,origin,locale) {
  const page=await context.newPage();
  try {
    await page.setViewportSize({width:1040,height:820});
    await page.goto(origin+"/workbench");
    await page.locator('[data-action="footer-menu"]').waitFor();
    await page.evaluate(locale=>{
      const env=window.__E2E__, child="settings.models.sign-in";
      env.steps=[];
      env.signs=[];
      env.conversation=blank=>env.controller.store.setState(s=>({...s,historyLoaded:true,
        entries:blank?[]:[{id:"working",turnId:"t",text:"Existing",role:"user"}],
      }));
      env.conversation(false);
      const hub=env.slots.forGeneration("welcome@1","welcome");
      hub.inject(child,scoped=>scoped.register({id:"sign",slot:child,render(host,ctx){
        env.signs.push(ctx);
        const dialog=document.createElement("dialog");
        dialog.ariaLabel=locale==="en"?"Welcome":"欢迎";
        dialog.className="rsi-card";
        const button=document.createElement("button");
        button.textContent=locale==="en"?"Continue":"继续";
        button.className="rsi-btn";
        button.dataset.next="";
        button.onclick=ctx.props.complete;
        dialog.append(button);
        host.append(dialog);
        dialog.showModal();
        return ()=>dialog.close();
      }}));
      hub.register({slot:"settings.launcher",id:"entry",render(host,ctx) {
        const button=document.createElement("button");
        button.textContent="Start";
        button.dataset.start="";
        button.onclick=()=>ctx.props.openOnboarding("access");
        host.append(button);
        env.start=ctx;
      }});
      hub.register({slot:"settings.onboarding",id:"intro",order:1,render(_,ctx){env.steps.push(ctx);}});
      env.step=()=>hub.register({slot:"settings.onboarding",id:"access",order:2,
        children:{[child]:{kind:"single",scope:"root"}},render(host,ctx){
          env.steps.push(ctx);
          const seat=host.appendChild(document.createElement("div"));
          ctx.authorizedSlots[child].mountOutlet(seat,{props:{complete:ctx.props.complete}});
        },
      });
      env.removeStep=env.step();
    },locale);
    const log=()=>page.evaluate(()=>window.__E2E__.steps.map(ctx=>[ctx.props.stepId,ctx.props.explicit,ctx.isActionValid()]));
    assert.deepEqual(await log(),[]);
    await page.evaluate(()=>window.__E2E__.conversation(true));
    const steps=await log();
    console.info("automatic onboarding",JSON.stringify(steps));
    assert.deepEqual(steps,[["intro",false,true]]);
    assert.equal(await page.locator("dialog[open]").count(),0);
    const prompt=page.locator('textarea[name="prompt"]');
    await prompt.fill("draft");
    await page.evaluate(()=>window.__E2E__.steps.at(-1).props.complete());
    const next=page.locator("[data-next]");
    await next.waitFor();
    assert.deepEqual(await log(),[["intro",false,false],["access",false,true]]);
    await next.click();
    assert.equal(await prompt.inputValue(),"draft");
    await page.evaluate(()=>{
      const env=window.__E2E__;
      env.signs[0].props.complete();
      env.steps[0].props.openSection("models");
      env.start.props.openOnboarding("missing");
    });
    assert.equal(await page.locator("dialog[open]").count(),0);
    await page.evaluate(()=>window.__E2E__.conversation(false));
    await page.locator("[data-start]").click();
    await next.waitFor();
    assert.deepEqual((await log()).at(-1),["access",true,true]);
    await page.evaluate(()=>window.__E2E__.removeStep());
    await next.waitFor({state:"detached"});
    await page.evaluate(()=>{
      const env=window.__E2E__;
      env.step();
      env.conversation(true);
    });
    assert.deepEqual((await log()).at(-1),["intro",false,true]);
    await page.evaluate(()=>window.__E2E__.slots.discardGeneration("welcome@1"));
    const removed=await page.evaluate(()=>{
      const env=window.__E2E__;
      return [env.steps.length,env.signs.length,[...env.steps,...env.signs].filter(ctx=>ctx.isActionValid()).length];
    });
    console.info("onboarding retired",JSON.stringify(removed));
    assert.deepEqual(removed,[4,2,0]);
  } finally { await page.close(); }
}

async function checkSettingsNotice(context,origin,locale) {
  const page=await context.newPage();
  try {
    await page.setViewportSize({width:1023,height:838});
    await page.goto(origin+"/workbench");
    await page.locator('[data-action="open-settings"]').waitFor();
    await page.evaluate(locale=>{
      const env=window.__E2E__, slots=env.slots, child="settings.launcher.notifications";
      env.notices=[];
      env.watches=0;
      env.retired=0;
      slots.forGeneration("alerts@1","alerts").inject(child,scoped=>{
        env.watches++;
        scoped.register({id:"updates",slot:child,render(host,ctx) {
          env.notices.push(ctx);
          const item=document.createElement("button");
          item.type="button";
          item.dataset.unread="";
          item.className="rsi-btn-ghost";
          item.textContent=locale==="en"?"Account update":"账户更新";
          item.onclick=ctx.props.openAccount;
          host.append(item);
        }});
        return ()=>{env.retired++;};
      });
      const hub=slots.forGeneration("account@1","account");
      hub.register({slot:"settings.section",id:"account",title:"Account",render(host){
        host.textContent="Fixture account";
      }});
      env.hideNotice=hub.register({slot:"settings.notice",id:"notices",
        children:{[child]:{kind:"single",scope:"root"}},render(host,ctx) {
          const holder=document.createElement("div");
          host.append(holder);
          ctx.authorizedSlots[child].mountOutlet(holder,{props:valid=>({
            active:true,openAccount(){if(valid())ctx.props.openSettings("account");},
          })});
        },
      });
    },locale);
    const counts=()=>page.evaluate(()=>{
      const env=window.__E2E__;
      return [env.watches,env.retired,env.notices.filter(n=>n.isActionValid()).length];
    });
    const before=await counts();
    console.info("notice injection",JSON.stringify(before));
    assert.deepEqual(before,[0,0,0]);
    const item=page.locator("[data-unread]");
    await page.setViewportSize({width:1024,height:838});
    await item.waitFor();
    assert.deepEqual(await counts(),[1,0,1]);
    await item.click();
    await page.locator('[data-settings-tab="account"][aria-selected="true"]').waitFor();
    await page.keyboard.press("Escape");
    assert(await item.evaluate(el=>el===document.activeElement));
    await page.setViewportSize({width:1023,height:838});
    await item.waitFor({state:"detached"});
    assert.deepEqual(await counts(),[1,1,0]);
    await page.evaluate(()=>window.__E2E__.notices[0].props.openAccount());
    assert.equal(await page.locator("dialog.rsi-modal").count(),0);
    await page.setViewportSize({width:390,height:838});
    await page.locator('[data-action="toggle-navigation"]:visible').click();
    await item.waitFor();
    assert.deepEqual(await counts(),[2,1,1]);
    const h=(await item.boundingBox()).height;
    if(await page.evaluate(()=>matchMedia("(pointer:coarse)").matches))assert(h>=44);
    if(process.env.RSI_WEB_REPORT) await page.screenshot({path:join(process.env.RSI_WEB_REPORT,"account-notice-"+locale+".png")});
    await page.keyboard.press("Escape");
    await item.waitFor({state:"detached"});
    assert.deepEqual(await counts(),[2,2,0]);
    await page.setViewportSize({width:1120,height:838});
    await item.focus();
    await page.evaluate(()=>window.__E2E__.hideNotice());
    assert(await page.locator('[data-action="footer-menu"]').evaluate(el=>el===document.activeElement));
    const after=await counts();
    assert.deepEqual(after,[3,3,0]);
    console.info("notice retired",JSON.stringify(after));
  } finally { await page.close(); }
}

async function checkGeneralChoices(context, origin, locale) {
  const page = await context.newPage();
  const problems = [];
  page.on("pageerror", error => problems.push(error.message));
  page.setDefaultTimeout(6_000);
  const capture = async name => {
    if (process.env.RSI_WEB_REPORT) await page.screenshot({path:join(process.env.RSI_WEB_REPORT,name+"-"+locale+".png")});
  };
  try {
    await page.setViewportSize({width:1440,height:900});
    await page.route("https://guide.example/**", route => route.fulfill({contentType:"text/html",body:"<p>Guide</p>"}));
    await page.goto(origin+"/workbench");
    await page.waitForFunction(() => window.__E2E__?.controller.preferences.store.getSnapshot().version);
    const open = () => openSidebarSettings(page);
    const close = () => page.locator('[data-action="close-settings"]').click();
    const toggle = option => page.locator("#rsi-setting-"+option);
    const links = toggle("display-link-opening");
    await open();
    assert.equal(await links.count(),0);
    await close();
    await chooseConversationAction(page,'[data-action="toggle-web-browser"]');
    await page.evaluate(async () => {
      const f = window.__E2E__;
      f.extraPresets = [
        {id:"minimal",name:"Minimal",description:null,source:"system",broken:null},
        {id:"ptc",name:"My PTC",description:null,source:"configured",broken:null},
      ];
      const catalog = await f.controller.setup.readAgentPresets();
      await f.controller.setup.setDefaultPreset("minimal",catalog.version);
    });
    await page.locator("#rsi-tab-trajectory").click();
    await open();
    await toggle("coding-tools").uncheck();
    await page.waitForFunction(() => !document.querySelector("#rsi-tab-trajectory"));
    assert.equal(await page.locator("#rsi-tab-chat").getAttribute("aria-selected"),"true");
    await capture("coding-disabled");
    await toggle("action-cards-enabled").uncheck();
    await links.selectOption("new-tab");
    await page.waitForFunction(() => window.__E2E__.controller.preferences.store.getSnapshot().link_opening === "new-tab");
    await capture("chat-choices");
    await page.locator('[data-settings-tab="agent-presets"]').click();
    const presets = page.locator(".rsi-preset-roster");
    await presets.locator('input[value="standard"]:checked').waitFor();
    assert.equal(await presets.locator('input[value="minimal"]').count(),0);
    assert.equal(await presets.locator('input[value="ptc"]').count(),1);
    await close();
    await page.evaluate(() => {
      const {controller} = window.__E2E__;
      controller.store.setState(s => ({...s, entries:[{id:"guide",role:"assistant",factSeq:1,turnId:"read",
        text:"[Read guide](https://guide.example/article)"}]}));
    });
    const link = page.locator('.rsi-entry-assistant a[href="https://guide.example/article"]');
    await link.waitFor();
    assert.equal(await page.locator('[data-action="inspect-trajectory"]').count(),0);
    const external = async ctrlKey => link.evaluate((anchor,ctrlKey) => {
      let external;
      document.addEventListener("click", event => {
        external = !event.defaultPrevented;
        event.preventDefault();
      }, {once:true});
      anchor.dispatchEvent(new MouseEvent("click",{bubbles:true,cancelable:true,ctrlKey}));
      return external;
    },ctrlKey);
    assert.equal(await external(false),true);
    await open();
    assert.equal(await links.inputValue(),"new-tab");
    await toggle("coding-tools").check();
    await toggle("action-cards-enabled").check();
    await links.selectOption("sidebar");
    await page.waitForFunction(() => {
      const p=window.__E2E__.controller.preferences.store.getSnapshot();
      return ["coding_tools","link_opening","action_cards_enabled"].every(k => !(k in p));
    });
    await close();
    await page.locator("#rsi-tab-trajectory").waitFor();
    await page.locator('[data-action="inspect-trajectory"]').first().waitFor();
    assert.equal(await external(true),true);
    await link.press("Enter");
    await page.frameLocator('iframe[title="guide.example"]').getByText("Guide").waitFor();
    await capture("sidebar-link");
    await page.locator("[data-close-browser-tab]").click();
    await page.evaluate(() => {
      const {controller} = window.__E2E__;
      controller.mux.connect = async () => controller.store.setState(s => ({...s,connected:true}));
      controller.store.setState(s => ({...s,connected:false}));
    });
    await page.locator('[data-action="reconnect"]').click();
    await page.locator(".rsi-connection").getByText(locale === "en" ? "Connected" : "已连接").waitFor();
    await page.evaluate(() => window.__E2E__.controller.store.setState(s => ({...s,connected:false,signInRequired:true})));
    await page.locator(".rsi-error-banner button").waitFor();
    assert.equal(await page.locator('[data-action="reconnect"]').count(),0);
    await capture("sign-in-required");
    assert.deepEqual(problems,[]);
  } finally { await page.close(); }
}

async function checkSettingsLauncher(context,origin,locale) {
  const page=await context.newPage();
  try {
    await page.setViewportSize({width:1120,height:840});
    await page.goto(origin+"/workbench");
    const builtin=page.locator('[data-action="open-settings"]');
    await page.locator('[data-action="footer-menu"]').click();
    await builtin.waitFor();
    await page.evaluate(()=>{
      const env=window.__E2E__;
      env.entrances=[];
      const owner=env.slots.forGeneration("launch@1","launch");
      env.replaceLauncher=slot=>owner.register({slot,id:slot,render(host,ctx) {
        env.entrances.push({slot,ctx});
        const trigger=slot==="settings.trigger";
        const item=document.createElement(trigger?"span":"button");
        item.textContent=ctx.props.wide?"Preferences":"P";
        item.dataset.entrance=slot;
        if (!trigger) {
          item.className="rsi-btn-ghost";
          item.setAttribute("aria-label","Preferences");
          item.onclick=()=>ctx.props.openSettings("remote");
        }
        host.append(item);
      }});
      env.replaceLauncher("settings.trigger");
    });
    const visible=()=>page.evaluate(()=>window.__E2E__.entrances.filter(({ctx})=>ctx.isActionValid()).map(({slot,ctx})=>[slot,ctx.props.wide]));
    const state=await visible();
    console.info("settings trigger",JSON.stringify(state));
    assert.deepEqual(state,[["settings.trigger",true]]);
    assert.equal(await builtin.getAttribute("aria-haspopup"),"dialog");
    assert.equal(await builtin.getAttribute("aria-expanded"),"false");
    assert.equal(await builtin.locator('[data-entrance]').evaluate(el=>el.parentElement.tagName),"SPAN");
    assert.equal(await builtin.getAttribute("aria-label"),locale==="en"?"Settings":"设置");
    const shortcut=await builtin.getAttribute("aria-keyshortcuts");
    if (await page.evaluate(()=>/Windows/.test(navigator.userAgent))) assert.equal(shortcut,"Control+,");
    await builtin.click();
    assert.equal(await builtin.getAttribute("aria-expanded"),"true");
    await page.keyboard.press("Escape");
    await page.evaluate(()=>{const env=window.__E2E__;env.restore=env.replaceLauncher("settings.launcher");});
    const launcher=page.locator('[data-entrance="settings.launcher"]');
    assert.deepEqual(await visible(),[["settings.launcher",true]]);
    await launcher.click();
    const selected=page.locator('[data-settings-tab="remote"][aria-selected="true"]');
    await selected.waitFor();
    const launched=await page.evaluate(()=>{
      const {props}=window.__E2E__.entrances.at(-1).ctx;
      return [props.settingsOpen,props.settingsShortcut??null];
    });
    assert.deepEqual(launched,[true,shortcut]);
    await page.keyboard.press("Escape");
    assert(await launcher.evaluate(el=>el===document.activeElement));
    await page.setViewportSize({width:1023,height:840});
    await launcher.filter({hasText:/^P$/}).waitFor();
    assert.deepEqual(await visible(),[["settings.launcher",false]]);
    const size=await launcher.evaluate(el=>[el.offsetWidth,el.offsetHeight,matchMedia("(pointer:coarse)").matches]);
    console.info("rail launcher",JSON.stringify(size));
    if(size[2]) assert(size[0]>=44&&size[1]>=44);
    await page.evaluate(()=>{const env=window.__E2E__;env.restoreOuter=env.replaceLauncher("sidebar.settings");});
    assert.deepEqual(await visible(),[["sidebar.settings",false]]);
    await page.evaluate(()=>{
      const env=window.__E2E__;
      for(const {ctx} of env.entrances) ctx.props.openSettings?.("models");
      env.restoreOuter();
    });
    assert.equal(await page.locator("dialog.rsi-modal").count(),0);
    await page.evaluate(()=>window.__E2E__.restore());
    assert.deepEqual(await visible(),[["settings.trigger",false]]);
    await page.setViewportSize({width:390,height:844});
    await builtin.waitFor({state:"detached"});
    assert.deepEqual(await visible(),[]);
    await page.locator('[data-action="toggle-navigation"]:visible').click();
    await page.locator('[data-action="footer-menu"]').click();
    await builtin.waitFor();
    assert.deepEqual(await visible(),[["settings.trigger",true]]);
    await page.evaluate(()=>window.__E2E__.slots.discardGeneration("launch@1"));
    assert.equal(await builtin.locator('[data-icon="settings"]').count(),1);
    console.info("settings shortcut",JSON.stringify(launched));
  } finally { await page.close(); }
}

async function checkRemoteSections(context, origin, locale) {
  const page=await context.newPage();
  const streams=()=>page.evaluate(()=>[...window.__E2E__.streams.values()].filter(s=>s.path.includes("/browser-pairing/")).length);
  try {
    await page.goto(origin+"/workbench");
    await openSettingsPage(page);
    await page.evaluate(locale=>{
      const env=window.__E2E__;
      env.parts=[];
      env.remotePart=(key,id)=>env.slots.forGeneration("parts@1","parts").register({
        slot:"settings.remoteConnection."+key,id,render(host,ctx) {
          env.parts.push(ctx);
          const button=document.createElement("button");
          button.dataset.remote=id;
          button.className="rsi-btn";
          button.textContent=locale==="en"?"Done":"完成";
          button.onclick=ctx.props.close;
          host.append(button);
        },
      });
      env.withdraw=env.remotePart("content","main");
      env.removeEnd=env.remotePart("extensions","end");
    },locale);
    assert.equal(await streams(),0);
    const remote=page.locator('[data-settings-tab="remote"]');
    await remote.click();
    const covered=await streams();
    console.info("covered devices",covered);
    assert.equal(covered,0);
    const main=page.locator('[data-remote="main"]');
    const end=page.locator('[data-remote="end"]');
    assert.deepEqual(await page.locator("[data-remote]").evaluateAll(els=>els.map(el=>el.dataset.remote)),["main","end"]);
    await main.focus();
    await page.evaluate(()=>window.__E2E__.withdraw());
    assert(await remote.evaluate(el=>el===document.activeElement));
    assert.equal(await streams(),1);
    const dialog=page.locator("dialog.rsi-modal");
    await checkRemoteRecovery(page,dialog);
    const field=dialog.locator(".rsi-remote form input");
    const form=await field.elementHandle();
    await end.focus();
    await page.evaluate(()=>{
      const env=window.__E2E__;
      env.removeEnd();
      env.parts[0].props.close();
    });
    assert(await remote.evaluate(el=>el===document.activeElement));
    assert(await form.evaluate(el=>el.isConnected&&el.value==="New device"));
    assert.equal(await streams(),1);
    await page.evaluate(()=>{const env=window.__E2E__;env.remotePart("extensions","end");});
    const spacing=await end.evaluate(button=>{
      const section=document.querySelector(".rsi-remote");
      const gap=button.getBoundingClientRect().top-section.getBoundingClientRect().bottom;
      const targets=[button,...section.querySelectorAll("input,select,button")].filter(el=>el.checkVisibility())
        .map(el=>Math.floor(el.getBoundingClientRect().height));
      return {gap,targets,touch:matchMedia("(pointer:coarse)").matches};
    });
    console.info("remote geometry",JSON.stringify(spacing));
    assert(spacing.gap>=12&&(!spacing.touch||Math.min(...spacing.targets)>=44));
    if(process.env.RSI_WEB_REPORT) await page.screenshot({path:join(process.env.RSI_WEB_REPORT,"remote-extension-"+locale+".png")});
    await page.evaluate(()=>{window.__E2E__.remotePart("content","main");});
    assert.equal(await streams(),0);
    assert(!(await form.evaluate(el=>el.isConnected)));
    await end.click();
    await dialog.waitFor({state:"detached"});
    await openSettingsPage(page);
    assert(await page.evaluate(()=>window.__E2E__.parts.every(ctx=>{
      ctx.props.close();
      return !ctx.isActionValid()&&Object.keys(ctx.props).join()==="close";
    })));
    assert(await dialog.isVisible());
    console.info("retired devices",await streams());
    assert.equal(await streams(),0);
  } finally { await page.close(); }
}

async function checkSectionFactory(context, origin, locale) {
  const page=await context.newPage();
  try {
    await page.goto(origin+"/workbench");
    const reads=()=>page.evaluate(()=>window.__E2E__.rpcLog.filter(c=>c.path.includes("/providers/read/1/read")).length);
    await page.evaluate(()=>{
      const env=window.__E2E__, slots=env.slots;
      env.pages=[];
      env.notes=slots.forGeneration("notes@1","notes").register({
        id:"notes",title:"Notebook",slot:"settings.section",render(host,ctx) {
          const text=document.createElement("input");
          text.id="page-note";
          host.append(text);
          env.notePage=ctx;
        },
      });
      env.installPage=cover=>slots.forGeneration("page@1","page").registerFactory("settings.section.view",{
        render(host,ctx) {
          env.pages.push(ctx);
          const panel=document.createElement("section");
          panel.dataset.view=ctx.props.id;
          panel.style.display="contents";
          host.append(panel);
          if (cover&&ctx.props.id==="models") {
            panel.textContent="Custom page";
            return;
          }
          ctx.props.placeContent(panel);
        },
      });
      env.removePage=env.installPage(true);
    });
    await openSettingsPage(page);
    const log=()=>page.evaluate(()=>window.__E2E__.pages.map(ctx=>[ctx.props.id,ctx.isActionValid()]));
    console.info("section pages",JSON.stringify(await log()));
    assert.deepEqual(await log(),[["general",true]]);
    await page.locator('[data-view="general"] .rsi-font-toggle').waitFor();
    await page.locator('[data-settings-tab="notes"]').click();
    const note=page.locator("#page-note");
    await note.fill("draft");
    const input=await note.elementHandle();
    await page.evaluate(()=>{
      const env=window.__E2E__;
      env.pages[0].props.close();
      env.slots.forGeneration("more@1","more").register({
        id:"extra",slot:"settings.section",render(host){host.textContent="Extra";},
      });
    });
    assert(await input.evaluate(el=>el.isConnected&&el===document.activeElement&&el.value==="draft"));
    await page.locator('[data-settings-tab="models"]').click();
    await page.locator('[data-view="models"]').filter({hasText:"Custom page"}).waitFor();
    const retired=await page.evaluate(()=>!window.__E2E__.notePage.isActionValid());
    console.info("page retired",retired);
    assert(retired);
    assert.equal(await reads(),0);
    await page.evaluate(()=>{
      const env=window.__E2E__;
      env.notePage.props.close();
      env.removePage();
    });
    const edit=page.locator('[data-action="edit-provider-deepseek-prod"]');
    await edit.waitFor();
    assert.equal(await reads(),1);
    await page.evaluate(()=>{window.__E2E__.installPage(false);});
    await page.locator('[data-view="models"] [data-action="edit-provider-deepseek-prod"]').click();
    const mounted=await log();
    assert.deepEqual(mounted,[["general",false],["notes",false],["models",false],["models",true]]);
    assert.equal(await reads(),1);
    await page.evaluate(()=>{
      const env=window.__E2E__;
      const host=document.createElement("div");
      for (const ctx of env.pages.slice(0,-1)) {
        ctx.props.close();
        ctx.props.placeContent(host);
      }
      if(host.firstChild) throw Error("retired page");
    });
    await page.locator('[data-section="provider-editor"]').waitFor();
    const keys=await page.evaluate(()=>Object.keys(window.__E2E__.pages.at(-1).props).sort());
    assert.deepEqual(keys,["close","id","placeContent"]);
    await page.evaluate(()=>window.__E2E__.pages.at(-1).props.close());
    assert.equal(await page.locator("dialog.rsi-modal").count(),0);
    assert((await log()).every(([,alive])=>!alive));
    console.info("page mounts",JSON.stringify(mounted));
  } finally { await page.close(); }
}

async function checkProviderProtocols(context, origin, locale) {
  const page = await context.newPage();
  try {
    await page.setViewportSize({width:1280,height:840});
    await page.goto(origin+"/workbench");
    await openSettingsPage(page);
    await page.locator('[data-settings-tab="models"]').click();
    const defaultRoute = page.locator("#rsi-default-route");
    await defaultRoute.press("Tab");
    assert.equal(await page.locator("#rsi-default-effort").evaluate(el=>getComputedStyle(el).outlineStyle),"solid");
    await page.locator('[data-action="add-provider"]').click();
    const builtIn = page.locator("#rsi-add-mode-catalog-panel");
    for (const [kind, endpoint] of [
      ["anthropic", "https://api.anthropic.com"],
      ["gemini", "https://generativelanguage.googleapis.com"],
    ]) {
      await builtIn.locator("#rsi-prov-family").selectOption(kind);
      assert.equal(await builtIn.locator("#rsi-prov-endpoint").inputValue(),endpoint);
      assert.equal(await builtIn.locator("#rsi-prov-path").count(),0);
    }
    await page.locator('[data-action="add-custom-route"]').click();
    const custom = page.locator("#rsi-add-mode-custom-panel");
    const family = custom.locator("#rsi-prov-family");
    const endpoint = custom.locator("#rsi-prov-endpoint");
    assert.deepEqual(await family.locator("option").evaluateAll(nodes=>nodes.map(n=>n.value)),
      ["openai","openai-compatible","anthropic","gemini"]);
    await endpoint.fill("https://gateway.invalid");
    for (const kind of ["anthropic","gemini","openai-compatible"]) {
      await family.selectOption(kind);
      assert.equal(await endpoint.inputValue(), "https://gateway.invalid");
      assert.equal(await custom.locator("#rsi-prov-path").count(),kind==="openai-compatible" ? 1 : 0);
      if (kind==="gemini" && process.env.RSI_WEB_REPORT) {
        await mkdir(process.env.RSI_WEB_REPORT,{recursive:true});
        await page.screenshot({path:join(process.env.RSI_WEB_REPORT,`model-protocols-${locale}.png`)});
        await page.setViewportSize({width:390,height:844});
        await endpoint.evaluate(el=>el.scrollIntoView({block:"center"}));
        assert(await custom.evaluate(el=>{
          const card = el.closest(".rsi-models-add-card");
          const footer = el.querySelector(".rsi-models-editor-footer");
          const field = el.querySelector("#rsi-prov-endpoint");
          return card.scrollWidth <= card.clientWidth &&
            field.getBoundingClientRect().bottom < footer.getBoundingClientRect().top;
        }));
        await page.screenshot({path:join(process.env.RSI_WEB_REPORT,`model-protocols-mobile-${locale}.png`)});
      }
    }
  } finally { await page.close(); }
}

async function checkProviderLifetime(context, origin, locale) {
  const page=await context.newPage();
  try {
    await page.goto(origin+"/workbench");
    await openSettingsPage(page);
    const models=page.locator('[data-settings-tab="models"]');
    await models.click();
    await page.locator('[data-action="edit-provider-deepseek-prod"]').click();
    const advBtn=page.locator('[data-section="provider-editor"] .rsi-models-fold-toggle',{hasText:locale==="en"?"Advanced settings":"高级设置"});
    await advBtn.click();
    const secret=page.locator("#rsi-prov-secret");
    const name=page.locator("#rsi-prov-deployment");
    await name.fill("test-draft");
    const slot=page.locator("#rsi-prov-slot");
    const keyHint=page.locator('[data-section="provider-editor"] .rsi-models-field').first().locator("p");
    const checks=()=>page.evaluate(()=>window.__E2E__.rpcLog.filter(c=>c.path.includes("provider-credentials/status/3")).length);
    const before=await checks();
    await slot.fill("test-env");
    const initial=await page.locator("#rsi-settings-panel").evaluateHandle(panel=>Array.from(panel.querySelectorAll("*")));
    await slot.press("Tab");
    await keyHint.filter({hasText:"TEST_KEY_VARIABLE"}).waitFor();
    const probe=await initial.evaluate(nodes=>({
      removed:nodes.filter(el=>!el.isConnected).length,
      stored:Object.hasOwn(window.__E2E__.controller.setup.store.getSnapshot().credentialByKey,"deepseek:test-env"),
    }));
    console.info("key lookup",JSON.stringify(probe));
    assert.deepEqual(probe,{removed:0,stored:false});
    await slot.fill("default");
    await slot.press("Tab");
    assert.equal(await checks()-before,1);
    await page.evaluate(()=>{window.__E2E__.slowKey=Promise.withResolvers();});
    await slot.fill("slow-key");
    await slot.press("Tab");
    await slot.fill("test-env");
    await slot.press("Tab");
    await keyHint.filter({hasText:"TEST_KEY_VARIABLE"}).waitFor();
    await page.evaluate(async()=>{
      window.__E2E__.slowKey.resolve();
      await new Promise(resolve=>setTimeout(resolve,0));
    });
    assert((await keyHint.textContent()).includes("TEST_KEY_VARIABLE"));
    assert(await page.locator('[data-action="unset-credential"]').isHidden());
    assert.equal(await checks()-before,3);
    await slot.fill("default");
    await slot.press("Tab");
    await page.locator('[data-action="replace-credential"]').click();
    await secret.fill("fixture-only");
    const refresh=await secret.evaluate(input=>{
      const store=window.__E2E__.controller.setup.store;
      store.setState(s=>({...s,credentialByKey:{...s.credentialByKey}}));
      return {same:input===document.getElementById("rsi-prov-secret"),retained:!input.isConnected&&!!input.value};
    });
    assert.equal(await secret.inputValue(),"fixture-only");
    const old=await page.locator('[data-section="provider-editor"]').elementHandle();
    const secretHandle=await secret.elementHandle();
    await page.locator('[data-settings-tab="general"]').click();
    const retired=await page.evaluate(async ([form, field])=>{
      const env=window.__E2E__;
      const count=env.rpcLog.length;
      const retained=!!field.value;
      const name=form.querySelector("#rsi-prov-deployment");
      name.value="stale";
      name.dispatchEvent(new Event("input",{bubbles:true}));
      field.value="fixture-retired";
      field.dispatchEvent(new Event("input",{bubbles:true}));
      form.querySelector('[data-action="save-provider"]').click();
      await new Promise(resolve=>setTimeout(resolve,0));
      return {retained,requests:env.rpcLog.length-count};
    }, [old, secretHandle]);
    await models.click();
    await page.waitForFunction(()=>!window.__E2E__.controller.setup.store.getSnapshot().loading);
    const current={sameDraft:(await name.inputValue())==="test-draft",blank:await page.locator('[data-action="replace-credential"]').isVisible()};
    console.info("key lifetime",JSON.stringify({refresh,retired,current}));
    assert.deepEqual(retired,{retained:false,requests:0});
    assert.deepEqual(refresh,{same:true,retained:false});
    assert.deepEqual(current,{sameDraft:true,blank:true});
    for (const exit of ["cancel","denied","close"]) {
      if (await page.locator('[data-action="replace-credential"]').isVisible()) {
        await page.locator('[data-action="replace-credential"]').click();
      }
      await secret.fill("fixture-only");
      const field=await secret.elementHandle();
      if (exit==="cancel") await page.locator('[data-section="provider-editor"]').getByRole("button",{name:locale==="en"?"Cancel":"取消",exact:true}).click();
      if (exit==="denied") await page.evaluate(()=>window.__E2E__.controller.setup.store.setState(s=>({...s,allowed:false})));
      if (exit==="close") await page.keyboard.press("Escape");
      assert(await field.evaluate(input=>!input.isConnected&&!input.value));
      if (exit==="cancel") await page.locator('[data-action="edit-provider-deepseek-prod"]').click();
      if (exit==="denied") await page.evaluate(()=>window.__E2E__.controller.setup.store.setState(s=>({...s,allowed:true})));
    }
  } finally { await page.close(); }
}

async function checkSettingsMarks(context, origin, locale) {
  const page=await context.newPage();
  try {
    await page.setViewportSize({width:1024,height:768});
    await page.goto(origin+"/workbench");
    await openSettingsPage(page);
    const tab=page.locator('[data-settings-tab="general"]');
    await tab.waitFor();
    const name=await tab.innerText();
    const touch=await page.evaluate(()=>matchMedia("(pointer:coarse)").matches);
    const controls=touch?".rsi-modal-header button:visible,.rsi-settings-navigation button:visible":".rsi-settings-navigation button:visible";
    const targets=await page.locator(controls).evaluateAll(nodes=>nodes.map(el=>Math.floor(el.getBoundingClientRect().height)));
    console.info("settings targets",JSON.stringify(targets));
    assert(targets.length>=5&&targets.every(px=>px>=(touch?44:40)));
    const sibling=page.locator('[data-settings-tab="models"]');
    const builtin=tab.locator('[data-icon="settings"]');
    await builtin.waitFor();
    const icons=page.locator('[data-slot="settings.section.icon"]');
    const register=()=>page.evaluate(()=>{
      const env=window.__E2E__;
      env.marks=[];
      const owner=env.slots.forGeneration("art@1","art");
      for(const id of ["general","models","missing"]) {
        owner.register({slot:"settings.section.icon",id,render(host,ctx) {
          env.marks.push(ctx);
          const glyph=document.createElement("span");
          glyph.dataset.mark=id;
          glyph.textContent=ctx.props.active?"◆":"◇";
          host.append(glyph);
        }});
      }
    });
    await register();
    const live=()=>page.evaluate(()=>window.__E2E__.marks.filter(ctx=>ctx.isActionValid()).map(ctx=>[ctx.props.size,ctx.props.active]));
    const marks=await live();
    console.info("settings icons",JSON.stringify(marks));
    assert.deepEqual(marks,[[16,true],[16,false]]);
    assert.equal(await icons.count(),2);
    assert.equal(await builtin.isVisible(),false);
    assert.equal(await page.getByRole("tab",{name,exact:true}).count(),1);
    assert(await icons.evaluateAll(els=>els.every(el=>el.tagName==="SPAN"&&el.inert&&el.ariaHidden==="true")));
    await sibling.click();
    await page.locator('[data-action="edit-provider-deepseek-prod"]').click();
    assert.equal(await tab.locator("[data-mark]").innerText(),"◇");
    assert.equal(await sibling.locator("[data-mark]").innerText(),"◆");
    if (await page.locator('[data-action="replace-credential"]').isVisible()) {
      await page.locator('[data-action="replace-credential"]').click();
    }
    const editor=page.locator("#rsi-prov-secret");
    await editor.fill("fixture-only");
    const input=await editor.elementHandle();
    const verify=()=>input.evaluate(el=>el.isConnected&&el===document.activeElement&&el.value==="fixture-only");
    if(process.env.RSI_WEB_REPORT) await page.screenshot({path:join(process.env.RSI_WEB_REPORT,"rail-marks-"+locale+".png")});
    await page.setViewportSize({width:767,height:732});
    await icons.first().waitFor({state:"detached"});
    assert.deepEqual(await live(),[]);
    assert(await verify());
    await page.setViewportSize({width:768,height:732});
    await icons.nth(1).waitFor();
    assert.deepEqual(await live(),[[16,false],[16,true]]);
    assert(await verify());
    await page.evaluate(()=>window.__E2E__.slots.discardGeneration("art@1"));
    await builtin.waitFor();
    assert(await verify());
    await register();
    await page.keyboard.press("Escape");
    assert.deepEqual(await live(),[]);
  } finally { await page.close(); }
}

async function checkRightbar(context, origin, locale) {
  const page=await context.newPage();
  const work=()=>page.evaluate(()=>{
    const calls=window.__E2E__.rpcLog;
    return ["/files/tree/","/workspace_review/","/session/terminal"].map(kind=>calls.filter(c=>c.path.includes(kind)).length);
  });
  try {
    await page.setViewportSize({width:390,height:796});
    await page.goto(origin+"/workbench");
    await page.evaluate(locale=>{
      const env=window.__E2E__;
      env.bars=[];
      env.attachBar=slot=>env.slots.forGeneration(slot+"@1",slot).register({
        slot,id:"reading",render(host,ctx){
          env.bars.push(ctx);
          const b=document.createElement("button");
          b.className="rsi-btn";
          b.dataset.bar=slot;
          b.textContent=locale==="en"?"Show workspace tools":"显示工作区工具";
          b.onclick=ctx.props.unavailable;
          host.append(b);
        }
      });
      env.attachBar("rightbar.session");
      env.attachBar("rightbar");
      env.app.dock.selectRightTab({kind:"builtin",tab:"files"});
    },locale);
    const root=page.locator('[data-bar="rightbar"]'),session=page.locator('[data-bar="rightbar.session"]');
    const close=page.locator('#rsi-inspector [data-action="close-inspector"]');
    const search=page.locator("#rsi-file-navigator").getByRole("searchbox");
    await root.waitFor();
    assert.equal(await session.count(),0);
    const height=(await root.boundingBox()).height;
    if(await page.evaluate(()=>matchMedia("(pointer:coarse)").matches)) assert(height>=44);
    await root.press("Enter");
    await session.waitFor();
    const selected=await page.evaluate(()=>{
      const {bars}=window.__E2E__;
      const ctx=bars.at(-1);
      bars[0].props.close();
      return [bars[0].isActionValid(),ctx.sessionId,ctx.props.tabId,ctx.props.width,ctx.props.viewportWidth];
    });
    assert.deepEqual(selected.slice(0,3),[false,"sess_a","files"]);
    assert(selected[3]>0 && selected[3]<=selected[4]);
    assert(await close.evaluate(el=>el===document.activeElement));
    if(process.env.RSI_WEB_REPORT) await page.screenshot({path:join(process.env.RSI_WEB_REPORT,"rightbar-"+locale+".png")});
    const covered=await work();
    assert.deepEqual(covered,[0,0,0]);
    await session.press("Enter");
    await search.waitFor();
    await page.locator(".rsi-file-dir-summary").waitFor();
    assert.deepEqual(await work(),[1,0,0]);
    await search.focus();
    await page.evaluate(()=>window.__E2E__.attachBar("rightbar"));
    await root.waitFor();
    assert(await close.evaluate(el=>el===document.activeElement));
    assert.equal(await page.evaluate(()=>window.__E2E__.fileWatches.size),0);
    const shortcut=await page.evaluate(()=>/Windows/.test(navigator.userAgent));
    if(shortcut) await root.press("Control+Alt+p");
    else {
      await root.press("Enter");
      await session.press("Enter");
    }
    await search.waitFor();
    assert(await (shortcut?search:close).evaluate(el=>el===document.activeElement));
    await close.click();
    await chooseConversationAction(page,'button[data-dock-tab="terminal"]');
    await root.waitFor();
    await page.evaluate(()=>window.__E2E__.app.dock.toggleSplit());
    const direct=await work();
    assert.deepEqual(direct,[2,0,0]);
    await page.evaluate(()=>{
      const env=window.__E2E__;
      env.oldBars=env.bars.slice();
      return env.controller.selectSession("sess_b");
    });
    assert(await root.isHidden(), "switching conversations closes the phone inspector");
    await page.locator('[data-action="open-inspector"]').click();
    await root.waitFor();
    await root.click();
    await session.waitFor();
    const retired=await page.evaluate(()=>{
      const env=window.__E2E__;
      for (const old of env.oldBars) old.props.close();
      return [env.oldBars.filter(ctx=>ctx.isActionValid()).length,env.bars.at(-1).sessionId];
    });
    assert.deepEqual(retired,[0,"sess_b"]);
    await page.evaluate(()=>window.__E2E__.bars.at(-1).props.close());
    await session.waitFor({state:"detached"});
    console.info("rightbar",JSON.stringify({covered,direct,height,retired,shortcut}));
  } finally { await page.close(); }
}

async function checkInspectorLayoutReload(context, origin) {
  const page = await context.newPage();
  try {
    await page.setViewportSize({width:1440,height:900});
    await page.goto(origin + "/workbench");
    await page.locator("[data-action=open-inspector]").click();
    await page.locator("[data-dock-action=pin-guide]").click();
    await page.locator("[data-guide=files]").click();
    const search = page.locator("[data-dock-host=files] input[type=search]");
    await search.fill("private query");
    const saved = await page.evaluate(() => localStorage.getItem("rsi.sidebar-right.v1"));
    assert(saved && saved.includes("guide") && !saved.includes("private query"));
    await page.reload();
    await search.waitFor();
    assert.equal(await search.inputValue(),"");
    assert.equal(await page.evaluate(() => window.__E2E__.app.dock.store.getSnapshot().guidePinned),true);
    await page.setViewportSize({width:390,height:844});
    await page.reload();
    await page.waitForFunction(() => !!window.__E2E__);
    assert.equal(await page.evaluate(() => window.__E2E__.app.dock.store.getSnapshot().rightOpen),false);
  } finally { await page.close(); }
}

async function checkInspectorGuide(context, origin, locale) {
  const page=await context.newPage();
  try {
    await page.setViewportSize({width:336,height:688});
    await page.goto(origin+"/workbench");
    const opener=page.locator('[data-action="open-inspector"]');
    const inspector=page.locator("#rsi-inspector");
    const start=inspector.locator(".rsi-inspector-start");
    const files=start.locator('[data-guide="files"]');
    await opener.click();
    await files.waitFor();
    await inspector.locator('[data-action="close-inspector"]').click();
    await inspector.waitFor({state:"hidden"});
    assert(await opener.evaluate(el=>el===document.activeElement));
    await page.evaluate(locale=>{
      const env=window.__E2E__,owner=env.slots.forGeneration("guide@1","guide");
      env.guide=[];
      env.install=(part,key,label)=>owner.register({
        slot:"sidebar.right.tab.guide"+part,id:key??(part||"main"),key,
        render(host,ctx){
          env.guide.push(ctx);
          const b=document.createElement("button");
          b.type="button";
          b.className="rsi-btn-ghost";
          b.dataset.guide=part||"main";
          b.textContent=label;
          b.onclick=()=>part===".actions"?ctx.props.dismiss():ctx.props.open("tasks");
          host.append(b);
        }
      });
      env.install(".entry","files",locale==="en"?"Browse workspace files":"浏览工作区文件");
      env.install(".actions",undefined,locale==="en"?"Dismiss":"收起");
    },locale);
    const choice=part=>start.locator('[data-guide="'+part+'"]');
    await opener.click();
    await choice(".entry").waitFor();
    assert.equal(await files.count(),0);
    const height=(await choice(".entry").boundingBox()).height;
    if(await page.evaluate(()=>matchMedia("(pointer:coarse)").matches)) assert(height>=44);
    assert(await start.evaluate(el=>el.scrollWidth<=el.clientWidth));
    if(process.env.RSI_WEB_REPORT) await page.screenshot({path:join(process.env.RSI_WEB_REPORT,"guide-"+locale+".png")});
    await choice(".actions").click();
    await inspector.waitFor({state:"hidden"});
    const hidden=await page.evaluate(()=>{
      const env=window.__E2E__;
      for(const ctx of env.guide) ctx.props.open("tasks");
      return [env.guide.length,env.guide.filter(ctx=>ctx.isActionValid()).length,env.app.dock.store.getSnapshot().rightOpen];
    });
    assert.deepEqual(hidden,[2,0,false]);
    await opener.click();
    await choice(".entry").press("Enter");
    await inspector.locator(".rsi-file-dir-summary").waitFor();
    await inspector.locator('[data-dock-tab-close], [data-close-dock-tab="files"]').first().click();
    await inspector.waitFor({state:"hidden"});
    await opener.click();
    await page.evaluate(locale=>{
      const env=window.__E2E__;
      env.remove=env.install("",undefined,locale==="en"?"Open tasks":"打开后台任务");
    },locale);
    await choice("main").waitFor();
    assert.equal(await choice(".entry").count(),0);
    assert.equal(await choice(".actions").count(),0);
    const identifiers=await page.evaluate(()=>{
      const ctx=window.__E2E__.guide.at(-1);
      ctx.props.open("unknown-tab");
      return ctx.props.entries.map(item=>item.tabId);
    });
    assert(identifiers.includes("terminal") && identifiers.includes("plugin:ext.notes:scratchpad"));
    await choice("main").click();
    assert.equal(await page.locator("#rsi-inspector-selected").getAttribute("data-dock-strip-tab"),"tasks");
    await inspector.locator('[data-close-dock-tab="tasks"]').click();
    await inspector.waitFor({state:"hidden"});
    await opener.click();
    await page.evaluate(()=>window.__E2E__.remove());
    await choice(".entry").waitFor();
    await page.evaluate(()=>window.__E2E__.controller.selectSession("sess_b"));
    assert.equal(await page.evaluate(()=>window.__E2E__.guide.filter(ctx=>ctx.isActionValid()).length),0);
    console.info("inspector guide",JSON.stringify({hidden,height,choices:identifiers.length}));
  } finally { await page.close(); }
}

async function checkTabMenu(context, origin, locale) {
  const page=await context.newPage();
  try {
    await page.setViewportSize({width:390,height:744});
    await page.goto(origin+"/workbench");
    await page.evaluate(locale=>{
      const env=window.__E2E__,dock=env.app.dock;
      dock.selectRightTab({kind:"plugin",key:"ext.notes:scratchpad"});
      dock.resetBrowserTabs([{kind:"https",title:"Reference",url:"https://fixture.invalid/docs"}]);
      dock.store.setState(s=>({
        ...s,
        openTabs:[
          {kind:"builtin",tab:"terminal"},
          {kind:"builtin",tab:"review"},
          {kind:"builtin",tab:"tasks"},
          ...s.openTabs,
        ],
      }));
      env.tabHooks=[];
      const owner=env.slots.forGeneration("menu@1","menu");
      const item=(host,ctx)=>{
        env.tabHooks.push(ctx);
        const b=document.createElement("button");
        b.setAttribute("role","menuitem");
        b.textContent=locale==="en"?"Copy tab title":"复制标签页标题";
        b.onclick=()=>{
          if (!ctx.isActionValid()) return;
          env.copied=(ctx.props.tab??ctx.props.target.value.tab).title;
          ctx.props.dismiss();
        };
        host.append(b);
      };
      owner.register({id:"inspect",slot:"sidebar.right.tab.menu.item",render:item});
      env.replace=()=>owner.register({id:"content",slot:"contextMenu.content",key:"tab",render:item});
    },locale);
    const menu=page.locator('.rsi-context-menu:popover-open');
    const action=menu.getByRole("menuitem").last();
    const terminal=page.locator('[data-dock-strip-tab="terminal"]');
    const review=page.locator('[data-dock-strip-tab="review"]');
    const browser=page.locator('[data-dock-strip-tab^="browser:"]');
    const calls=()=>page.evaluate(()=>window.__E2E__.rpcLog.filter(c=>/terminal|\/workspace_review\//.test(c.path)).length);
    const initial=await calls();
    await terminal.press("Shift+F10");
    await menu.waitFor();
    const title=await terminal.getAttribute("title");
    assert.equal(await menu.getAttribute("aria-label"),title);
    await page.keyboard.press("End");
    assert(await action.evaluate(el=>el===document.activeElement));
    const height=(await action.boundingBox()).height;
    if(await page.evaluate(()=>matchMedia("(pointer:coarse)").matches)) assert(height>=44);
    if(process.env.RSI_WEB_REPORT) await page.screenshot({path:join(process.env.RSI_WEB_REPORT,"tab-menu-"+locale+".png")});
    await page.keyboard.press("Enter");
    await menu.waitFor({state:"hidden"});
    assert(await terminal.evaluate(el=>el===document.activeElement));
    assert.equal(await page.evaluate(()=>window.__E2E__.copied),title);
    await review.click({button:"right"});
    await menu.waitFor();
    await page.evaluate(()=>window.__E2E__.tabHooks[0].props.dismiss());
    assert(await menu.isVisible());
    await page.keyboard.press("Escape");
    assert(await review.evaluate(el=>el===document.activeElement));
    const started=(await calls())-initial;
    assert.equal(started,0);
    assert.equal(await page.locator("#rsi-inspector-selected").getAttribute("data-dock-strip-tab"),"plugin:ext.notes:scratchpad");
    await page.evaluate(()=>{window.__E2E__.replace();});
    await browser.press("Shift+F10");
    await menu.waitFor();
    const target=await page.evaluate(()=>window.__E2E__.tabHooks.at(-1).props.target);
    assert.deepEqual(target,{kind:"tab",value:{sessionId:"sess_a",tab:{tabId:await browser.getAttribute("data-dock-strip-tab"),title:"Reference",selected:false}}});
    await page.evaluate(()=>{
      const {dock}=window.__E2E__.app;
      const [{id}]=dock.store.getSnapshot().browserTabs;
      dock.navigateBrowserTab(id,{kind:"https",title:"Docs",url:"https://fixture.invalid/more"});
    });
    await menu.waitFor({state:"hidden"});
    assert(await browser.evaluate(el=>el===document.activeElement));
    await browser.press("Shift+F10");
    await menu.locator('[data-menu-action="close"]').click();
    assert.equal(await browser.count(),0);
    const tasks=page.locator('[data-dock-strip-tab="tasks"]');
    await tasks.press("Shift+F10");
    await menu.locator('[data-menu-action="close"]').click();
    await tasks.waitFor({state:"hidden"});
    await page.evaluate(()=>window.__E2E__.app.dock.selectRightTab({kind:"builtin",tab:"tasks"}));
    await review.press("Shift+F10");
    await menu.waitFor();
    await page.evaluate(()=>window.__E2E__.controller.selectSession("sess_b"));
    await menu.waitFor({state:"hidden"});
    const retired=await page.evaluate(()=>window.__E2E__.tabHooks.filter(ctx=>ctx.isActionValid()).length);
    assert.equal(retired,0);
    console.info("tab menu",JSON.stringify({height,retired,started}));
  } finally { await page.close(); }
}

async function checkDocumentBodies(context, origin, locale) {
  const page=await context.newPage();
  try {
    await page.setViewportSize({width:390,height:812});
    await page.goto(origin+"/workbench");
    await page.evaluate(locale=>{
      const env=window.__E2E__,owner=env.slots.forGeneration("preview@1","preview");
      env.views=[];
      env.addView=(id,site,key)=>owner.register({
        slot:"sidebar.right.tab.document"+site,id,key,
        render(host,ctx){
          const p=ctx.props;
          env.views.push(ctx);
          const label=document.createElement("p");
          label.textContent=p.name;
          const b=document.createElement("button");
          b.className="rsi-btn";
          b.dataset.body=id;
          b.textContent=locale==="en"?"Use next viewer":"切换查看器";
          b.onclick=p.unavailable;
          host.append(label,b);
        }
      });
      env.addView("text","","text");
      env.addView("office","","office");
      env.addView("native",".office.native");
      env.addView("sheet",".office.spreadsheet","office");
      env.addView("paged",".office.pdf","office");
      owner.register({id:"fonts",slot:"sidebar.right.tab.document.office.native.action",render(host,ctx){
        const label=document.createElement("span");
        label.dataset.font=ctx.props.extension;
        label.textContent=locale==="en"?"Fonts":"字体";
        host.append(label);
      }});
      const files=["docs/notes.txt","Report.XLSX","Summary.docx","sales.csv"];
      env.controller.store.setState(s=>({...s,viewMode:"chat",activeSessionRunning:false,entries:[
        {id:"preview-user",turnId:"preview",role:"user",text:"Files"},
        {id:"preview-tool",turnId:"preview",role:"tool",toolName:"present",text:"",
         toolResult:{is_error:false,content:[],value:{presented:{version:1,files:files.map(path=>({
           path_hex:new TextEncoder().encode(path).toHex(),description:"",length:10,
         }))}}}},
        {id:"preview-answer",turnId:"preview",role:"assistant",text:"Ready"},
      ]}));
    },locale);
    const work=()=>page.evaluate(()=>{
      const env=window.__E2E__;
      return [env.rpcLog.filter(c=>/files\/(read-lines|read-bytes|workspace-body|tree)\//.test(c.path)).length,
        env.fileWatches?.size??0,document.querySelectorAll(".rsi-file-viewer :is(iframe, .rsi-inline-preview):not([hidden])").length];
    });
    const cards=page.locator(".rsi-delivery-card");
    const close=page.locator('#rsi-inspector [data-action="close-inspector"]');
    const pane=page.locator(".rsi-file-viewer");
    const button=id=>pane.locator('[data-body="'+id+'"]');
    for (const [index,last] of [[1,"sheet"],[2,"paged"],[3,"sheet"]]) {
      await cards.nth(index).click();
      await button("office").click();
      if(index!==3) {
        await button("native").waitFor();
        assert.equal(await page.locator("[data-font]").getAttribute("data-font"),index===1?"xlsx":"docx");
        await button("native").click();
      }
      await button(last).waitFor();
      assert.deepEqual(await work(),[0,0,0]);
      assert.equal(await pane.locator("iframe").count(),0);
      if(index===1 && process.env.RSI_WEB_REPORT) await page.screenshot({path:join(process.env.RSI_WEB_REPORT,"doc-view-"+locale+".png")});
      await close.click();
    }
    await cards.first().click();
    await button("text").waitFor();
    const initial=await work();
    assert.deepEqual(initial,[0,0,0]);
    await button("text").press("Enter");
    const frame=pane.locator(".rsi-inline-preview pre");
    await frame.waitFor();
    const opened=await work();
    assert.deepEqual(opened,[1,1,1]);
    assert(await page.locator('#rsi-inspector-content [aria-controls^="rsi-file-navigator"]').evaluate(el=>el===document.activeElement));
    assert.deepEqual(await pane.locator('[data-slot="sidebar.right.tab.document"]').evaluate(el=>[el.hidden,el.childElementCount]),[true,0]);
    await page.evaluate(()=>{const env=window.__E2E__;env.remove=env.addView("late","","text");});
    await button("late").waitFor();
    const hidden=await work();
    assert.deepEqual(hidden,[1,0,0]);
    await page.evaluate(()=>window.__E2E__.remove());
    await frame.waitFor();
    const resumed=await work();
    assert.deepEqual(resumed,[2,1,1]);
    await close.click();
    const retired=await page.evaluate(()=>{
      const env=window.__E2E__;
      for(const ctx of env.views) ctx.props.unavailable();
      return env.views.filter(ctx=>ctx.isActionValid()).length;
    });
    assert.equal(retired,0);
    assert.deepEqual(await work(),[2,0,0]);
    console.info("document bodies",JSON.stringify({initial,opened,hidden,resumed,retired}));
  } finally { await page.close(); }
}

async function checkDocumentActions(context, origin, locale) {
  const page=await context.newPage();
  const reads=()=>page.evaluate(()=>window.__E2E__.rpcLog.filter(c=>c.path.endsWith("/files/read-lines/1/read")).length);
  try {
    await page.setViewportSize({width:336,height:780});
    await page.goto(origin+"/workbench");
    await page.evaluate(locale=>{
      const env=window.__E2E__;
      env.docHooks=[];
      const owner=env.slots.forGeneration("doc@1","doc");
      env.addDoc=(site,key,text)=>owner.register({
        slot:"sidebar.right.tab.document."+site,id:key??site,key,render(host,ctx){
          env.docHooks.push(ctx);
          const b=document.createElement("button");
          b.className="rsi-btn-ghost";
          b.dataset.doc=key??site;
          b.textContent=text;
          b.onclick=ctx.props.retry??ctx.props.showNavigator;
          host.append(b);
        }
      });
      env.addDoc("actions",undefined,locale==="en"?"Locate":"定位");
      env.addDoc("action","image","Image");
      env.addDoc("unpreviewable",undefined,locale==="en"?"Retry preview":"重新预览");
      env.failFileRead=true;
      env.app.dock.selectRightTab({kind:"builtin",tab:"files"});
    },locale);
    const nav=page.locator("#rsi-file-navigator");
    const note=page.getByRole("button",{name:"notes.txt",exact:true});
    await nav.locator(".rsi-file-dir-summary").click();
    await note.click();
    const retry=page.locator('[data-doc="unpreviewable"]');
    const locate=page.locator('[data-doc="actions"]');
    const text=page.locator('[data-doc="text"]');
    const toggle=page.locator('#rsi-inspector-content [aria-controls^="rsi-file-navigator"]');
    await retry.waitFor();
    assert(await locate.isVisible());
    const retryHeight=(await retry.boundingBox()).height;
    const keys=await page.evaluate(()=>{
      const env=window.__E2E__;
      env.failFileRead=false;
      env.recovery=env.docHooks.at(-1);
      return Object.keys(env.recovery.props).sort();
    });
    assert.deepEqual(keys,["extension","kind","name","path","retry","showNavigator"]);
    await retry.press("Enter");
    await retry.waitFor({state:"detached"});
    const frame=page.locator(".rsi-file-viewer .rsi-inline-preview pre");
    await frame.waitFor();
    await page.evaluate(locale=>{
      const env=window.__E2E__;
      env.recovery.props.retry();
      env.removeText=env.addDoc("action","text",locale==="en"?"Find source file":"查找源文件");
    },locale);
    await text.waitFor();
    assert.equal(await page.locator('[data-doc="image"]').count(),0);
    assert.deepEqual(await page.evaluate(()=>{
      const env=window.__E2E__,p=env.docHooks.at(-1).props;
      return [p.kind,p.extension,p.name,p.path,env.recovery.isActionValid()];
    }),["text","txt","notes.txt","docs/notes.txt",false]);
    const height=(await text.boundingBox()).height;
    if(await page.evaluate(()=>matchMedia("(pointer:coarse)").matches)) assert(Math.min(retryHeight,height)>=44);
    assert(await page.locator("#rsi-inspector-content .rsi-file-preview").evaluate(el=>el.scrollWidth<=el.clientWidth));
    if(process.env.RSI_WEB_REPORT) await page.screenshot({path:join(process.env.RSI_WEB_REPORT,"doc-actions-"+locale+".png")});
    await text.focus();
    await page.evaluate(()=>window.__E2E__.removeText());
    assert(await toggle.evaluate(el=>el===document.activeElement));
    await locate.click();
    await note.waitFor();
    assert(await note.evaluate(el=>el===document.activeElement));
    await page.getByRole("button",{name:locale==="en"?"Close file preview":"关闭文件预览"}).click();
    await locate.waitFor({state:"detached"});
    assert.equal(await page.evaluate(()=>{
      const {docHooks}=window.__E2E__;
      for(const ctx of docHooks) ctx.props.retry?.();
      return docHooks.filter(ctx=>ctx.isActionValid()).length;
    }),0);
    const count=await reads();
    assert.equal(count,2);
    console.info("document actions",JSON.stringify({retryHeight,height,reads:count}));
  } finally { await page.close(); }
}

async function checkDeliveryActions(context, origin, locale) {
  const page=await context.newPage();
  const reads=()=>page.evaluate(()=>window.__E2E__.rpcLog.filter(c=>c.path.endsWith("/files/read-lines/1/read")).map(c=>c.req.input.path));
  try {
    await page.setViewportSize({width:390,height:812});
    await page.goto(origin+"/workbench");
    await page.evaluate(locale=>{
      const env=window.__E2E__;
      env.delivery=[];
      const owner=env.slots.forGeneration("delivery@1","delivery");
      env.offerFiles=()=>["deliverables.file.actions","deliverables.review.file.actions"].map(slot=>
        owner.register({slot,id:slot,render(host,ctx){
          env.delivery.push(ctx);
          const b=document.createElement("button");
          b.className="rsi-btn-ghost";
          b.textContent=locale==="en"?"View "+ctx.props.name:"查看 "+ctx.props.name;
          b.dataset.file=ctx.props.name;
          b.onclick=ctx.props.preview;
          host.append(b);
        }}));
      const files=["space dir/笔记 1.txt","notes.txt","readme.txt","summary.txt","intro.txt","end.txt"];
      env.controller.store.setState(s=>({...s,viewMode:"chat",activeSessionRunning:false,entries:[
        {id:"delivery-user",turnId:"delivery",role:"user",text:"Share the review files."},
        {id:"delivery-tool",turnId:"delivery",role:"tool",toolName:"present",text:"",
         toolResult:{is_error:false,content:[],value:{presented:{version:1,files:files.map(path=>({
           path_hex:new TextEncoder().encode(path).toHex(),description:"",length:10,
         }))}}}},
        {id:"delivery-answer",turnId:"delivery",role:"assistant",text:"Ready for review."},
      ]}));
    },locale);
    const actions=page.locator('[data-slot="deliverables.file.actions"] button');
    const more=page.locator(".rsi-deliveries summary");
    await more.click();
    const last=page.locator(".rsi-delivery-card").nth(5);
    await last.waitFor();
    const empty=await page.locator(".rsi-delivery .rsi-file-actions").count();
    console.info("empty action rows",empty);
    assert.equal(empty,0);
    await page.evaluate(()=>{
      const env=window.__E2E__;
      env.hideFiles=env.offerFiles();
    });
    await actions.nth(5).focus();
    await page.evaluate(()=>window.__E2E__.hideFiles.forEach(stop=>stop()));
    assert(await last.evaluate(el=>el===document.activeElement));
    assert.equal(await page.locator(".rsi-delivery .rsi-file-actions").count(),0);
    await more.click();
    await last.waitFor({state:"detached"});
    await page.evaluate(()=>{
      const env=window.__E2E__;
      env.hideFiles=env.offerFiles();
    });
    await actions.nth(3).waitFor();
    assert.equal(await actions.count(),4);
    const height=(await actions.first().boundingBox()).height;
    if(await page.evaluate(()=>matchMedia("(pointer:coarse)").matches)) assert(height>=44);
    assert(await actions.evaluateAll(els=>els.every(el=>el.closest(".rsi-delivery").scrollWidth<=el.closest(".rsi-delivery").clientWidth)));
    if (process.env.RSI_WEB_REPORT) await page.screenshot({path:join(process.env.RSI_WEB_REPORT,"deliveries-"+locale+".png")});
    await more.click();
    await actions.nth(5).waitFor();
    const initial=await reads();
    await more.evaluate(el=>{
      el.click();
      window.__E2E__.delivery.at(-1).props.preview();
    });
    await actions.nth(4).waitFor({state:"detached"});
    assert.deepEqual(await reads(),initial);
    await page.locator("#rsi-tab-trajectory").click();
    await actions.first().waitFor({state:"detached"});
    const retired=await page.evaluate(()=>{
      const hooks=window.__E2E__.delivery;
      for(const ctx of hooks) ctx.props.preview();
      return hooks.filter(ctx=>ctx.isActionValid()).length;
    });
    assert.equal(retired,0);
    assert.deepEqual(await reads(),initial);
    await page.locator("#rsi-tab-chat").click();
    const reopen=()=>page.evaluate(()=>{
      const current=window.__E2E__.delivery.findLast(ctx=>ctx.isActionValid() && ctx.props.name==="笔记 1.txt");
      current.props.preview();
    });
    await actions.first().evaluate(button=>{button.click();button.click();});
    const body=page.locator(".rsi-file-viewer .rsi-inline-preview pre");
    await body.waitFor();
    await reopen();
    const path=Buffer.from("space dir/笔记 1.txt").toString("hex");
    const shared=await reads();
    assert.deepEqual(shared.slice(initial.length),[path]);
    const change=kind=>page.evaluate(kind=>{
      const env=window.__E2E__;
      env.fileBody=kind;
      [...env.fileWatches].find(w=>w.input.path==="space dir/笔记 1.txt")[kind]();
    },kind);
    await change("invalidate");
    await body.filter({hasText:"invalidate"}).waitFor();
    await change("disconnect");
    await reopen();
    await body.filter({hasText:"disconnect"}).waitFor();
    const current=await reads();
    assert.deepEqual(current.slice(shared.length),[path,path]);
    await page.evaluate(()=>{
      const env=window.__E2E__;
      env.app.dock.selectRightTab({kind:"builtin",tab:"review"});
      return env.controller.loadDiffReview();
    });
    const review=page.locator('[data-slot="deliverables.review.file.actions"] button');
    await review.and(page.locator('[data-file="one.txt"]')).waitFor();
    await review.focus();
    await page.evaluate(()=>window.__E2E__.hideFiles[1]());
    await review.waitFor({state:"detached"});
    assert.equal(await page.locator('[data-slot="deliverables.review.file.actions"]').count(),0);
    assert.equal(await page.evaluate(()=>document.activeElement.id),"rsi-inspector-selected");
    await page.evaluate(()=>{window.__E2E__.offerFiles();});
    await review.and(page.locator('[data-file="one.txt"]')).waitFor();
    await page.locator('[data-review-control="file"]').selectOption("two.txt");
    await review.and(page.locator('[data-file="two.txt"]')).waitFor();
    await page.evaluate(()=>{
      const env=window.__E2E__;
      env.previous=env.delivery.slice();
      return env.controller.selectSession("sess_b");
    });
    await review.and(page.locator('[data-file="two.txt"]')).waitFor({state:"detached"});
    assert.equal(await page.evaluate(()=>{
      const hooks=window.__E2E__.previous;
      for(const ctx of hooks) ctx.props.preview();
      return hooks.filter(ctx=>ctx.isActionValid()).length;
    }),0);
    assert.deepEqual(await reads(),current);
    console.info("file actions",JSON.stringify({height,retired,reads:shared.length-initial.length,fresh:current.length-shared.length}));
  } finally { await page.close(); }
}

async function checkNavigatorParts(context, origin, locale) {
  const page=await context.newPage();
  try {
    await page.setViewportSize({width:336,height:780});
    await page.goto(origin+"/workbench");
    await page.evaluate(locale=>{
      const env=window.__E2E__;
      env.parts=[];
      env.hooks=[];
      const slot="sidebar.right.tab.files.actions";
      env.slots.forGeneration("search@1","search").register({slot,id:"find",render(host,ctx){
        env.hooks.push(ctx);
        const b=document.createElement("button");
        b.className="rsi-btn-ghost";
        b.textContent=locale==="en"?"Find in workspace":"搜索工作区";
        b.onclick=ctx.props.focusSearch;
        host.append(b);
      }});
      env.wrap=()=>{
        const owner=env.slots.forGeneration("tree@1","tree");
        for (const name of ["navigator","tree","navigator.toggle"]) {
          owner.registerFactory("sidebar.files."+name,{render(host,ctx) {
            const box=document.createElement(name==="navigator.toggle"?"span":"div");
            box.dataset.part=name;
            host.append(box);
            ctx.props.placeContent(box);
            env.parts.push(ctx);
          }});
        }
      };
      env.app.dock.selectRightTab({kind:"builtin",tab:"files"});
    },locale);
    const nav=page.locator("#rsi-file-navigator");
    const search=nav.getByRole("searchbox");
    const folder=nav.locator(".rsi-file-dir-summary");
    const action=nav.locator('[data-slot="sidebar.right.tab.files.actions"] button');
    const note=page.getByRole("button",{name:"notes.txt",exact:true});
    const toggle=page.locator('#rsi-inspector-content [aria-controls^="rsi-file-navigator"]');
    const reads=()=>page.evaluate(()=>window.__E2E__.rpcLog.filter(c=>c.path.endsWith("/files/tree/1/read")).length);
    await folder.press("Enter");
    await note.waitFor();
    await action.click();
    assert(await search.evaluate(el=>el===document.activeElement));
    await search.fill("note");
    await nav.locator('[data-file-toolbar-action="new-file"]').click();
    const field=nav.locator(".rsi-file-inline-form input");
    await field.fill("new-notes.md");
    await field.evaluate(el=>el.setSelectionRange(2,5));
    const fieldNode=await field.elementHandle();
    const treeReads=await reads();
    await page.evaluate(()=>window.__E2E__.wrap());
    const state=async()=>fieldNode.evaluate(el=>[el.isConnected,document.activeElement===el,el.selectionStart,el.selectionEnd]);
    const active=await state();
    console.info("wrapped prompt",JSON.stringify(active));
    assert.deepEqual(active,[true,true,2,5]);
    assert.deepEqual(await page.evaluate(()=>{
      const env=window.__E2E__;
      return [env.parts.length,env.hooks[0].props.absolutePath===env.controller.localSessionWorkspace];
    }),[3,true]);
    assert.equal(await search.inputValue(),"note");
    assert.equal(await field.inputValue(),"new-notes.md");
    await page.evaluate(()=>window.__E2E__.slots.discardGeneration("tree@1"));
    assert.deepEqual(await state(),active);
    await field.press("Escape");
    await search.fill("");
    await note.waitFor();
    assert.equal(await folder.getAttribute("aria-expanded"),"true");
    assert.equal(await reads(),treeReads);
    assert(await nav.evaluate(el=>el.scrollWidth===el.clientWidth));
    const sizes=await nav.evaluate(host=>[host.querySelector("input[type=search]"),...host.querySelectorAll("button")].filter(el=>el.offsetHeight).map(el=>el.offsetHeight));
    console.info("visible file controls",JSON.stringify(sizes));
    if (await page.evaluate(()=>matchMedia("(pointer:coarse)").matches)) assert(sizes.length>0&&sizes.every(h=>h>=44));
    if (process.env.RSI_WEB_REPORT) await page.screenshot({path:join(process.env.RSI_WEB_REPORT,"navigator-"+locale+".png")});
    await note.click();
    await nav.waitFor({state:"hidden"});
    await page.evaluate(()=>window.__E2E__.wrap());
    await toggle.locator('[data-part="navigator.toggle"] svg').waitFor();
    assert(await nav.isHidden());
    assert.equal(await toggle.getAttribute("aria-expanded"),"false");
    await toggle.press("Enter");
    assert.equal(await toggle.getAttribute("aria-expanded"),"true");
    await note.waitFor();
    assert.equal(await reads(),treeReads);
    await page.evaluate(()=>window.__E2E__.controller.selectSession("sess_b"));
    const retired=await page.evaluate(()=>{
      const env=window.__E2E__,host=document.createElement("div");
      for (const ctx of env.parts.slice(0,6)) ctx.props.placeContent(host);
      return [host.childElementCount,env.parts.slice(0,6).filter(ctx=>ctx.isActionValid()).length,
        env.hooks.slice(0,2).filter(ctx=>ctx.isActionValid()||ctx.props.absolutePath).length];
    });
    assert.deepEqual(retired,[0,0,0]);
    console.info("file parts",JSON.stringify({retired,treeReads}));
  } finally { await page.close(); }
}

async function checkInspectorBodies(context, origin, locale) {
  const page=await context.newPage();
  try {
    await page.setViewportSize({width:1120,height:860});
    await page.goto(origin+"/workbench");
    await page.evaluate(locale=>{
      const env=window.__E2E__;
      env.bodies=[];
      env.renderTab=key=>{
        const owner=env.slots.forGeneration("custom-"+key+"@1","custom-"+key);
        return owner.register({
          id:"panel",slot:"sidebar.right.pane.tab",key,
          render(host,ctx) {
            env.bodies.push(ctx);
            const button=document.createElement("button");
            button.dataset.nativeTab=ctx.props.tabId;
            button.className="rsi-btn";
            button.textContent=locale==="en"?"Show original":"显示原视图";
            button.onclick=ctx.props.showNative;
            host.append(button);
          },
        });
      };
      env.renderTab("files");
      env.renderTab("terminal");
      env.renderTab("ext.notes:scratchpad");
      env.app.dock.selectRightTab({kind:"builtin",tab:"files"});
      env.app.dock.store.setState(s=>({
        ...s,
        openTabs:[
          {kind:"builtin",tab:"files"},
          {kind:"builtin",tab:"terminal"},
          {kind:"plugin",key:"ext.notes:scratchpad"},
        ],
      }));
    },locale);
    const panel=page.locator("#rsi-inspector-content");
    const selected=page.locator("#rsi-inspector-selected");
    const native=key=>panel.locator('[data-native-tab="'+key+'"]');
    const clickTab=key=>page.locator('[data-dock-strip-tab="'+key+'"]').click();
    const rpc=()=>page.evaluate(()=>{
      const calls=window.__E2E__.rpcLog;
      return ["/files/tree/1/read","/session/terminal/5/mutation","/session/terminal-shells/1/read"]
        .map(tail=>calls.filter(c=>c.path.endsWith(tail)).length);
    });
    await native("files").waitFor();
    assert(!await panel.getByRole("searchbox").count());
    await clickTab("terminal");
    await native("terminal").waitFor();
    await clickTab("plugin:ext.notes:scratchpad");
    await native("plugin:ext.notes:scratchpad").focus();
    const covered=await rpc();
    assert.deepEqual(covered,[0,0,0]);
    assert.equal((await page.evaluate(()=>window.__E2E__.getDockStats())).dockMountCount,0);
    await page.evaluate(()=>window.__E2E__.bodies[0].props.showNative());
    assert(await native("plugin:ext.notes:scratchpad").isVisible());
    await page.setViewportSize({width:390,height:844});
    if (process.env.RSI_WEB_REPORT) await page.screenshot({path:join(process.env.RSI_WEB_REPORT,"bodies-"+locale+".png")});
    const height=(await native("plugin:ext.notes:scratchpad").boundingBox()).height;
    if (await page.evaluate(()=>matchMedia("(pointer:coarse)").matches)) assert(height>=44);
    await native("plugin:ext.notes:scratchpad").press("Enter");
    await panel.locator("#rsi-e2e-dock-input").waitFor();
    assert(await selected.evaluate(el=>el===document.activeElement));
    await clickTab("files");
    const shortcut=await page.evaluate(()=>/Windows/.test(navigator.userAgent));
    await native("files").press(shortcut ? "Control+Alt+p" : "Enter");
    const search=panel.getByRole("searchbox");
    await search.waitFor();
    assert(await (shortcut ? search : selected).evaluate(el=>el===document.activeElement));
    await page.waitForFunction(()=>window.__E2E__.rpcLog.some(c=>c.path.endsWith("/files/tree/1/read")));
    const restored=await rpc();
    assert.deepEqual(restored,[1,0,0]);
    await clickTab("terminal");
    await native("terminal").focus();
    await page.evaluate(()=>window.__E2E__.slots.discardGeneration("custom-terminal@1"));
    await panel.locator(".rsi-terminal-pane").waitFor();
    assert.equal(await page.locator(".rsi-dock-header").count(),1);
    await page.evaluate(()=>{window.__E2E__.removeTerminal=window.__E2E__.renderTab("terminal");});
    await native("terminal").waitFor();
    assert(!await panel.locator(".rsi-terminal-pane").count());
    await selected.waitFor({state:"attached"});
    await page.evaluate(()=>window.__E2E__.app.dock.toggleRight());
    const retired=await page.evaluate(()=>window.__E2E__.bodies.map(ctx=>ctx.isActionValid()));
    assert(retired.length>=6 && retired.every(active=>!active));
    console.info("covered reads",JSON.stringify({covered,restored,retired:retired.length,height,shortcut}));
  } finally { await page.close(); }
}

async function checkInspectorTitles(context, origin, locale) {
  const page=await context.newPage();
  try {
    await page.setViewportSize({width:920,height:710});
    await page.goto(origin+"/workbench");
    const navigation=await page.evaluate(()=>{
      const {app:{dock}}=window.__E2E__;
      dock.selectRightTab({kind:"plugin",key:"ext.notes:scratchpad"});
      dock.resetBrowserTabs([{kind:"https",title:"Reference",url:"https://fixture.invalid/docs"}]);
      const tab=document.getElementById("rsi-inspector-selected");
      tab.focus();
      const before=tab.parentElement;
      const [{id}]=dock.store.getSnapshot().browserTabs;
      dock.navigateBrowserTab(id,{kind:"https",title:"Documents",url:"https://fixture.invalid/more"});
      return [tab.isConnected,document.activeElement===tab,before.isConnected];
    });
    console.info("tab navigation",JSON.stringify(navigation));
    assert.deepEqual(navigation,[true,true,true]);
    const selected=page.locator("#rsi-inspector-selected");
    const browser=page.locator('[data-dock-strip-tab^="browser:"]');
    await page.evaluate(()=>{
      const env=window.__E2E__;
      env.labels=[];
      const registrar=env.slots.forGeneration("captions@1","captions");
      for (const key of ["ext.notes:scratchpad","browser"]) {
        registrar.register({
          id:key,key,slot:"sidebar.right.pane.tab.title",render(host,ctx) {
            env.labels.push(ctx);
            const name=document.createElement("strong");
            name.textContent=ctx.props.title;
            host.append(name);
          },
        });
      }
    });
    assert.equal(await selected.locator(":scope > .rsi-dock-tab-title strong").textContent(),"Live Scratchpad");
    assert.equal(await selected.getAttribute("aria-label"),"Live Scratchpad");
    assert.equal(await browser.locator("strong").textContent(),"Documents");
    await selected.press("ArrowLeft");
    assert(await browser.evaluate(el=>document.activeElement===el));
    const inspect=()=>page.evaluate(()=>window.__E2E__.labels.map(ctx=>[ctx.props.title,ctx.props.selected,ctx.isActionValid()]));
    await page.evaluate(()=>{
      const {dock}=window.__E2E__.app;
      const [{id}]=dock.store.getSnapshot().browserTabs;
      dock.navigateBrowserTab(id,{kind:"https",title:"Examples",url:"https://fixture.invalid/pages"});
    });
    assert(await browser.evaluate(el=>document.activeElement===el));
    assert.deepEqual(await inspect(),[["Live Scratchpad",true,true],["Documents",false,false],["Examples",false,true]]);
    if (process.env.RSI_WEB_REPORT) await page.screenshot({path:join(process.env.RSI_WEB_REPORT,"captions-"+locale+".png")});
    await page.evaluate(()=>{
      const {dock}=window.__E2E__.app;
      dock.closeBrowserTab(dock.store.getSnapshot().browserTabs[0].id);
    });
    assert(await selected.evaluate(el=>document.activeElement===el));
    assert.equal(await page.locator('.rsi-dock-tab[tabindex="0"]').count(),1);
    await page.evaluate(()=>window.__E2E__.controller.selectSession("sess_b"));
    const after=await inspect();
    assert(after.every(r=>!r[2]), "the new Session starts with its own closed inspector");
    await page.evaluate(()=>window.__E2E__.app.dock.selectRightTab({kind:"plugin",key:"ext.notes:scratchpad"}));
    assert.equal((await inspect()).filter(r=>r[2]).length,1);
    await page.evaluate(()=>window.__E2E__.app.dock.toggleRight());
    const closed=await inspect();
    assert(closed.every(r=>!r[2]));
    console.info("inspector titles",JSON.stringify(closed));
  } finally { await page.close(); }
}

async function checkInspectorPeers(context, origin, locale) {
  const page=await context.newPage();
  try {
    await page.setViewportSize({width:1520,height:900});
    await page.goto(origin+"/workbench");
    await page.evaluate(()=>{
      const env=window.__E2E__;
      const {dock}=env.app;
      dock.selectRightTab({kind:"builtin",tab:"review"});
      dock.toggleSplit();
      dock.autoOpenPluginTab("ext.notes:scratchpad");
      dock.store.setState(s=>({...s,openTabs:[{kind:"builtin",tab:"files"},...s.openTabs]}));
      dock.toggleFullscreen();
    });
    const input=page.locator('.rsi-dock-secondary input[type="search"]');
    await input.fill("note");
    await page.locator("#rsi-e2e-dock-input").fill("Keep this");
    await input.focus();
    const observed=await page.evaluate(async()=>{
      const env=window.__E2E__;
      const initial=env.rpcLog.length;
      const current=document.activeElement;
      const selected=document.getElementById("rsi-e2e-dock-input");
      const header=document.querySelector(".rsi-dock-header");
      const peer=env.slots.forGeneration("other@1","other");
      const add=()=>peer.register({slot:"sidebar.right.tab",id:"demo",order:55,title:"Other",render(host){host.textContent="Other";}});
      for (let i=0;i<8;i++) add()();
      await new Promise(requestAnimationFrame);
      return {primary:selected.isConnected,secondary:current.isConnected,header:header.isConnected,
        focused:document.activeElement===current,
        reads:env.rpcLog.slice(initial).filter(c=>c.path.endsWith("/files/tree/1/read")).length};
    });
    console.info("inspector siblings",JSON.stringify(observed));
    assert.deepEqual(observed,{primary:true,secondary:true,header:true,focused:true,reads:0});
    await page.evaluate(()=>{
      const env=window.__E2E__;
      const selected=document.getElementById("rsi-inspector-selected");
      selected.focus();
      const add=env.slots.forGeneration("before@1","before").register({
        slot:"sidebar.right.tab",id:"another",order:-5,title:"Another",render(){}
      });
      add();
      if (document.activeElement!==selected) throw Error("Tab lost focus");
      document.querySelector('.rsi-dock-secondary input[type="search"]').focus();
      const reg=env.slots.forGeneration("ext.notes@1","ext.notes");
      const renders=[];
      const render=(host,ctx)=>{ renders.push(ctx);host.textContent="Replacement"; };
      for (const title of ["Notes","Notebook"]) {
        reg.register({slot:"sidebar.right.tab",id:"scratchpad",title,render});
      }
      if (renders.length!==2 || renders[0].isActionValid() || !renders[1].isActionValid()) throw Error("Stale tab");
    });
    await page.getByText("Replacement",{exact:true}).waitFor();
    assert(await input.evaluate(el=>el===document.activeElement));
    assert.equal(await input.inputValue(),"note");
    if (process.env.RSI_WEB_REPORT) await page.screenshot({path:join(process.env.RSI_WEB_REPORT,"peers-"+locale+".png")});
    const switched=await page.evaluate(async()=>{
      const env=window.__E2E__,{dock}=env.app;
      const start=env.rpcLog.length,field=document.activeElement;
      const header=document.querySelector(".rsi-dock-header");
      const strip=document.querySelector(".rsi-dock-tablist");
      const first=document.querySelector('[data-dock-strip-tab="files"]');
      const rootWatch=[...env.fileWatches].find(w=>w.input.path==="");
      for(const tab of ["tasks","review","tasks","review"]) dock.selectRightTab({kind:"builtin",tab});
      await new Promise(requestAnimationFrame);
      return {
        field:field.isConnected,focus:document.activeElement===field,
        header:header.isConnected,strip:strip.isConnected,first:first.isConnected,
        reads:env.rpcLog.slice(start).filter(c=>c.path.endsWith("/files/tree/1/read")).length,
        watching:env.fileWatches.has(rootWatch),
      };
    });
    console.info("switch primary",JSON.stringify(switched));
    assert.deepEqual(switched,{field:true,focus:true,header:true,strip:true,first:true,reads:0,watching:true});
    assert.equal(await input.inputValue(),"note");
    const selected=page.locator("#rsi-inspector-selected");
    assert.equal(await selected.getAttribute("data-dock-strip-tab"),"review");
    await selected.press("ArrowRight");
    await page.locator('[data-dock-strip-tab="tasks"]').press("Enter");
    assert.equal(await selected.getAttribute("data-dock-strip-tab"),"tasks");
    assert.equal(await input.inputValue(),"note");
    const side=page.locator(".rsi-dock-secondary");
    await input.fill("");
    await side.locator(".rsi-file-dir-summary").click();
    await side.getByRole("button",{name:"notes.txt",exact:true}).click();
    const frame=side.locator(".rsi-inline-preview pre");
    await frame.waitFor();
    await frame.evaluate(el=>{window.beforeSwitch=el;});
    const docReads=()=>page.evaluate(()=>window.__E2E__.rpcLog.filter(c=>c.path.endsWith("/files/read-lines/1/read")).length);
    const before=await docReads();
    await page.locator('[data-dock-strip-tab="review"]').click();
    assert(await frame.evaluate(el=>window.beforeSwitch===el));
    assert.equal(await docReads(),before);
    if(process.env.RSI_WEB_REPORT) await page.screenshot({path:join(process.env.RSI_WEB_REPORT,"retained-"+locale+".png")});
    await page.locator('[data-dock-strip-tab="files"]').click();
    assert.equal(await selected.getAttribute("data-dock-strip-tab"),"files");
    assert(await frame.evaluate(el=>window.beforeSwitch===el));
    await page.locator('[data-dock-action="split"]').click();
    assert.equal(await page.locator(".rsi-dock-secondary").count(),0);
    assert.equal(await page.locator(".rsi-dock-header").count(),1);
  } finally { await page.close(); }
}

async function checkCommandResult(context, origin, locale) {
  const page=await context.newPage();
  try {
    await page.setViewportSize({width:390,height:844});
    await page.goto(origin+"/workbench");
    await page.evaluate(locale=>{
      const env=window.__E2E__;
      env.results=[];
      env.rejectCommand=true;
      env.slots.forGeneration("result@1","result").register({
        slot:"conversation.chat.commandview",id:"result",key:"plan",
        render(host,ctx) {
          env.results.push(ctx);
          const button=document.createElement("button");
          button.className="rsi-btn-ghost";
          button.textContent=locale==="en"?"Plan accepted · Dismiss":"已接受计划 · 关闭";
          button.onclick=ctx.props.dismiss;
          host.append(button);
        },
      });
    },locale);
    const prompt=page.locator("textarea[name=prompt]");
    const selectPlan=async()=>{
      await prompt.fill("/plan");
      await page.getByRole("option",{name:/\/plan\b/}).click();
      await page.locator('[data-command-pill="plan"]').waitFor();
      await prompt.fill("Review only");
    };
    const submit=page.locator('[data-action="send-prompt"]');
    const result=page.locator('[data-slot="conversation.chat.commandview"] button');
    await selectPlan();
    await submit.click();
    await page.getByText("The command revision changed",{exact:true}).waitFor();
    assert.equal(await result.count(),0);
    await page.evaluate(()=>{window.__E2E__.rejectCommand=false;window.__E2E__.controller.clearError();});
    await submit.click();
    await result.waitFor();
    assert.deepEqual(await page.evaluate(()=>window.__E2E__.results.map(r=>r.props.node)),[
      {id:"rsi.plan-policy.command",name:"plan",outcome:{kind:"committed",control_seq:43}}]);
    const height=(await result.boundingBox()).height;
    if (await page.evaluate(()=>navigator.maxTouchPoints>0)) assert(height>=44);
    await result.focus();
    if (process.env.RSI_WEB_REPORT) await page.screenshot({path:join(process.env.RSI_WEB_REPORT,"commands-"+locale+".png")});
    await result.press("Enter");
    assert(await prompt.evaluate(el=>document.activeElement===el));
    assert(!await result.count());
    await selectPlan();
    await page.evaluate(()=>{window.__E2E__.holdReply=true;});
    await submit.click();
    await page.waitForFunction(()=>!!window.__E2E__.reply);
    await page.evaluate(async()=>{
      const env=window.__E2E__;
      await env.controller.selectSession("sess_b");
      await env.controller.selectSession("sess_a");
      env.reply();
    });
    await page.evaluate(()=>new Promise(requestAnimationFrame));
    assert(!await result.count());
    const counts=await page.evaluate(()=>{
      const env=window.__E2E__;
      return [env.results.length,env.results[0].isActionValid(),env.rpcLog.filter(c=>c.path.includes("/command-status/")).length];
    });
    assert.deepEqual(counts,[1,false,0]);
    console.info("command result",JSON.stringify({height,counts}));
  } finally { await page.close(); }
}

async function checkChatNodes(context, origin, locale) {
  const page=await context.newPage();
  try {
    await page.setViewportSize({width:390,height:844});
    let requests=0;
    await page.route("**/chart-node.svg",route=>{
      requests++;
      return route.fulfill({contentType:"image/svg+xml",body:'<svg xmlns="http://www.w3.org/2000/svg" width="120" height="55"><rect width="120" height="55" fill="#375477"/></svg>'});
    });
    await page.goto(origin+"/workbench");
    await page.evaluate(locale=>{
      const env=window.__E2E__;
      env.nodes=[];
      const zh=locale!=="en";
      env.layer=kind=>{
        const gen=env.slots.forGeneration(kind+"@1",kind);
        gen.register({
          slot:"conversation.chat.node",key:kind,order:1,id:"card",
          render(host,ctx) {
            const node={ctx,count:0};
            env.nodes.push(node);
            const user=ctx.props.kind==="user";
            const b=document.createElement("button");
            b.className="rsi-btn-ghost";
            b.dataset.node=kind;
            const draw=()=>{
              if (env.broken) throw Error("failed");
              node.count++;
              b.textContent=user?ctx.props.text:(zh?"查看图表":"Show chart")+(ctx.props.entry.streaming?"…":"");
            };
            b.onclick=()=>env.slots.discardGeneration(kind+"@1");
            host.append(b);
            draw();
            return ctx.props.subscribe(draw);
          },
        });
      };
      const question={id:"u",turnId:"t",role:"user",text:zh?"对比两个地区":"Compare the regions",factSeq:1};
      env.answer=(i,streaming=true)=>{
        const reply={id:"n",turnId:"t",role:"assistant",factSeq:2,streaming,
          text:"![Chart](/chart-node.svg)\n\n```ts\nvalue = "+i+"\n```"};
        env.controller.store.setState(s=>({...s,activeSessionRunning:streaming,
          entries:streaming?[question]:[question,reply],liveEntries:streaming?[reply]:[],
        }));
      };
      env.layer("assistant-step");
      env.answer(0);
    },locale);
    const q=page.locator('[data-entry-id="u"]');
    const a=page.locator('[data-entry-id="n"]');
    const show=a.locator("[data-node]");
    const seen=()=>page.evaluate(()=>window.__E2E__.nodes.map(({ctx,count})=>
      [count,ctx.isActionValid(),!!ctx.props.entry,!!ctx.props.text]));
    await a.waitFor();
    assert.equal(await show.count(),1,"assistant rows route by node kind");
    await show.focus();
    if (await page.evaluate(()=>matchMedia("(pointer:coarse)").matches)) assert((await show.boundingBox()).height>=44);
    await page.evaluate(()=>{
      const env=window.__E2E__;
      env.layer("user");
      for(let i=1;i<=32;i++) env.answer(i);
      env.answer(33,false);
    });
    assert(await show.evaluate(el=>el===document.activeElement));
    assert.deepEqual(await seen(),[[34,true,true,true],[1,true,true,true]]);
    assert.equal(requests,0);
    assert.equal(await a.locator("img,pre").count(),0);
    assert.equal(await q.locator("[data-node=user]").count(),1);
    assert.equal(await a.locator(".rsi-copy-message").count(),1);
    if (process.env.RSI_WEB_REPORT) await page.screenshot({path:join(process.env.RSI_WEB_REPORT,"nodes-"+locale+".png")});
    await show.press("Enter");
    await a.locator("img").evaluate(el=>el.decode());
    assert.equal(requests,1);
    assert.equal(await a.locator("pre").innerText(),"value = 33");
    assert(await a.locator(".rsi-copy-message").evaluate(el=>el===document.activeElement));
    await page.locator("#rsi-tab-trajectory").click();
    assert.deepEqual(await seen(),[[34,false,false,false],[1,false,false,false]]);
    await page.locator("#rsi-tab-chat").click();
    await q.locator("[data-node=user]").waitFor();
    await page.evaluate(()=>{
      const env=window.__E2E__;
      env.answer(34);
      env.layer("assistant-step");
      env.broken=true;
      env.answer(35);
    });
    assert.equal(await a.locator("pre").innerText(),"value = 35");
    assert(!await show.count());
    assert.equal(await page.evaluate(()=>{
      const env=window.__E2E__;
      env.broken=false;
      env.slots.discardGeneration("assistant-step@1");
      env.layer("assistant-step");
      const old=env.nodes.at(-1).ctx;
      env.slots.forGeneration("new@1","new").register({
        slot:"conversation.chat.node",key:"assistant-step",id:"card",order:0,
        render(host){host.textContent="Next";},
      });
      let stale=0;
      old.props.subscribe(()=>stale++);
      env.answer(36);
      return stale;
    }),0);
    await page.evaluate(()=>window.__E2E__.controller.selectSession("sess_b"));
    const records=await seen();
    assert(records.every(r=>!r[1]&&!r[2]&&!r[3]));
    console.info("chat nodes",JSON.stringify(records));
  } finally { await page.close(); }
}

async function checkSelectionActions(context, origin, locale) {
  const page=await context.newPage();
  try {
    await page.setViewportSize({width:390,height:844});
    await page.goto(origin+"/workbench");
    await page.evaluate(locale=>{
      const env=window.__E2E__;
      const zh=locale!=="en";
      env.controller.store.setState(s=>({...s,entries:[{role:"assistant",id:"select",text:zh
        ?"请核对**第二张**图的读数。\n\n这里是下一段。"
        :"Check the **second** chart.\n\nThis is the next paragraph.",turnId:"q",factSeq:3}]}));
      const area=()=>document.querySelector('[data-entry-id="select"] .rsi-entry-body');
      env.select=(index=0,show=true)=>{
        const el=area().querySelectorAll("p")[index];
        getSelection().selectAllChildren(el);
        if (show) el.dispatchEvent(new KeyboardEvent("keyup",{bubbles:true,key:"Shift"}));
      };
      env.menu=()=>{
        const el=area().querySelector("p");
        const evt=new MouseEvent("contextmenu",{bubbles:true,cancelable:true,clientX:380,clientY:106});
        el.dispatchEvent(evt);
        return evt.defaultPrevented;
      };
      env.selections=[];
      env.installSelection=key=>{
        env.slots.forGeneration(key+"@1",key).register({
          slot:"conversation.chat.text-interaction",key,id:key,order:1,
          render(host,ctx) {
            env.selections.push(ctx);
            const b=document.createElement("button");
            b.type="button";
            b.className="rsi-quote-selection-btn";
            b.textContent=zh?"复制选中内容":"Copy selection";
            b.dataset.trigger=ctx.props.trigger;
            b.onclick=()=>{
              env.selected=ctx.props.readText();
              ctx.props.clearSelection();
              ctx.props.dismiss();
            };
            host.append(b);
          },
        });
      };
    },locale);
    const action=page.locator(".rsi-text-interaction");
    const quote=action.locator("[data-action=quote-selection]");
    const native=()=>page.evaluate(()=>window.__E2E__.select());
    assert(!await page.evaluate(()=>window.__E2E__.menu()));
    await native();
    await quote.waitFor();
    const old=await quote.elementHandle();
    const selected=await page.evaluate(()=>window.getSelection().toString());
    const bounds=()=>action.evaluate(el=>{
      const r=el.getBoundingClientRect();
      const t=document.querySelector("#rsi-conversation-transcript").getBoundingClientRect();
      return r.top>=t.top-1 && r.bottom<=t.bottom+1 && r.left>=t.left-1 && r.right<=t.right+1;
    });
    assert(await bounds());
    if (process.env.RSI_WEB_REPORT) await page.screenshot({path:join(process.env.RSI_WEB_REPORT,"quote-"+locale+".png")});
    await page.evaluate(()=>window.__E2E__.installSelection("selection"));
    const copy=action.locator("[data-trigger=selection]");
    await copy.waitFor();
    await old.evaluate(el=>el.click());
    assert.equal(await page.locator(".rsi-quote-chip").count(),0,"retired native action is inert");
    await copy.click();
    assert.equal(await page.evaluate(()=>window.__E2E__.selected),selected);
    await action.waitFor({state:"detached"});
    await native();
    await copy.waitFor();
    const stale=await page.evaluate(()=>{
      const env=window.__E2E__;
      const old=env.selections.at(-1).props;
      env.select(1,false);
      const text=old.readText();
      old.clearSelection();
      return [text,!!getSelection().toString()];
    });
    assert.deepEqual(stale,[null,true]);
    await action.waitFor({state:"detached"});
    await native();
    await copy.focus();
    await page.evaluate(()=>window.__E2E__.slots.discardGeneration("selection@1"));
    assert(await quote.evaluate(el=>el===document.activeElement));
    await quote.press("Enter");
    assert.equal(await page.locator(".rsi-quote-chip").getAttribute("title"),selected);
    assert(await page.evaluate(()=>{
      const env=window.__E2E__;
      env.installSelection("contextmenu");
      return env.menu();
    }));
    await action.locator("[data-trigger=contextmenu]").waitFor();
    assert(await bounds());
    await page.keyboard.press("Escape");
    await action.waitFor({state:"detached"});
    await native();
    await page.evaluate(()=>window.__E2E__.controller.selectSession("sess_b"));
    await action.waitFor({state:"detached"});
    assert(await page.evaluate(()=>window.__E2E__.selections.every(ctx=>!ctx.isActionValid()&&ctx.props.readText()===null)));
  } finally { await page.close(); }
}

async function checkReplyImages(context, origin, locale) {
  const page = await context.newPage();
  try {
    await page.setViewportSize({width:390,height:844});
    const reads=[];
    await page.route("**/fixture-reply-*.svg",async route=>{
      const req=route.request();
      reads.push([new URL(req.url()).pathname,!!req.headers().referer]);
      if (req.url().includes("missing")) return route.fulfill({status:404});
      return route.fulfill({contentType:"image/svg+xml",headers:{"Cache-Control":"no-store"},
        body:'<svg xmlns="http://www.w3.org/2000/svg" width="96" height="48"><rect width="96" height="48" fill="#33426b"/></svg>'});
    });
    await page.goto(origin+"/workbench");
    await page.evaluate(locale=>{
      const env=window.__E2E__;
      env.media=[];
      env.paint=()=>{
        env.slots.forGeneration("images@1","images").register({
          id:"images",slot:"conversation.chat.message.images",order:1,render(host,ctx) {
            env.media.push(ctx);
            const b=document.createElement("button");
            b.className="rsi-btn-ghost";
            b.dataset.replyImage=ctx.props.align;
            b.textContent=(locale==="en"?"View ":"查看 ")+ctx.props.images[0].name;
            b.onclick=()=>ctx.props.openImage(0);
            host.append(b);
          },
        });
      };
      const append=env.textStream();
      env.picture=(text,streaming=true)=>{
        const entry={id:"graph",turnId:"plot",role:"assistant",streaming,text,textCursor:streaming ? append(text) : undefined};
        env.controller.store.setState(s=>({...s,entries:streaming?[]:[entry],liveEntries:streaming?[entry]:[]}));
      };
      const zh=locale!=="en";
      env.plot="!["+(zh?"北区":"North")+"](/fixture-reply-a.svg)";
      env.detail=zh?" 北区这周的读数高于上周。南区的数据请参阅下方的第二张图。":" North readings increased since last week.";
      env.other="\n!["+(zh?"南区":"South")+"](/fixture-reply-b.svg) !["+(zh?"旧地图":"Previous map")+"](/fixture-reply-missing.svg)";
      env.picture(env.plot);
    },locale);
    const row=page.locator('[data-entry-id="graph"]');
    const native=row.locator(".rsi-md-image-btn");
    const original=await native.elementHandle();
    await original.evaluate(el=>el.querySelector("img").decode());
    await native.focus();
    await page.evaluate(()=>window.__E2E__.paint());
    const open=row.locator('[data-reply-image="start"]');
    assert.equal(await open.count(),1,"loaded Markdown image reaches its presenter");
    assert(await open.evaluate(el=>document.activeElement===el));
    if (await page.evaluate(()=>matchMedia("(pointer:coarse)").matches)) {
      assert((await open.boundingBox()).height>=44);
    }
    await page.evaluate(()=>{
      const {picture,plot,detail}=window.__E2E__;
      for (let n=1;n<=detail.length;n++) picture(plot+detail.slice(0,n));
    });
    assert.equal(await page.evaluate(()=>window.__E2E__.media.length),1);
    await page.evaluate(()=>window.__E2E__.slots.discardGeneration("images@1"));
    assert(await original.evaluate(el=>el===document.activeElement && el.querySelector("img").naturalWidth===96));
    await page.evaluate(()=>window.__E2E__.media[0].props.openImage(0));
    const modal=page.locator("dialog.rsi-image-lightbox");
    assert.equal(await modal.isVisible(),false);
    await page.evaluate(()=>{
      const env=window.__E2E__;
      env.paint();
      env.picture(env.plot+env.detail+env.other);
    });
    await open.nth(1).waitFor();
    await row.locator(".rsi-md-image-alt").waitFor();
    assert.equal(await open.count(),2);
    assert.deepEqual(reads.map(x=>x[0]).sort(),["/fixture-reply-a.svg","/fixture-reply-b.svg","/fixture-reply-missing.svg"]);
    assert(reads.every(r=>!r[1]));
    console.info("inline requests",reads.length);
    if (process.env.RSI_WEB_REPORT) await page.screenshot({path:join(process.env.RSI_WEB_REPORT,"reply-"+locale+".png")});
    await open.nth(1).press("Enter");
    await modal.waitFor();
    assert.equal(await modal.locator("img").getAttribute("alt"),locale==="en"?"South":"南区");
    await page.keyboard.press("Escape");
    await page.evaluate(()=>window.__E2E__.picture("Corrected"));
    assert(await page.evaluate(()=>window.__E2E__.media.every(ctx=>!ctx.isActionValid())));
    await page.evaluate(()=>window.__E2E__.picture(window.__E2E__.plot,false));
    await open.waitFor();
    await page.locator("#rsi-tab-trajectory").click();
    assert(await page.evaluate(()=>window.__E2E__.media.every(ctx=>!ctx.isActionValid())));
  } finally { await page.close(); }
}

async function checkFenceLayers(context, origin, locale) {
  const page = await context.newPage();
  try {
    await page.setViewportSize({width:390,height:844});
    await page.goto(origin+"/workbench");
    await page.evaluate(locale=>{
      const env=window.__E2E__;
      env.fences=[];
      const append=env.textStream();
      env.grow=(text,live=true)=>{
        const entry={id:"code",turnId:"t",factSeq:2,role:"assistant",text,streaming:live,textCursor:live ? append(text) : undefined};
        env.controller.store.setState(s=>({...s,activeSessionRunning:live,
          entries:live?[]:[entry],liveEntries:live?[entry]:[],
        }));
      };
      env.addLayer=()=>env.slots.forGeneration("snippet@1","snippet").register({
        slot:"conversation.chat.markdown.fence",id:"example",key:"ts",order:1,
        render(host,ctx) {
          const size=document.createElement("button");
          size.dataset.layer=ctx.props.lang;
          size.className="rsi-btn-ghost";
          size.title=locale==="en"?"Select code":"选择代码";
          const update=()=>{size.textContent=size.title+" · "+ctx.props.code.length+(ctx.props.streaming?"…":"");};
          update();
          const inside=document.createElement("div");
          size.onclick=()=>window.getSelection().selectAllChildren(inside);
          host.append(size,inside);
          ctx.renderChildren(inside);
          env.fences.push(ctx);
          return ctx.props.subscribe(update);
        },
      });
      env.grow("```TS example\nlet value");
    },locale);
    const row=page.locator('[data-entry-id=code]');
    const pre=row.locator(".rsi-md-codeblock pre");
    const copy=row.locator(".rsi-copy-code");
    const size=row.locator("[data-layer=ts]");
    const line='let value = "Clipboard contents stay with this block."';
    const title=(locale==="en"?"Select code":"选择代码")+" · ";
    const source=await pre.elementHandle();
    await page.evaluate(()=>window.__E2E__.addLayer());
    assert.equal(await size.count(),1,"late language layer mounts on a streaming fence");
    assert.equal(await size.innerText(),title+"9…");
    await size.focus();
    await page.evaluate(line=>{
      const {grow}=window.__E2E__;
      for(let i=10;i<=line.length;i++) grow("```TS example\n"+line.slice(0,i));
    },line);
    assert(await size.evaluate(el=>el===document.activeElement));
    assert(await source.evaluate((el,t)=>el.isConnected && el.textContent===t,line));
    await size.press("Enter");
    assert.equal(await page.evaluate(()=>window.getSelection().toString()),line);
    await page.evaluate(()=>window.getSelection().removeAllRanges());
    await copy.press("Enter");
    assert.equal(await page.evaluate(()=>window.__E2E__.copied),line);
    console.info("copy height",(await copy.boundingBox()).height);
    const base="```TS example\n" + line + "\n```\n\n```js\nexample\n```\n\n";
    const grow=(text,live)=>page.evaluate(([s,b])=>window.__E2E__.grow(s,b),[text,live]);
    await grow(base);
    assert.equal(await size.innerText(),title+"54");
    assert.equal(await pre.count(),2);
    await grow(base+"```ts\nnext");
    assert.deepEqual(await size.allTextContents(),[title+"54",title+"4…"]);
    await grow(base+"```ts\nnext",false);
    assert.deepEqual(await size.allTextContents(),[title+"54",title+"4"]);
    const traces=()=>page.evaluate(()=>window.__E2E__.fences.map(c=>[c.isActionValid(),c.props.code.length]));
    assert.deepEqual(await traces(),[[true,54],[true,4]]);
    await page.locator("#rsi-conversation-transcript").evaluate(el=>{el.scrollTop=0;});
    if (process.env.RSI_WEB_REPORT) await page.screenshot({path:join(process.env.RSI_WEB_REPORT,"fences-"+locale+".png")});
    await size.first().focus();
    await page.evaluate(()=>window.__E2E__.slots.discardGeneration("snippet@1"));
    assert(await copy.first().evaluate(el=>el===document.activeElement));
    assert(await source.evaluate(el=>el.isConnected));
    assert.deepEqual(await traces(),[[false,0],[false,0]]);
    await page.evaluate(()=>window.__E2E__.addLayer());
    await page.locator("#rsi-tab-trajectory").click();
    assert.equal(await size.count(),0);
    await page.locator("#rsi-tab-chat").click();
    await size.last().waitFor();
    await grow("No code",false);
    assert((await traces()).every(([valid,n])=>!valid && !n));
    await grow("```ts\nold",true);
    await grow("```ts\nrevised",true);
    assert.deepEqual((await traces()).slice(-2),[[false,0],[true,7]]);
    await page.evaluate(()=>{
      const env=window.__E2E__;
      env.slots.discardGeneration("snippet@1");
      env.slots.forGeneration("bad@1","bad").register({
        slot:"conversation.chat.markdown.fence",id:"stale",order:1,render(host,ctx) {
          env.failedLayer=ctx;
          host.textContent="stale";
          return ctx.props.subscribe(()=>{throw Error("update failed");});
        },
      });
    });
    await grow("```ts\nrevised source",true);
    assert.equal(await pre.innerText(),"revised source");
    assert.equal(await page.evaluate(()=>window.__E2E__.failedLayer.isActionValid()),false);
  } finally { await page.close(); }
}

async function checkToolImages(context, origin, locale) {
  const page = await context.newPage();
  try {
    await page.setViewportSize({width:390,height:844});
    await page.goto(origin+"/workbench");
    await page.evaluate(()=>{
      const env=window.__E2E__;
      const image=width=>({type:"image",media:{id:"e".repeat(64),width,height:24,bytes:121,mime:"image/png"}});
      const tool=(seq,content)=>({
        id:"p"+seq,turnId:"a",role:"tool",toolName:"picture",text:"",factSeq:seq,toolResult:{value:null,content},
      });
      env.controller.store.setState(s=>({...s,entries:[
        {id:"u",role:"user",text:"Generate",factSeq:1,turnId:"a"},
        tool(2,[image(36)]),tool(3,[image(80),{type:"text",text:"Literal <img>"},image(100)]),
      ]}));
      env.galleries=[];
      env.slots.forGeneration("media@1","media").register({
        id:"images",slot:"tool.call.images",order:1,render(host,ctx) {
          env.galleries.push(ctx);
          const b=document.createElement("button");
          b.dataset.gallery=ctx.props.align;
          b.textContent=ctx.props.images.map(item=>item.width).join(" + ");
          host.append(b);
        },
      });
    });
    const first=page.locator('[data-entry-id="p2"]');
    const second=page.locator('[data-entry-id="p3"]');
    const toggle=row=>row.locator(".rsi-tool-result > summary");
    const live=()=>page.evaluate(()=>window.__E2E__.galleries.map(c=>c.isActionValid()));
    const count=()=>page.evaluate(()=>window.__E2E__.rpcLog.length);
    const fold=page.locator('[data-action="toggle-turn-fold"][aria-expanded="false"]');
    if (await fold.isVisible()) await fold.click();
    await first.waitFor();
    const before=await count();
    if (await page.evaluate(()=>matchMedia("(pointer:coarse)").matches)) {
      assert((await toggle(first).boundingBox()).height>=44);
    }
    assert.deepEqual(await live(),[]);
    await toggle(first).press("Enter");
    await first.locator("[data-gallery=start]").waitFor();
    assert((await first.innerText()).includes("36 × 24"));
    assert(!(await first.innerText()).includes("e".repeat(64)));
    await toggle(second).press("Enter");
    await second.locator("[data-gallery=start]").waitFor();
    assert.equal(await second.locator("[data-gallery=start]").innerText(),"80 + 100");
    assert((await second.innerText()).includes("Literal <img>"));
    assert.equal(await second.locator("img").count(),0);
    await toggle(second).press("Enter");
    await second.locator("[data-gallery=start]").waitFor({state:"detached"});
    assert.deepEqual(await live(),[true,false]);
    await page.evaluate(()=>window.__E2E__.slots.forGeneration("feed@1","feed").register({
      id:"feed",slot:"conversation.chat.flow",order:1,render(host){host.textContent="Replacement"},
    }));
    assert.deepEqual(await live(),[false,false]);
    await page.evaluate(()=>window.__E2E__.slots.discardGeneration("feed@1"));
    await first.locator("[data-gallery=start]").focus();
    assert.deepEqual(await live(),[false,false,true]);
    await page.evaluate(()=>window.__E2E__.slots.discardGeneration("media@1"));
    assert(await toggle(first).evaluate(el=>document.activeElement===el));
    assert((await first.innerText()).includes(locale==="en"?"121 bytes":"121 字节"));
    assert.deepEqual(await live(),[false,false,false]);
    assert.equal(await count(),before);
    if (process.env.RSI_WEB_REPORT) await page.screenshot({path:join(process.env.RSI_WEB_REPORT,"tool-images-"+locale+".png")});
  } finally { await page.close(); }
}

async function checkSentImages(context, origin, locale) {
  const page = await context.newPage();
  try {
    await page.setViewportSize({width:390,height:844});
    await page.goto(origin+"/workbench");
    await page.evaluate(()=>{
      const env=window.__E2E__;
      const canvas=document.createElement("canvas");
      canvas.width=96; canvas.height=64;
      const art=canvas.getContext("2d");
      art.fillStyle="#31496c"; art.fillRect(0,0,96,64);
      art.fillStyle="#ffdcab"; art.beginPath(); art.arc(63,23,12,0,2*Math.PI); art.fill();
      const data=canvas.toDataURL();
      env.controller.getAttachmentPreviewUrl=id=>id==="pic"?data:null;
      env.controller.store.setState(s=>({...s,entries:[
        {id:"q",role:"user",turnId:"x",factSeq:1,text:"Sky",files:[
          {name:"dusk.png",id:"pic"},{name:"note.md",id:"text"},{name:"copy.png",id:"pic"},
        ]},
      ]}));
    });
    const row=page.locator('[data-entry-id="q"]');
    const previews=row.locator(".rsi-sent-image-thumb img");
    const first=await previews.first().elementHandle();
    await page.evaluate(()=>window.__E2E__.slots.forGeneration("part@1","part")
      .registerFactory("conversation.user.text",{render(host){host.textContent="Sky";}}));
    const retained=await first.evaluate(img=>img.isConnected);
    console.info("retained thumbnail",retained);
    assert(retained,"changing the text presenter keeps decoded thumbnails");
    assert.deepEqual(await previews.evaluateAll(images=>images.map(img=>img.alt)),["dusk.png","copy.png"]);
    if (process.env.RSI_WEB_REPORT) await page.screenshot({path:join(process.env.RSI_WEB_REPORT,"sent-"+locale+".png")});
    await page.evaluate(()=>{
      const env=window.__E2E__;
      env.slots.forGeneration("galleryRoot@1","galleryRoot").registerFactory("conversation.images.content",{
        render(host,ctx) {
          env.imageProps=ctx.props;
          host.textContent=ctx.props.images.length+" images";
        },
      });
    });
    assert.equal(await row.locator(".rsi-message-images").textContent(),"2 images");
    await page.evaluate(()=>{
      const env=window.__E2E__;
      env.slots.discardGeneration("galleryRoot@1");
      env.imageProps.openImage(1);
    });
    assert.equal(await page.locator("dialog.rsi-image-lightbox").isVisible(),false);
    assert.equal(await previews.count(),2);
    await page.evaluate(()=>{
      const env=window.__E2E__;
      env.galleries=[];
      const owner=env.slots.forGeneration("gallery@1","gallery");
      for (const slot of ["conversation.chat.user.images","conversation.trajectory.images"]) {
        owner.register({id:slot,slot,order:1,render(host,ctx) {
          const b=document.createElement("button");
          b.dataset.images=slot;
          b.textContent=ctx.props.images.map(item=>item.name).join(" / ");
          b.onclick=()=>ctx.props.openImage(1);
          host.append(b);
          env.galleries.push(ctx);
        }});
      }
    });
    const control=row.locator("button[data-images]");
    const live=()=>page.evaluate(()=>window.__E2E__.galleries.map(ctx=>ctx.isActionValid()));
    assert.equal(await control.textContent(),"dusk.png / copy.png");
    assert.equal(await previews.count(),0);
    assert.equal(await control.getAttribute("data-images"),"conversation.chat.user.images");
    await control.press("Enter");
    const modal=page.locator("dialog.rsi-image-lightbox");
    await modal.waitFor();
    assert.equal(await modal.locator("img").getAttribute("alt"),"copy.png");
    await page.keyboard.press("Escape");
    await page.locator("#rsi-tab-trajectory").click();
    assert.deepEqual(await live(),[false]);
    const toggle=row.locator(".rsi-record-toggle");
    await toggle.press("Space");
    assert.equal(await control.getAttribute("data-images"),"conversation.trajectory.images");
    await toggle.press("Space");
    assert.deepEqual(await live(),[false,false]);
    await page.evaluate(()=>window.__E2E__.galleries[1].props.openImage(0));
    assert.equal(await modal.isVisible(),false);
    await page.locator("#rsi-tab-chat").click();
    await control.focus();
    assert.deepEqual(await live(),[false,false,true]);
    await page.evaluate(()=>window.__E2E__.slots.discardGeneration("gallery@1"));
    assert.equal(await previews.count(),2);
    assert.deepEqual(await live(),[false,false,false]);
    assert(await row.locator(".rsi-copy-message").evaluate(el=>document.activeElement===el));
    await page.locator("#rsi-tab-trajectory").click();
    await toggle.press("Enter");
    assert.equal(await previews.count(),2);
    await toggle.press("Enter");
    assert.equal(await previews.count(),0);
  } finally { await page.close(); }
}

async function checkUserExtensions(context, origin, locale) {
  const page = await context.newPage();
  try {
    await page.setViewportSize({width:390,height:844});
    await page.goto(origin+"/workbench");
    await page.evaluate(locale=>{
      const env=window.__E2E__;
      env.userPaints=[];
      const sample="gh"+"p_"+"q".repeat(36);
      const question=locale==="zh-CN"?"请检查":"Please review";
      env.controller.store.setState(s=>({...s,
        entries:[
          {id:"import",role:"user",text:"Archive",factSeq:1,imported:"question"},
          {id:"q",role:"user",text:"> "+sample+"\n\n"+question+" "+sample,turnId:"x",factSeq:2},
        ],
      }));
      env.paint=kind=>{
        const owner=env.slots.forGeneration(kind+"@1",kind);
        const render=(host,ctx)=>{
          env.userPaints.push(ctx);
          const el=document.createElement("strong");
          el.dataset.run=kind;
          el.textContent=ctx.props.kind ? ctx.props.text : "Custom";
          host.append(el);
        };
        if (kind==="part" || kind==="whole") {
          owner.registerFactory(kind==="part"?"conversation.user.text":"conversation.chat.user.content",{render});
        } else owner.register({id:kind,slot:"conversation.user.text.node",key:kind,order:1,render});
      };
    },locale);
    const row=page.locator('[data-entry-id="q"]');
    const eye=row.locator(".rsi-mask-toggle");
    const paints=()=>page.evaluate(()=>window.__E2E__.userPaints
      .filter(ctx=>ctx.isActionValid()).map(ctx=>[ctx.props.kind??"full",ctx.props.text.includes("q".repeat(36))]));
    const paint=kind=>page.evaluate(k=>window.__E2E__.paint(k),kind);
    const remove=kind=>page.evaluate(k=>window.__E2E__.slots.discardGeneration(k+"@1"),kind);
    const exposed=()=>row.evaluate(el=>el.textContent.includes("q".repeat(36)));
    await eye.first().waitFor();
    assert.equal(await eye.count(),2);
    assert.equal(await exposed(),false);
    await eye.first().press("Enter");
    assert.equal(await exposed(),true);
    await paint("text");
    assert.equal(await exposed(),false);
    assert.deepEqual(await paints(),[["text",false]]);
    await paint("secret");
    assert.deepEqual(await paints(),[["text",false],["secret",false],["secret",false]]);
    assert.equal(await row.locator("blockquote [data-run=secret]").count(),1);
    await eye.last().press("Enter");
    assert.equal(await exposed(),true);
    assert.equal(await eye.first().getAttribute("aria-pressed"),"false");
    assert.deepEqual(await paints(),[["text",false],["secret",false]]);
    await eye.last().press("Enter");
    assert.equal(await exposed(),false);
    if (process.env.RSI_WEB_REPORT) await page.screenshot({path:join(process.env.RSI_WEB_REPORT,"user-runs-"+locale+".png")});
    await paint("part");
    assert.deepEqual(await paints(),[["full",true],["full",true]]);
    await paint("whole");
    assert.deepEqual(await paints(),[["full",true]]);
    assert.equal(await row.locator(".rsi-copy-message").count(),1);
    await remove("whole");
    await remove("part");
    assert.equal(await eye.count(),2);
    const retired=await eye.last().elementHandle();
    await eye.last().press("Enter");
    await page.locator("#rsi-tab-trajectory").click();
    assert.deepEqual(await paints(),[]);
    assert.equal(await exposed(),false);
    assert.equal(await retired.evaluate(button=>{
      button.click();
      return button.getAttribute("aria-pressed");
    }),"false");
    await page.locator("#rsi-tab-chat").click();
    await eye.first().waitFor();
    assert.equal((await paints()).length,3);
    await remove("secret");
    await remove("text");
    assert.deepEqual(await paints(),[]);
    assert.equal(await row.locator("[data-factory]").count(),0);
    assert.equal(await eye.count(),2);
    assert.equal(await exposed(),false);
    console.info("user runs",await page.evaluate(()=>window.__E2E__.userPaints.length));
  } finally { await page.close(); }
}

async function checkMaskLifetime(context, origin, locale) {
  const page = await context.newPage();
  try {
    await page.goto(origin+"/workbench");
    await page.setViewportSize({width:390,height:844});
    const chat=page.locator("#rsi-conversation-transcript");
    const row=chat.locator('[data-entry-id="first"]');
    await page.evaluate(()=>{
      const env=window.__E2E__;
      const sample="gh"+"p_"+"q".repeat(36);
      env.controller.store.setState(s=>({...s,entries:[
        {id:"first",role:"user",turnId:"first",text:sample},
        ...Array.from({length:239},(_,i)=>({id:"u"+i,role:"user",turnId:"u"+i,text:"Question "+i})),
      ]}));
    });
    const reveal=row.locator(".rsi-mask-toggle");
    const capture=async()=>{
      const handle=await reveal.elementHandle();
      await reveal.press("Enter");
      assert.equal(await reveal.getAttribute("aria-pressed"),"true");
      return handle;
    };
    const test=handle=>handle.evaluate(eye=>{
      const visible=()=>eye.previousElementSibling?.textContent.includes("q".repeat(36))??false;
      const retained=visible();
      eye.click();
      const exposed=visible();
      if (exposed) eye.click();
      return [retained,exposed];
    });
    const start=async()=>{
      await chat.evaluate(el=>{el.scrollTop=0;});
      await reveal.waitFor();
      assert.equal(await reveal.getAttribute("aria-pressed"),"false");
    };
    await start();
    const first=await capture();
    await chat.focus();
    await chat.evaluate(el=>{el.scrollTop=el.scrollHeight;});
    await row.waitFor({state:"detached"});
    const eviction=await test(first);
    assert.deepEqual(eviction,[false,false],"a detached message must conceal its value and ignore the old control");
    await start();
    const second=await capture();
    await page.evaluate(()=>window.__E2E__.slots.forGeneration("cover@1","cover").register({
      slot:"conversation.chat.flow",order:1,id:"cover",render(host){host.textContent="Reading";},
    }));
    const cover=await test(second);
    assert.deepEqual(cover,[false,false]);
    await page.evaluate(()=>window.__E2E__.slots.discardGeneration("cover@1"));
    await start();
    await capture();
    await page.locator("#rsi-tab-trajectory").click();
    await row.locator(".rsi-record-toggle").click();
    assert.equal(await reveal.getAttribute("aria-pressed"),"true");
    await reveal.click();
    await row.locator(".rsi-record-toggle").click();
    assert.equal(await reveal.getAttribute("aria-pressed"),"false");
    await reveal.evaluate(eye=>eye.click());
    assert.equal(await reveal.getAttribute("aria-pressed"),"false","a folded record cannot reveal text");
    await page.locator("#rsi-tab-chat").click();
    await start();
    const last=await capture();
    await page.evaluate(()=>window.__E2E__.controller.selectSession("sess_b"));
    const retired=await test(last);
    assert.deepEqual(retired,[false,false]);
    console.info("mask lifetime",JSON.stringify({eviction,cover,retired}));
  } finally { await page.close(); }
}

async function checkReasoningBody(context, origin, locale) {
  const page = await context.newPage();
  try {
    await page.setViewportSize({width:390,height:844});
    await page.goto(origin+"/workbench");
    await page.evaluate(()=>{
      const env=window.__E2E__;
      env.bodies=[];
      env.installBody=(name,factory)=>{
        const owner=env.slots.forGeneration(name+"@1",name);
        const render=(host,ctx)=>{
          const control=document.createElement("button");
          control.className="rsi-btn-ghost";
          control.dataset.body=name;
          const record={ctx,changes:0};
          env.bodies.push(record);
          const show=()=>{control.textContent=ctx.props.text+(ctx.props.running?"…":"");};
          show();
          host.append(control);
          return ctx.props.subscribe(()=>{record.changes++;show();});
        };
        if (factory) owner.registerFactory("conversation.chat.reasoning.content",{render});
        else owner.register({id:name,slot:"conversation.chat.reasoning.body",order:1,render});
      };
      env.installBody("default",true);
      env.previousView=env.controller.preferences.displayStore.getSnapshot().transcript_view;
      env.controller.preferences.setDisplay("transcript_view","verbose");
      env.controller.store.setState(s=>({...s,activeSessionRunning:true,liveEntries:[
        {id:"reply",turnId:"task",role:"assistant",text:"Report",reasoning:"Step 0",streaming:true},
      ]}));
    });
    const details=page.locator('[data-entry-id="reply"] .rsi-reasoning');
    const summary=details.locator("summary");
    const body=details.locator(".rsi-reasoning-body");
    const control=body.locator("[data-body]");
    const records=()=>page.evaluate(()=>window.__E2E__.bodies.map(({ctx,changes})=>[
      ctx.sessionId,changes,ctx.isActionValid(),!!ctx.props.text,
    ]));
    assert.deepEqual(await records(),[]);
    await summary.press("Enter");
    await body.waitFor();
    assert.equal(await control.count(),1,"expanded reasoning uses the active content factory");
    assert.equal(await control.innerText(),"Step 0…");
    await control.focus();
    await page.evaluate(()=>window.__E2E__.installBody("custom",false));
    assert.equal(await control.getAttribute("data-body"),"custom");
    assert(await summary.evaluate(el=>document.activeElement===el));
    await control.focus();
    await page.evaluate(()=>{
      const {controller}=window.__E2E__;
      for(let i=1;i<=40;i++) controller.store.setState(s=>({...s,liveEntries:[{...s.liveEntries[0],reasoning:"Step "+i}]}));
    });
    assert.equal(await control.innerText(),"Step 40…");
    assert(await control.evaluate(el=>document.activeElement===el));
    assert.deepEqual(await records(),[[null,0,false,false],["sess_a",40,true,true]]);
    const px=await control.evaluate(el=>el.offsetHeight);
    console.info("reasoning height",px);
    if (await page.evaluate(()=>matchMedia("(pointer: coarse)").matches)) assert(px>=44);
    if (process.env.RSI_WEB_REPORT) await page.screenshot({path:join(process.env.RSI_WEB_REPORT,"reasoning-body-"+locale+".png")});
    await page.evaluate(()=>window.__E2E__.slots.discardGeneration("custom@1"));
    assert.equal(await control.getAttribute("data-body"),"default");
    assert(await summary.evaluate(el=>document.activeElement===el));
    await page.evaluate(()=>window.__E2E__.controller.store.setState(s=>({...s,
      entries:[{...s.liveEntries[0],factSeq:2,streaming:false,reasoning:"**Revised**"}],
      liveEntries:[],activeSessionRunning:false,
    })));
    assert.equal(await control.innerText(),"**Revised**");
    await summary.press("Space");
    await body.waitFor({state:"detached"});
    const first=await records();
    assert.deepEqual(first,[[null,0,false,false],["sess_a",40,false,false],[null,1,false,false]]);
    await summary.press("Enter");
    await control.waitFor();
    await control.focus();
    await page.evaluate(()=>window.__E2E__.slots.discardGeneration("default@1"));
    assert.equal(await body.locator("strong").innerText(),"Revised");
    assert.equal(await details.locator("details").count(),0);
    assert(await summary.evaluate(el=>document.activeElement===el),"factory unload returns to the disclosure");
    await page.evaluate(()=>{
      const env=window.__E2E__;
      env.slots.forGeneration("broken@1","broken").registerFactory("conversation.chat.reasoning.content",{
        render(host,ctx) {
          env.broken=ctx;
          host.textContent="stale";
          return ctx.props.subscribe(()=>{throw Error("content update failed");});
        },
      });
      env.controller.store.setState(s=>({...s,entries:[{...s.entries[0],reasoning:"**Current**"}]}));
    });
    const failed=await page.evaluate(()=>[window.__E2E__.broken.isActionValid(),document.querySelector(".rsi-reasoning-body").innerText]);
    console.info("failed content",JSON.stringify(failed));
    assert.deepEqual(failed,[false,"Current"]);
    await page.evaluate(()=>window.__E2E__.slots.discardGeneration("broken@1"));
    await page.evaluate(()=>window.__E2E__.installBody("late",false));
    await control.waitFor();
    const chat=page.locator("#rsi-conversation-transcript");
    await page.evaluate(()=>{
      const {controller}=window.__E2E__;
      controller.store.setState(s=>({...s,entries:[...s.entries,...Array.from({length:220},(_,i)=>({
        id:"log"+i,role:"assistant",turnId:"t"+i,text:"Content "+i,
      }))]}));
    });
    await chat.evaluate(el=>{el.scrollTop=el.scrollHeight;});
    await details.waitFor({state:"detached"});
    assert((await records()).every(row=>!row[2]));
    await chat.evaluate(el=>{el.scrollTop=0;});
    await control.waitFor();
    await page.evaluate(()=>window.__E2E__.controller.selectSession("sess_b"));
    const expired=await records();
    assert(expired.every(row=>!row[2]&&!row[3]));
    console.info("reasoning bodies",JSON.stringify(expired));
    await page.evaluate(()=>{
      const {controller,previousView}=window.__E2E__;
      controller.preferences.setDisplay("transcript_view",previousView);
    });
  } finally { await page.close(); }
}

async function checkTurnActions(context, origin, locale) {
  const page = await context.newPage();
  try {
    await page.setViewportSize({width:390,height:844});
    await page.goto(origin+"/workbench");
    const chat=page.locator("#rsi-conversation-transcript");
    const controls=chat.locator("[data-finish]");
    const reads=()=>page.evaluate(()=>window.__E2E__.rpcLog.filter(call=>call.path.includes("/files/read-lines/")).length);
    const observed=()=>page.evaluate(()=>window.__E2E__.endings.map(ctx=>[ctx.props.turn.id,
      ctx.props.turn.number,ctx.props.seq,ctx.isActionValid()]));
    await page.evaluate(()=>{
      const env=window.__E2E__;
      env.endings=[];
      env.controller.store.setState(s=>({...s,
        inheritedEntries:[{id:"old",role:"assistant",text:"Parent"}],
        entries:[
          {id:"import",role:"assistant",text:"Imported",turnId:"archive",factSeq:1,imported:"answer"},
          {id:"one",role:"assistant",text:"First report",turnId:"reply",factSeq:2},
          {id:"two",role:"tool",toolName:"present",turnId:"tool",factSeq:3,text:"",
            toolResult:{value:{presented:{version:1,files:[{path_hex:"61",description:"Report"}]}}}},
          {id:"three",role:"user",text:"What next?",turnId:"next",factSeq:4},
        ],
        activeSessionRunning:true,
      }));
    });
    const article=chat.locator('[data-entry-id="one"]');
    await article.waitFor();
    const before=await reads();
    await page.evaluate(locale=>{
      const env=window.__E2E__;
      env.slots.forGeneration("finish@1","finish").register({
        id:"reader",slot:"conversation.chat.turnTail",order:1,
        render(host,ctx) {
          const button=document.createElement("button");
          button.className="rsi-btn-ghost";
          const {turn,openFile}=ctx.props;
          button.dataset.finish=turn.id;
          button.textContent=(locale==="zh-CN"?"打开笔记 ":"Notes ")+turn.number;
          button.onclick=()=>openFile("Notes/笔记 1.txt");
          host.append(button);
          env.endings.push(ctx);
        },
      });
    },locale);
    assert.equal(await controls.count(),2,"turn actions also reach a plain answer and a tool-only turn");
    const notes=article.locator("[data-finish]");
    assert.equal(await notes.count(),1);
    const sizes=await controls.evaluateAll(buttons=>buttons.map(el=>[el.offsetWidth,el.offsetHeight]));
    console.info("turn sizes",JSON.stringify(sizes));
    if (await page.evaluate(()=>matchMedia("(pointer: coarse)").matches)) assert(sizes.every(([w,h])=>w>=44 && h>=44));
    assert.equal(await chat.locator(".rsi-delivery-card").count(),1);
    await notes.focus();
    await page.evaluate(()=>{
      const {controller}=window.__E2E__;
      controller.store.setState(s=>({...s,entries:s.entries.slice()}));
    });
    assert.deepEqual(await observed(),[["reply",2,2,true],["tool",3,3,true]]);
    assert(await notes.evaluate(el=>document.activeElement===el));
    assert.equal(await reads(),before);
    if (process.env.RSI_WEB_REPORT) await page.screenshot({path:join(process.env.RSI_WEB_REPORT,"turn-actions-"+locale+".png")});
    await notes.press("Enter");
    await page.waitForFunction(()=>window.__E2E__.rpcLog.some(call=>call.path.includes("/files/read-lines/") &&
      call.req.input.path===new TextEncoder().encode("Notes/笔记 1.txt").toHex()));
    await page.locator('#rsi-inspector [data-action="close-inspector"]').first().click();
    await page.locator("#rsi-tab-trajectory").click();
    assert((await observed()).every(row=>!row[3]));
    await page.locator("#rsi-tab-chat").click();
    await notes.waitFor();
    await page.evaluate(()=>window.__E2E__.controller.store.setState(s=>({...s,activeSessionRunning:false})));
    assert.equal(await controls.count(),3);
    await notes.focus();
    await page.evaluate(()=>window.__E2E__.slots.discardGeneration("finish@1"));
    assert.equal(await controls.count(),0);
    assert(await article.locator(".rsi-copy-message").evaluate(el=>el===document.activeElement));
    assert.equal(await chat.locator(".rsi-delivery-card").count(),1);
    const expired=await observed();
    assert(expired.every(row=>!row[3]));
    assert.equal(await chat.locator('[data-slot="conversation.chat.turnTail"]').count(),0);
    const loaded=await reads();
    await page.evaluate(()=>{
      for (const ctx of window.__E2E__.endings) ctx.props.openFile("Other.txt");
    });
    assert.equal(await reads(),loaded);
    assert(await page.locator("#rsi-inspector").isHidden());
    console.info("turn actions",JSON.stringify({expired,loaded:loaded-before}));
  } finally { await page.close(); }
}

async function checkMessageActions(context, origin, locale) {
  const page = await context.newPage();
  try {
    await page.setViewportSize({width:390,height:844});
    await page.goto(origin+"/workbench");
    const chat = page.locator("#rsi-conversation-transcript");
    const ext = chat.locator("[data-extra]");
    const user = chat.locator('[data-entry-id="q"]');
    const reply = chat.locator('[data-entry-id="a"]');
    const counts=()=>page.evaluate(()=>{
      const seen=window.__E2E__.rowActions;
      const valid=seen.filter(c=>c.isActionValid());
      return [seen.length,valid.length,valid.filter(c=>!c.button.isConnected).length];
    });
    await page.evaluate(()=>{
      const env=window.__E2E__;
      env.rowActions=[];
      env.controller.store.setState(s=>({...s,
        inheritedEntries:[{id:"older",role:"user",text:"Parent",factSeq:1}],
        entries:[
          {id:"import",role:"user",text:"Archive",factSeq:1,imported:"question"},
          {id:"q",role:"user",text:"Read this message",turnId:"x",factSeq:2},
          {id:"step",role:"assistant",text:"Draft",turnId:"x",factSeq:3},
          {id:"a",role:"assistant",text:"Ready",turnId:"x",factSeq:4},
        ],
      }));
    });
    await reply.waitFor();
    assert.equal(await chat.locator('[data-slot^="conversation.chat.user"]').count(),0);
    await page.evaluate(locale=>{
      const env=window.__E2E__;
      const owner=env.slots.forGeneration("mark@1","mark");
      env.mark=(kind,title,order=0)=>owner.register({
        id:kind+order,slot:"conversation.chat."+kind,order,
        select:kind==="user.before"?({props})=>props.kind==="user" && props.source==="human":undefined,
        render(host,ctx) {
          const button=document.createElement("button");
          button.className="rsi-btn-ghost";
          button.textContent=title;
          button.dataset.extra=ctx.props.messageId??"source";
          button.onclick=()=>{if(ctx.isActionValid()) button.setAttribute("aria-pressed","true");};
          host.append(button);
          env.rowActions.push({button,isActionValid:ctx.isActionValid,session:ctx.sessionId});
        },
      });
      env.mark("user-actions",locale==="zh-CN"?"收藏":"Save");
      env.mark("assistant-actions",locale==="zh-CN"?"标记":"Mark");
      env.mark("user.before",locale==="zh-CN"?"我":"Me");
    },locale);
    assert.equal(await ext.count(),3,"recorded messages accept late actions");
    const q=user.locator('[data-extra="q"]');
    await q.click();
    assert.equal(await q.getAttribute("aria-pressed"),"true");
    await q.focus();
    assert(await user.evaluate(el=>el.firstElementChild.contains(el.querySelector('[data-extra="source"]'))));
    assert.equal(await reply.locator('[data-extra="a"]').count(),1);
    await page.evaluate(()=>window.__E2E__.mark("user-actions","☆",1));
    assert(await q.first().evaluate(el=>document.activeElement===el));
    assert.deepEqual(await counts(),[4,4,0]);
    const initialTurn=Number(await reply.getAttribute("data-turn-number"));
    const sizes=await ext.evaluateAll(nodes=>nodes.map(el=>[el.offsetWidth,el.offsetHeight]));
    console.info("mark size",JSON.stringify(sizes));
    if (await page.evaluate(()=>matchMedia("(pointer: coarse)").matches)) assert(sizes.every(([w,h])=>w>=44 && h>=44));
    if (process.env.RSI_WEB_REPORT) await page.screenshot({path:join(process.env.RSI_WEB_REPORT,"message-actions-"+locale+".png")});
    await page.evaluate(()=>{
      const {controller}=window.__E2E__;
      controller.store.setState(s=>({...s, entries:[{id:"pre",role:"system",turnId:"intro",text:"Start"},...s.entries]}));
    });
    assert.equal(Number(await reply.getAttribute("data-turn-number")),initialTurn+1);
    assert(await q.first().evaluate(el=>document.activeElement===el));
    assert.deepEqual(await counts(),[4,4,0]);
    await page.locator("#rsi-tab-trajectory").click();
    assert.deepEqual(await counts(),[4,0,0]);
    await page.locator("#rsi-tab-chat").click();
    await q.first().waitFor();
    assert.deepEqual(await counts(),[8,4,0]);
    await page.evaluate(()=>{
      const {controller}=window.__E2E__;
      controller.store.setState(s=>({...s,activeSessionRunning:true}));
    });
    assert.equal(await reply.locator('[data-extra]').count(),0);
    assert.deepEqual(await counts(),[8,3,0]);
    await page.evaluate(()=>{
      const {slots}=window.__E2E__;
      slots.forGeneration("other@1","other").register({id:"flow",slot:"conversation.chat.flow",order:1,
        render(host){host.textContent="Other";}});
    });
    assert.deepEqual(await counts(),[8,0,0]);
    await page.evaluate(()=>{
      const {controller,slots}=window.__E2E__;
      controller.store.setState(s=>({...s,activeSessionRunning:false}));
      slots.discardGeneration("other@1");
    });
    await q.first().waitFor();
    assert.deepEqual(await counts(),[12,4,0]);
    await page.evaluate(()=>{
      const {controller}=window.__E2E__;
      controller.store.setState(s=>({...s,inheritedEntries:[],
        entries:Array.from({length:240},(_,i)=>({id:"r"+i,turnId:"t"+(i>>1),factSeq:i+1,
          text:"Row "+i,role:i%2?"assistant":"user"})),
      }));
    });
    const atStart=chat.locator('[data-extra="r0"]').first();
    await chat.evaluate(el=>{el.scrollTop=0;});
    await atStart.waitFor();
    const first=await counts();
    assert(first[1]>0 && first[1]<120 && first[2]===0);
    await chat.evaluate(el=>{el.scrollTop=el.scrollHeight;});
    await chat.locator('[data-extra="r239"]').waitFor();
    await atStart.waitFor({state:"detached"});
    await page.evaluate(() => new Promise(r => requestAnimationFrame(() => requestAnimationFrame(r))));
    const last=await counts();
    assert(last[0]>first[0] && last[1]<120 && last[2]===0);
    assert.equal(await ext.count(),last[1]);
    await page.evaluate(()=>window.__E2E__.controller.selectSession("sess_b"));
    const expired=await counts();
    assert.equal(expired[1],0);
    assert(await page.evaluate(()=>window.__E2E__.rowActions.every(row=>row.session==="sess_a")));
    await page.evaluate(()=>{
      const {controller}=window.__E2E__;
      controller.store.setState(s=>({...s,entries:[{id:"other",role:"user",factSeq:1,text:"New"}]}));
    });
    await chat.locator('[data-extra="other"]').first().focus();
    await page.evaluate(()=>window.__E2E__.slots.discardGeneration("mark@1"));
    assert.equal(await ext.count(),0);
    assert(await chat.locator(".rsi-copy-message").evaluate(el=>el===document.activeElement));
    assert.equal((await counts())[1],0);
    console.info("message windows",JSON.stringify({first,last,expired}));
  } finally { await page.close(); }
}

async function checkChatFlow(context, origin, locale) {
  const page = await context.newPage();
  try {
    await page.setViewportSize({width:390,height:844});
    await page.goto(origin+"/workbench");
    const chat = page.locator("#rsi-conversation-transcript");
    const prompt = page.locator("textarea[name=prompt]");
    const flow = chat.locator('[data-slot="conversation.chat.flow"]');
    await prompt.fill("Do not submit");
    await page.evaluate(()=>{
      const env=window.__E2E__;
      env.flowMounts=[];
      env.flows=env.slots.forGeneration("stream@1","stream");
      env.flows.register({id:"reader",slot:"conversation.chat.flow",order:1,
        render(host,ctx) {
          const {flow}=ctx.props;
          const field = document.createElement("input");
          field.className="rsi-input";
          field.setAttribute("aria-label","Filter");
          const body=document.createElement("p");
          host.append(field,body);
          const record={ctx,flow,changes:0};
          env.flowMounts.push(record);
          const update=()=>{
            const state=env.controller.store.getSnapshot();
            const data=flow.getSnapshot();
            if (!data || data.entries!==state.entries || data.liveEntries!==state.liveEntries ||
                data.inheritedEntries!==state.inheritedEntries || data.pendingInputs!==state.queue.items) {
              record.bad=true;
              return;
            }
            body.textContent = data.liveEntries[0]?.text ?? data.entries.at(-1)?.text;
          };
          update();
          return flow.subscribe(()=>{record.changes++;update();});
        }});
    });
    assert(await flow.isHidden(),"an empty conversation keeps the home");
    await page.evaluate(()=>window.__E2E__.controller.store.setState(s=>({...s,
      inheritedEntries:[{id:"inherited",role:"user",text:"Earlier work"}],
      entries:[{id:"sent",role:"user",text:"Read notes"}],
      liveEntries:[{id:"answer",role:"assistant",streaming:true,text:"First"}],
    })));
    assert(await flow.isVisible(),"Chat can delegate its full message flow");
    assert(await chat.getByText("Earlier work",{exact:true}).isHidden());
    const filter=flow.getByRole("textbox",{name:"Filter"});
    await filter.fill("Today");
    await page.evaluate(()=>{
      const {controller}=window.__E2E__;
      for (let i=1;i<=60;i++) {
        controller.store.setState(s=>({...s,liveEntries:[{...s.liveEntries[0],text:"Part "+i}]}));
        controller.store.setState(s=>({...s,lastError:i%2?"Probe":null}));
      }
    });
    assert.equal(await flow.locator("p").textContent(),"Part 60");
    assert.equal(await filter.inputValue(),"Today");
    assert(await filter.evaluate(el=>el===document.activeElement));
    assert.equal(await prompt.inputValue(),"Do not submit");
    const counts=()=>page.evaluate(()=>window.__E2E__.flowMounts.map(row=>[row.changes,!!row.bad,row.ctx.isActionValid(),!!row.flow.getSnapshot()]));
    assert.deepEqual(await counts(),[[60,false,true,true]]);
    if (process.env.RSI_WEB_REPORT) await page.screenshot({path:join(process.env.RSI_WEB_REPORT,"chat-flow-"+locale+".png")});
    await page.locator("#rsi-tab-trajectory").click();
    assert(await flow.isHidden());
    assert.deepEqual(await counts(),[[60,false,false,false]]);
    await page.locator("#rsi-tab-chat").click();
    await filter.waitFor();
    await page.evaluate(()=>window.__E2E__.controller.store.setState(s=>({...s,
      liveEntries:[],entries:[...s.entries,{id:"done",role:"assistant",text:"Ready"}],
    })));
    assert.equal(await flow.locator("p").textContent(),"Ready");
    await filter.focus();
    await page.evaluate(()=>window.__E2E__.slots.discardGeneration("stream@1"));
    await chat.getByText("Ready",{exact:true}).waitFor();
    await chat.getByText("Earlier work",{exact:true}).waitFor();
    assert(await chat.evaluate(el=>el===document.activeElement));
    await page.evaluate(async ()=>{
      const env=window.__E2E__;
      const {transcript}=await import("/document/assets/models/conversation-entries.js");
      env.controller.store.setState(s=>({...s,inheritedEntries:[],
        entries:transcript(Array.from({length:240},(_,i)=>({id:"q"+i,role:"user",text:"Question "+i}))),
      }));
    });
    await chat.evaluate(el=>el.scrollTop=Math.floor(el.scrollHeight/3));
    const position = () => chat.evaluate(async el=>{
      for (let i=0;i<4;i++) await new Promise(requestAnimationFrame);
      return el.scrollTop;
    });
    await position();
    const offset = await position();
    assert(offset>0);
    await page.evaluate(()=>{
      const env=window.__E2E__;
      env.slots.forGeneration("stream@2","stream").register({
        id:"faulty",slot:"conversation.chat.flow",order:0,render(host,ctx) {
          host.textContent="Replacement";
          env.faulty=ctx;
          return ctx.props.flow.subscribe(()=>{throw Error("interrupted");});
        },
      });
    });
    await flow.waitFor();
    await position();
    await page.evaluate(()=>window.__E2E__.controller.store.setState(s=>({...s,
      entries:[...s.entries,{id:"q240",role:"user",text:"Last message"}],
    })));
    assert(await flow.isHidden(),"an interrupted update yields to the native view");
    assert.equal(await position(),offset);
    assert(await page.evaluate(()=>!window.__E2E__.faulty.isActionValid()));
    await page.evaluate(()=>{
      const env=window.__E2E__;
      env.slots.forGeneration("stream@3","stream").register({
        id:"reader",slot:"conversation.chat.flow",order:1,render(host,ctx) {
          host.textContent=ctx.props.flow.getSnapshot().entries.at(-1)?.text;
          if (!env.third) env.third=ctx;
        },
      });
    });
    await flow.getByText("Last message").waitFor();
    await page.evaluate(()=>window.__E2E__.controller.selectSession("sess_b"));
    assert.equal(await page.evaluate(()=>window.__E2E__.third.props.flow.getSnapshot()),null);
    const rows=await counts();
    assert.deepEqual(rows,[[60,false,false,false],[1,false,false,false]]);
    console.info("flow updates",JSON.stringify(rows));
  } finally { await page.close(); }
}

async function checkActivityGlyph(context, origin, locale) {
  const page = await context.newPage();
  try {
    await page.setViewportSize({width:390,height:780});
    await page.goto(origin+"/workbench");
    const toggle = page.locator("[data-action=toggle-session-panel]");
    const badge = toggle.locator(".rsi-session-panel-badge");
    const glyph = toggle.locator('[data-slot="conversation.session.panel.activity.icon"]');
    await toggle.waitFor();
    const reads = () => page.evaluate(()=>window.__E2E__.rpcLog.filter(c=>c.path.endsWith("/session/agent-subtree/1/read")).length);
    await page.evaluate(async ()=>{
      const {icon}=await import("/document/assets/primitives/icon.js");
      const env=window.__E2E__;
      env.childPaneProbe=true;
      env.icons=[];
      env.install=()=>env.slots.forGeneration("island@1","island").register({
        slot:"conversation.session.panel.activity.icon",key:"subagents",id:"agents",order:1,
        render(host,ctx) {
          host.append(icon(document,"team"));
          env.icons.push(ctx);
        },
      });
    });
    const prior=await reads();
    await toggle.click();
    await page.locator('[data-panel-section="activity"]').waitFor();
    assert(await badge.isHidden());
    await toggle.click();
    await badge.waitFor();
    assert.equal(await badge.textContent(),"1");
    const loaded=await reads();
    assert.equal(loaded,prior+1);
    await toggle.focus();
    await page.evaluate(()=>{ const env=window.__E2E__;env.remove=env.install(); });
    assert(await glyph.isVisible(),"active Agents can replace the panel glyph");
    assert(await glyph.locator('[data-icon="team"]').isVisible());
    const {y}=await badge.boundingBox();
    console.info("count offset",y);
    assert(y>=0,"activity count stays in the viewport");
    assert.equal(await glyph.getAttribute("aria-hidden"),"true");
    assert(await toggle.locator('[data-icon="list"]').isHidden());
    assert.match(await toggle.getAttribute("aria-description"),locale==="en"?/Subagents.*1/:/子智能体.*1/);
    assert(await toggle.evaluate(el=>el===document.activeElement));
    if (process.env.RSI_WEB_REPORT) await page.screenshot({path:join(process.env.RSI_WEB_REPORT,"activity-glyph-"+locale+".png")});
    await page.evaluate(()=>window.__E2E__.remove());
    assert(await toggle.locator('[data-icon="team"]').isVisible());
    assert(await toggle.evaluate(el=>el===document.activeElement));
    await page.evaluate(()=>{ const env=window.__E2E__;env.install();env.childRemoved=true; });
    assert.equal(await reads(),loaded);
    await toggle.click();
    await page.locator("[data-action=toggle-session-panel][aria-description]").waitFor({state:"hidden"});
    assert(await badge.isHidden());
    assert(await glyph.isHidden());
    await toggle.click();
    await page.evaluate(()=>window.__E2E__.childRemoved=false);
    await toggle.click();
    await page.locator('[data-panel-section="activity"]').waitFor();
    await toggle.click();
    await glyph.waitFor();
    await page.evaluate(async ()=>{
      const env=window.__E2E__;
      env.childPaneProbe=false;
      await env.controller.selectSession("sess_b");
    });
    assert(await badge.isHidden());
    assert(await glyph.isHidden());
    await page.evaluate(()=>{
      const env=window.__E2E__;
      env.slots.discardGeneration("island@1");
    });
    const totals=await page.evaluate(()=>window.__E2E__.icons.map(ctx=>[ctx.sessionId,ctx.isActionValid()]));
    assert.deepEqual(totals,[["sess_a",false],["sess_a",false],["sess_a",false]]);
    assert.equal(await reads()-prior,3);
    console.info("activity glyph",JSON.stringify({totals,reads:await reads()-prior}));
  } finally { await page.close(); }
}

async function checkChatAside(context, origin, locale) {
  const page = await context.newPage();
  try {
    await page.setViewportSize({width:1440,height:900});
    await page.goto(origin+"/workbench");
    const panel = page.locator("[data-session-panel]");
    const toggle = page.locator("[data-action=toggle-session-panel]");
    const details = panel.locator("[data-action=session-details]");
    await details.waitFor();
    const label = locale==="en"?"Checklist":"任务清单";
    await page.evaluate(label=>{
      const env = window.__E2E__;
      const {slots,controller} = env;
      const read = controller.readSessionPanelDetails.bind(controller);
      env.panelReads = 0;
      controller.readSessionPanelDetails = (...args)=>{ env.panelReads++;return read(...args); };
      env.asides = [];
      const plugin = slots.forGeneration("checklist@1","checklist");
      plugin.register({slot:"conversation.session.panel.environment.row",id:"location",order:1,
        render(host,ctx) { host.textContent=label;env.locationRow=ctx; }});
      plugin.register({slot:"conversation.view",id:"other",title:"Timeline",order:1,
        render(host) { host.textContent="Timeline"; }});
      env.attachAside=()=>plugin.register({slot:"conversation.chat.aside",id:"list",order:0,
        render(host,ctx) {
          const done=document.createElement("button");
          done.className="rsi-btn";
          done.textContent=label;
          done.onclick=ctx.props.dismissOverlay;
          done.dataset.showing=ctx.props.presentation;
          host.append(done);
          env.asides.push(ctx);
        }});
    },label);
    await details.focus();
    await page.evaluate(()=>{ const env=window.__E2E__; env.removeAside=env.attachAside(); });
    const check = panel.getByRole("button",{name:label});
    assert(await check.isVisible(),"the active Chat aside supplies the panel");
    assert.equal(await check.getAttribute("data-showing"),"docked");
    assert(!(await page.evaluate(()=>window.__E2E__.locationRow.isActionValid())));
    assert(await details.isHidden());
    await check.click();
    assert(await panel.isVisible());
    await page.getByRole("tab",{name:"Timeline"}).click();
    assert(await panel.isHidden());
    assert(!(await page.evaluate(()=>window.__E2E__.asides[0].isActionValid())));
    await page.locator("#rsi-tab-chat").click();
    await check.waitFor();
    await page.setViewportSize({width:390,height:780});
    await panel.waitFor({state:"hidden"});
    await toggle.press("Space");
    await check.waitFor();
    assert.equal(await check.getAttribute("data-showing"),"overlay");
    await check.press("Tab");
    await page.keyboard.press("Shift+Tab");
    assert(await check.evaluate(el=>{
      const style = getComputedStyle(el);
      const ring = parseFloat(style.outlineWidth);
      return el.matches(":focus-visible") && ring>=2 && el.getBoundingClientRect().bottom+ring+parseFloat(style.outlineOffset)
        <= el.closest("aside").getBoundingClientRect().bottom;
    }),"the panel's last button retains its complete focus ring");
    if (await page.evaluate(()=>matchMedia("(pointer: coarse)").matches)) {
      const {width,height}=await check.boundingBox();
      console.info("aside touch",width,height);
      assert(width>=44 && height>=44);
    }
    if (process.env.RSI_WEB_REPORT) await page.screenshot({path:join(process.env.RSI_WEB_REPORT,"chat-aside-"+locale+".png")});
    await check.click();
    assert(await panel.isHidden());
    await toggle.click();
    await page.evaluate(()=>window.__E2E__.asides.at(-2).props.dismissOverlay());
    assert(await panel.isVisible());
    assert.equal(await page.evaluate(()=>window.__E2E__.panelReads),0);
    await check.focus();
    await page.evaluate(()=>window.__E2E__.removeAside());
    await details.waitFor();
    assert(await toggle.evaluate(el=>el===document.activeElement));
    assert(await page.evaluate(()=>window.__E2E__.locationRow.isActionValid()));
    assert.equal(await page.evaluate(()=>window.__E2E__.panelReads),1);
    await page.evaluate(()=>{ const env=window.__E2E__;env.attachAside(); });
    await check.waitFor();
    await page.evaluate(()=>window.__E2E__.controller.selectSession("sess_b"));
    assert(await panel.isHidden());
    const state=await page.evaluate(()=>{
      const env=window.__E2E__;
      return {reads:env.panelReads, mounts:env.asides.map(ctx=>[ctx.sessionId,ctx.props.presentation,ctx.isActionValid()])};
    });
    console.info("aside states",JSON.stringify(state));
    assert.equal(state.reads,1);
    assert.deepEqual(state.mounts.map(row=>row[1]),["docked","docked","overlay","overlay","overlay"]);
    assert(state.mounts.every(([id,,active])=>id==="sess_a"&&!active));
    await page.evaluate(()=>{
      const {slots}=window.__E2E__;
      slots.discardGeneration("checklist@1");
      slots.forGeneration("aside@2","fallback").register({slot:"conversation.chat.aside",id:"error",order:0,
        render(host,ctx) { window.__failedAside=ctx;throw Error("render interrupted"); }});
    });
    await toggle.click();
    await details.waitFor();
    assert(!(await page.evaluate(()=>window.__failedAside.isActionValid())));
    assert.equal(await page.evaluate(()=>window.__E2E__.panelReads),2);
  } finally { await page.close(); }
}

async function checkPanelSections(context, origin, locale) {
  const page = await context.newPage();
  try {
    await page.setViewportSize({width:1440,height:900});
    await page.goto(origin + '/workbench');
    await page.waitForFunction(() => Boolean(window.__E2E__));
    const panel = page.locator('[data-session-panel]');
    const toggle = page.locator('[data-action="toggle-session-panel"]');
    await panel.waitFor();
    const row = panel.locator('[data-panel-row]');
    const action = panel.locator('[data-panel-action]');
    const title = locale === 'en' ? 'Build' : '构建';
    await page.evaluate(({title,en}) => {
      const {slots} = window.__E2E__;
      const add = (generation, slot, id, render, key) => slots.forGeneration(generation, 'setup').register({
        id, slot:'conversation.session.panel.'+slot, title, key, order:0, render,
      });
      window.__sectionMounts = [];
      window.__row = id => add(id+'@1','environment.row',id,(host,ctx) => {
        const control = document.createElement('button');
        control.dataset.panelRow = id;
        control.className = 'rsi-btn-ghost';
        control.textContent = id === 'peer' ? (en ? 'Preview changes' : '预览更改') : id;
        control.onclick = ctx.props.dismissOverlay;
        host.append(control);
        window.__sectionMounts.push(ctx);
      });
      window.__row('preview');
      add('empty@1','section','empty',() => {});
      add('compile@1','section','build',(host,ctx) => {
        host.dataset.presentation = ctx.props.presentation;
        host.textContent = en ? '2 checks passed' : '2 项检查通过';
      });
      add('log@1','section.actions','details',host => {
        const button = document.createElement('button');
        button.dataset.panelAction = 'build';
        button.className = 'rsi-btn-ghost';
        button.textContent = en ? 'Open log' : '打开日志';
        host.append(button);
      },'build');
    },{title,en:locale === 'en'});
    assert.equal(await row.count(),1,'The visible panel mounts Environment rows');
    await row.click();
    assert.equal(await panel.getAttribute('data-mode'),'docked');
    const section = panel.locator('[data-panel-section="build"]');
    assert.equal(await section.getByRole('heading',{name:title}).count(),1);
    assert.equal(await section.locator('[data-panel-action]').count(),1);
    assert.equal(await section.locator('[data-presentation="docked"]').count(),1);
    assert(await panel.locator('[data-panel-section="empty"]').isHidden());
    await row.focus();
    await page.evaluate(() => window.__row('peer'));
    assert(await panel.locator('[data-panel-row="preview"]').evaluate(el => document.activeElement === el));
    assert.equal(await page.evaluate(() => window.__sectionMounts.length),2);
    await page.evaluate(() => window.__E2E__.slots.discardGeneration('preview@1'));
    assert(await toggle.evaluate(el => document.activeElement === el));
    assert.equal(await row.count(),1);
    if (process.env.RSI_WEB_REPORT) await panel.screenshot({path:join(process.env.RSI_WEB_REPORT,'panel-sections-'+locale+'.png')});
    await page.setViewportSize({width:390,height:844});
    await panel.waitFor({state:'hidden'});
    assert.equal(await action.count(),0);
    await toggle.click();
    assert.equal(await section.locator('[data-presentation="overlay"]').count(),1);
    await page.evaluate(() => window.__sectionMounts[0].props.dismissOverlay());
    assert(await panel.isVisible());
    await row.click();
    assert(await panel.isHidden());
    await toggle.click();
    await page.evaluate(() => window.__E2E__.controller.selectSession('sess_b'));
    assert(await panel.isHidden());
    assert(await page.evaluate(() => window.__sectionMounts.every(ctx => !ctx.isActionValid())));
    await toggle.click();
    assert.deepEqual(await page.evaluate(() => {
      const ctx = window.__sectionMounts.at(-1);
      return [ctx.sessionId,ctx.props.presentation,ctx.isActionValid()];
    }),['sess_b','overlay',true]);
    await action.focus();
    await page.evaluate(() => window.__E2E__.slots.discardGeneration('log@1'));
    assert.equal(await action.count(),0);
    assert(await toggle.evaluate(el => document.activeElement === el),'Removed heading action returns focus');
    assert(await section.isVisible());
    await page.evaluate(() => window.__E2E__.slots.discardGeneration('compile@1'));
    assert.equal(await section.count(),0);
  } finally { await page.close(); }
}

async function checkRemoteEnvironment(context, origin, locale) {
  const page = await context.newPage();
  try {
    await page.setViewportSize({width:1440,height:900});
    await page.goto(origin + '/workbench');
    await page.waitForFunction(() => Boolean(window.__E2E__));
    const panel = page.locator('[data-session-panel]');
    const folder = panel.locator('[data-action="session-details"]');
    await folder.waitFor();
    await page.evaluate(() => {
      window.__opening = window.__E2E__.controller.selectSession({
        sessionId:'remote-review',title:'Remote search result',cwd:'/repo/a/packages',
      });
    });
    await page.waitForFunction(() => typeof window.__E2E__.releaseReviewHistory === 'function');
    const pending = await folder.isVisible();
    await page.evaluate(() => {
      window.__E2E__.releaseReviewHistory();
      return window.__opening;
    });
    await folder.click();
    const target = panel.locator('[data-session-target]');
    if (process.env.RSI_WEB_REPORT) await panel.locator('[data-panel-section="environment"]').screenshot({
      path:join(process.env.RSI_WEB_REPORT,'remote-environment-'+locale+'.png'),
    });
    assert.deepEqual({
      pending, name:await folder.locator('.rsi-session-folder-name').innerText(),
      target:await target.getAttribute('data-session-target'), description:await target.innerText(),
    }, {pending:false,name:'packages',target:'ssh',description:'SSH build'});
    assert.match(await folder.getAttribute('aria-label'), /[/]repo[/]a[/]packages.*SSH build/);
    assert.equal(await page.evaluate(() => window.__E2E__.controller.localSessionWorkspace), undefined);
    await page.evaluate(() => window.__E2E__.controller.selectSession('sess_a'));
    await folder.click();
    assert.equal(await target.getAttribute('data-session-target'), 'local');
    assert.equal(await folder.locator('.rsi-session-folder-name').innerText(), 'a');
    const showPath = path => page.evaluate(cwd => window.__E2E__.controller.store.setState(s =>
      ({...s,activeSummary:{...s.activeSummary,cwd}})), path);
    for (const [path, name, parent] of [
      ['/project/', 'project', '/'], ['C:\\项目\\', '项目', 'C:\\'],
      ['C:\\', 'C:\\', ''], ['/', '/', ''], ['\\\\server\\share\\work', 'work', '\\\\server\\share'],
    ]) {
      await showPath(path);
      assert.deepEqual(await folder.locator('.rsi-session-folder-name, .rsi-session-folder-parent').allTextContents(), [name,parent], path);
      assert((await folder.getAttribute('aria-label')).includes(path));
      assert((await folder.getAttribute('title')).endsWith(path));
    }
    await showPath('/shared/departments/team/repositories/开发/rsiversi');
    const parent = folder.locator('.rsi-session-folder-parent');
    assert(await parent.evaluate(el => {
      const box = el.getBoundingClientRect();
      const text = document.createRange();
      text.selectNodeContents(el);
      const bounds = text.getBoundingClientRect();
      return bounds.width > box.width && Math.abs(bounds.right - box.right) < 1;
    }), 'a clipped local path keeps the nearest parent in view');
    if (process.env.RSI_WEB_REPORT) await folder.screenshot({
      path:join(process.env.RSI_WEB_REPORT,'folder-tail-'+locale+'.png'),
    });
  } finally {
    await page.close();
  }
}

async function checkDirectoryFlows(context, origin, locale) {
  const page = await context.newPage();
  try {
    await page.setViewportSize({width:1440,height:900});
    await page.goto(origin + '/workbench');
    await page.waitForFunction(() => Boolean(window.__E2E__));
    const activator = name => page.locator('[data-action="'+name+'"]:visible').first();
    const dialog = page.locator('dialog.rsi-workspace-picker[open]');
    const add = activator('add-workspace');
    const title = locale === 'en' ? 'Shared folder' : '共享文件夹';
    const failure = locale === 'en' ? 'Folder unavailable' : '文件夹不可用';
    const requests = () => page.evaluate(() => window.__E2E__.rpcLog.filter(r => r.path.includes('/workspace/register/')).map(r => r.req.path));
    await page.evaluate(title => {
      const {slots} = window.__E2E__;
      window.__directoryRequests = [];
      window.__installDirectory = (name,id) => slots.forGeneration(id,'folders').register({
        slot:name+'.directoryFlow',id:'choose',order:0,
        render(host,ctx) {
          const {props} = ctx;
          window.__directoryRequests.push(props);
          const button = document.createElement('button');
          button.type = 'button';
          button.className = 'rsi-btn';
          button.autofocus = true;
          button.textContent = name === 'sidebar.workspaces' ? title : name === 'workspace.picker' ? 'Schedule folder' : 'Draft folder';
          button.onclick = () => props.onPicked(name === 'sidebar.workspaces' ? '/shared' : '/new');
          host.append(button);
        },
      });
      window.__installDirectory('sidebar.workspaces','sidebar@1');
      window.__installDirectory('conversation.hero.workspace','hero@1');
      window.__installDirectory('workspace.picker','picker@1');
    },title);
    await add.click();
    const shared = dialog.getByRole('button',{name:title});
    assert(await shared.isVisible(),'The sidebar Add action should use its directory renderer');
    assert.equal(await dialog.locator('.rsi-dir-scope').count(),0);
    assert(await dialog.locator('#rsi-workspace-heading').isVisible());
    await page.evaluate(message => window.__directoryRequests[0].onError(message),failure);
    assert.equal(await dialog.getByRole('alert').innerText(),failure);
    if (process.env.RSI_WEB_REPORT) await dialog.screenshot({path:join(process.env.RSI_WEB_REPORT,'workspace-flow-'+locale+'.png')});
    await page.evaluate(() => window.__directoryRequests[0].onCancel());
    await page.waitForFunction(() => document.activeElement?.dataset.action === 'add-workspace');
    await add.click();
    await shared.click();
    await page.waitForFunction(() => Boolean(window.__E2E__.acceptShared));
    assert(await shared.isDisabled());
    assert.deepEqual(await page.evaluate(() => {
      const old = window.__directoryRequests[0];
      old.onPicked('/old');
      old.onCancel();
      const p = window.__directoryRequests[1];
      p.onPicked('/duplicate');
      return [p.open,p.busy];
    }),[true,true]);
    assert.deepEqual(await requests(),['/shared']);
    await page.evaluate(() => {
      const {slots,acceptShared} = window.__E2E__;
      slots.discardGeneration('sidebar@1');
      acceptShared();
    });
    await dialog.locator('.rsi-dir-scope').waitFor();
    await page.waitForFunction(() => !document.querySelector('dialog.rsi-workspace-picker select').disabled);
    assert(await page.evaluate(() => window.__E2E__.controller.store.getSnapshot().activeWorkspaceId === window.__E2E__.wsA));
    await dialog.locator("select").selectOption("ssh");
    await dialog.locator('[name="sshTarget"]').fill("demo");
    await dialog.locator('.rsi-dir-edit-zone').click();
    await dialog.locator('.rsi-dir-path-input').fill('/pending');
    await dialog.locator('.rsi-dir-path-input').press('Enter');
    await page.waitForFunction(() => Boolean(window.__E2E__.finishBrowse));
    await page.evaluate(() => {
      window.__installDirectory('sidebar.workspaces','sidebar@2');
      window.__E2E__.finishBrowse();
    });
    assert(await shared.isVisible());
    assert(await page.evaluate(() => window.__E2E__.browseSignal.aborted));
    await page.evaluate(() => window.__directoryRequests.at(-1).onPicked('/denied'));
    assert.equal(await dialog.getByRole('alert').innerText(),'Folder unavailable');
    assert(await shared.isEnabled());
    assert(await dialog.evaluate(async picker => {
      const chip = document.querySelector('.rsi-workspace-chip');
      const closed = new Promise(resolve => picker.addEventListener('close',resolve,{once:true}));
      picker.close();
      chip.focus();
      await closed;
      return document.activeElement === chip;
    }),'Directory dismissal must preserve the next focused control');
    await page.keyboard.press('Enter');
    await page.locator('.rsi-workspace-menu').getByRole('button',{name:locale === 'en' ? 'Add workspace' : '添加工作区'}).click();
    await dialog.getByRole('button',{name:'Draft folder'}).click();
    await dialog.waitFor({state:'detached'});
    assert.deepEqual(await requests(),['/shared','/denied','/new']);
    assert.deepEqual(await page.evaluate(() => {
      const {controller} = window.__E2E__;
      const {activeWorkspaceId,activeSessionId} = controller.store.getSnapshot();
      window.holdCatalog = true;
      controller.store.setState(s => ({...s,activeWorkspaceId:null,workspaces:[],sessions:[]}));
      return [activeWorkspaceId, activeSessionId];
    }),['ws_extra',null]);
    await activator('open-schedules').click();
    await page.waitForFunction(() => Boolean(window.publishCatalog));
    await page.evaluate(() => {
      const catalog = [...window.__E2E__.streams.values()].find(s => s.path.endsWith('/scheduled-tasks-observe/5/stream'));
      catalog.handlers.onItem({kind:'complete',pages:0});
    });
    await activator('reminder-options').click();
    await activator('manual-reminder').click();
    await activator('schedule-workspace').click();
    await dialog.getByRole('button',{name:'Schedule folder'}).click();
    await dialog.waitFor({state:'detached'});
    assert.equal(await page.locator('select[name=destination]').inputValue(),'ws_extra');
    assert(await activator('schedule-workspace').isEnabled());
    assert.equal(await page.evaluate(() => window.__E2E__.controller.store.getSnapshot().activeWorkspaceId),null);
    assert.deepEqual(await requests(),['/shared','/denied','/new','/new']);
  } finally {
    await page.close();
  }
}

async function checkWorkspaceMenu(context, origin, locale) {
  const page = await context.newPage();
  try {
    await page.goto(origin + '/workbench');
    await page.waitForFunction(() => Boolean(window.__E2E__));
    const trigger = page.locator('.rsi-workspace-chip');
    const menu = page.locator('.rsi-workspace-menu');
    await trigger.press('Enter');
    const {wsA,wsB} = await page.evaluate(() => {
      const {controller,wsA,wsB} = window.__E2E__;
      window.__oldChoice = document.querySelector('.rsi-workspace-menu button[value="'+wsB+'"]');
      controller.store.setState(s => ({...s,historyLoaded:true,entries:[{id:'q',role:'user',text:'First',turnId:'t'}]}));
      return {wsA,wsB};
    });
    assert.equal(await page.locator('.rsi-empty-state').count(), 0);
    assert(!await menu.isVisible());
    const selected = () => page.evaluate(() => window.__E2E__.controller.store.getSnapshot().activeWorkspaceId);
    await page.evaluate(() => window.__oldChoice.click());
    assert.equal(await selected(),wsA,'A detached option cannot move a conversation to another workspace');
    await page.evaluate(() => {
      const {controller,slots,wsA,wsB} = window.__E2E__;
      controller.selectWorkspace(wsA,'blank');
      window.__popups = [];
      window.__addPicker = (id,broken=false) => slots.forGeneration(id,'project').register({
        slot:'conversation.hero.workspace',id:'menu',order:0,
        render(host,ctx) {
          const p = ctx.props;
          window.__popups.push(p);
          if (broken) throw new Error('failed menu');
          const pick = document.createElement('button');
          pick.textContent = 'Repository B';
          pick.autofocus = true;
          pick.onclick = () => p.onPick(wsB);
          host.append(pick);
        },
      });
      window.__addPicker('popup@1');
    });
    assert.equal(await page.evaluate(() => window.__popups.length),0);
    await trigger.press('Enter');
    const choice = menu.getByRole('button',{name:'Repository B'});
    assert(await choice.isVisible(),'The workspace menu must use the elected renderer');
    if (process.env.RSI_WEB_REPORT) await page.locator('.rsi-conversation-body').screenshot({
      path:join(process.env.RSI_WEB_REPORT,'workspace-menu-'+locale+'.png'),
    });
    assert.deepEqual(await page.evaluate(() => {
      const p = window.__popups[0];
      return [p.open,p.selectedId,p.anchorRef.current === document.querySelector('.rsi-workspace-chip')];
    }),[true,wsA,true]);
    await choice.focus();
    await page.evaluate(() => {
      window.__E2E__.slots.discardGeneration('popup@1');
      window.__popups[0].onPick(window.__E2E__.wsB);
      window.__popups[0].onClose();
    });
    assert.equal(await selected(),wsA);
    assert(await trigger.evaluate(el => document.activeElement === el));
    assert(await menu.getByRole('searchbox').isVisible());
    await page.evaluate(() => {
      window.__addPicker('popup@2',true);
      window.__popups.at(-1).onPick(window.__E2E__.wsB);
    });
    assert.equal(await selected(),wsA);
    await menu.getByRole('searchbox').press('Escape');
    await page.evaluate(() => {
      window.__E2E__.slots.discardGeneration('popup@2');
      window.__addPicker('popup@3');
    });
    await trigger.press('Enter');
    await page.evaluate(() => window.__popups.at(-1).onClose());
    assert(!await menu.isVisible());
    await trigger.press('Enter');
    await page.evaluate(() => window.__popups.at(-2).onPick(window.__E2E__.wsB));
    assert.equal(await selected(),wsA);
    await choice.press('Enter');
    assert(!await menu.isVisible());
    assert.equal(await selected(),wsB);
  } finally {
    await page.close();
  }
}

async function checkDrawerLeading(browser, origin, locale) {
  const page = await browser.newPage({locale,hasTouch:true,viewport:{width:768,height:844}});
  try {
    await page.goto(origin + '/workbench');
    const toggle = page.locator('[data-action="toggle-navigation"]:visible');
    await toggle.waitFor();
    await page.evaluate(() => {
      const stats = window.__leading = {mounts:0, removed:0};
      window.__E2E__.app.slots.forGeneration("opener@1","opener").register({
        slot:"shell.leading", id:"drawer", order:0,
        render(host, ctx) {
          stats.mounts++;
          const button = document.createElement("button");
          button.className = "rsi-btn-ghost";
          button.textContent = "☰";
          button.setAttribute("aria-label","Navigation");
          button.setAttribute("aria-controls",ctx.props.controls);
          button.addEventListener("click",ctx.props.toggleSidebar);
          stats.open = ctx.props.toggleSidebar;
          host.append(button);
          return () => stats.removed++;
        },
      });
    });
    const counts = () => page.evaluate(() => [window.__leading.mounts, window.__leading.removed]);
    assert.deepEqual(await counts(),[0,0]);
    await page.setViewportSize({width:767,height:844});
    const button = page.getByRole("button",{name:"Navigation",exact:true});
    await button.waitFor();
    assert.equal(await button.getAttribute('aria-controls'),'rsi-navigation');
    await page.setViewportSize({width:390,height:844});
    const checkHit = async () => assert(await button.evaluate(el => {
      const {width,height,x,y} = el.getBoundingClientRect();
      return width >= 44 && height >= 44 && el.contains(document.elementFromPoint(x + width/2, y + height/2));
    }),"the active header must expose the drawer opener");
    await checkHit();
    await button.tap();
    await page.keyboard.press("Escape");
    assert(await button.evaluate(el => el === document.activeElement));
    await button.tap();
    await page.locator('[data-action="more-panels"]').tap();
    await page.locator('[data-action="open-schedules"]').tap();
    await page.locator('#rsi-schedules-title').waitFor();
    await checkHit();
    if (process.env.RSI_WEB_REPORT) await page.screenshot({path:join(process.env.RSI_WEB_REPORT,'drawer-control-'+locale+'.png')});
    await button.tap();
    await page.locator('.rsi-drawer-scrim').tap({position:{x:375,y:400}});
    await page.locator('[data-action="close-schedules"]').tap();
    await button.tap();
    await page.locator('[data-action="more-panels"]').tap();
    await page.locator('[data-action="browse-plugins"]').tap();
    await page.locator('#rsi-plugins-title').waitFor();
    await checkHit();
    if (process.env.RSI_WEB_REPORT) await page.screenshot({path:join(process.env.RSI_WEB_REPORT,'plugins-control-'+locale+'.png')});
    await page.locator('[data-action="close-plugins"]').tap();
    assert.deepEqual(await counts(),[1,0]);
    await page.setViewportSize({width:768,height:844});
    await toggle.waitFor();
    assert.deepEqual(await counts(),[1,1]);
    assert.equal(await page.evaluate(() => {
      window.__leading.open();
      return window.__E2E__.app.dock.store.getSnapshot().leftOpen;
    }),false);
    await page.setViewportSize({width:390,height:844});
    await button.focus();
    await page.evaluate(() => window.__E2E__.app.slots.discardGeneration("opener@1"));
    assert.deepEqual(await counts(),[2,2]);
    assert(await toggle.evaluate(el => el === document.activeElement));
    await toggle.tap();
    await page.keyboard.press("Escape");
  } finally { await page.close(); }
}

async function checkQuotaNotice(browser, origin, locale) {
  const page = await browser.newPage({locale,hasTouch:true,viewport:{width:320,height:568}});
  try {
    await page.goto(origin + '/workbench');
    await page.waitForFunction(() => [...(window.__E2E__?.streams.values() ?? [])]
      .some(s => s.path.endsWith('/session/observe/10/stream')));
    const notice = page.locator('[data-slot="shell.quota-notice"]');
    const input = page.locator('textarea[name="prompt"]');
    await input.focus();
    await page.evaluate(() => {
      const env = window.__E2E__;
      const stream = [...env.streams.values()].find(s => s.path.endsWith('/session/observe/10/stream'));
      env.failTurn = (seq,code = 'provider.quota',status = 'failed') => {
        stream.handlers.onItem({target:stream.req.target,body:{kind:'fact',durable_fact_seq:seq,
          fact:{seq,body:{type:'turn_terminal',turn_id:'failure-'+seq,outcome:{status,code}}}}});
      };
      env.failTurn(100,'provider.rate_limited');
    });
    assert.equal(await notice.count(),0);
    await page.evaluate(() => window.__E2E__.failTurn(101));
    assert(await input.evaluate(el => el === document.activeElement));
    const en = locale === 'en';
    const models = notice.getByRole('button',{name:en?'Models':'模型',exact:true});
    assert(await models.isVisible());
    assert(await notice.evaluate(el => {
      const rect = el.getBoundingClientRect();
      const panes = document.querySelector('.rsi-workbench-panes').getBoundingClientRect();
      return rect.top >= panes.bottom && rect.bottom <= innerHeight && el.scrollWidth <= el.clientWidth &&
        [...el.querySelectorAll('button')].every(b => b.offsetWidth >= 44 && b.offsetHeight >= 44);
    }),"the notice fits without covering other controls");
    if (process.env.RSI_WEB_REPORT) await page.screenshot({path:join(process.env.RSI_WEB_REPORT,'quota-compact-'+locale+'.png')});
    const old = await models.elementHandle();
    await page.evaluate(() => window.__E2E__.controller.setup.store.setState(s => ({...s,allowed:false})));
    await old.evaluate(el => el.click());
    await old.dispose();
    assert.equal(await page.locator('dialog[open]').count(),0);
    assert.equal(await models.count(),0);
    await page.evaluate(async () => {
      const {setLocale,localeStore} = await import('/document/assets/kernel/i18n.js');
      const original = localeStore.getSnapshot();
      setLocale(original === 'en' ? 'zh-CN' : 'en');
    });
    assert.equal(await notice.getByRole('status').innerText(),en ? '请检查服务商额度' : 'Check your provider quota');
    await page.evaluate(async code => {
      const {setLocale} = await import('/document/assets/kernel/i18n.js');
      setLocale(code);
      window.__E2E__.controller.setup.store.setState(s => ({...s,allowed:true}));
    },locale);
    await models.tap();
    assert.equal(await notice.count(),0);
    await page.locator('[data-settings-tab="models"][aria-selected="true"]').waitFor();
    await page.keyboard.press('Escape');
    await page.evaluate(() => {
      const env = window.__E2E__;
      env.failTurn(101);
      const plugin = env.slots.forGeneration('credit@1','credit');
      plugin.register({
        slot:'shell.quota-notice',id:'notice',order:1,
        select:ctx => ctx.props.code === 'provider.quota',
        render(host,ctx) {
          env.credit = ctx;
          const close = document.createElement('button');
          close.textContent = 'Dismiss warning';
          close.onclick = ctx.props.dismiss;
          host.append(close);
        },
      });
    });
    assert.equal(await notice.count(),0,"duplicate facts leave a dismissed notice closed");
    await page.evaluate(() => window.__E2E__.failTurn(102,'provider.quota','partial_failed'));
    const replacement = notice.getByRole('button',{name:'Dismiss warning'});
    const held = await replacement.elementHandle();
    await page.evaluate(() => window.__E2E__.failTurn(103));
    await page.locator('[data-action="toggle-navigation"]:visible').tap();
    assert(await notice.evaluate(el => el.inert));
    await page.locator('[data-action="open-plugins"]').tap();
    await page.locator('#rsi-plugins-title').waitFor();
    await page.evaluate(() => window.__E2E__.controller.selectSession("sess_b"));
    assert(await held.evaluate(el => el.isConnected && !el.closest('[inert]')));
    await held.dispose();
    assert.equal(await page.evaluate(() => {
      const env = window.__E2E__;
      env.slots.discardGeneration("credit@1");
      env.credit.props.dismiss();
      return env.credit.isActionValid();
    }),false);
    const dismiss = notice.locator('[data-action="dismiss-quota"]');
    await dismiss.press("Enter");
    assert.equal(await notice.count(),0);
    assert(await page.locator('#rsi-plugins-title').evaluate(el => el === document.activeElement));
    assert.equal(await page.evaluate(() =>
      window.__E2E__.rpcLog.filter(({path}) => path.includes('/providers/quota/')).length),0);
  } finally { await page.close(); }
}

async function checkArchiveNotice(context, origin, locale) {
  const page = await context.newPage();
  try {
    await page.setViewportSize({width:1440,height:900});
    await page.goto(origin + '/workbench');
    const row = page.locator('.rsi-session-item[data-session-id="sess_a"]');
    await row.waitFor();
    const archive = page.locator('[data-archive-session="sess_a"]');
    const undo = page.locator('[data-action="undo-archive"]');
    const notice = page.locator('.rsi-archive-notice');
    await page.evaluate(() => {
      const calls = window.__archiveCalls = [];
      window.__E2E__.controller.archiveSession = async (session,action) => {
        calls.push([session,action]);
        if (action === 'restore') {
          if (window.__deferUndo) return new Promise(resolve => window.__finishUndo = resolve);
          if (window.__failUndo) throw Error(window.__failUndo);
        }
        if (action === 'archive' && window.__running) return [{kind:'turn'}];
        return null;
      };
    });
    await row.hover();
    await archive.click();
    await undo.waitFor();
    const retired = await undo.elementHandle();
    await page.locator('[data-action="search-history"]').click();
    assert.equal(await notice.count(),0);
    await retired.evaluate(button => button.click());
    await retired.dispose();
    const calls = () => page.evaluate(() => window.__archiveCalls);
    assert.deepEqual(await calls(),[["sess_a","archive"]],"retired Undo must never restore");
    await page.keyboard.press("Escape");
    await row.hover();
    await archive.click();
    const message = 'Restore failed ' + 'x'.repeat(256);
    await page.evaluate(error => window.__failUndo = error,message);
    await undo.click();
    assert.equal(await notice.getByRole('status').innerText(),message);
    assert(await undo.evaluate(el => !el.disabled && el === document.activeElement));
    await page.setViewportSize({width:320,height:240});
    const size = await notice.evaluate(bar => {
      const status = bar.querySelector('[role="status"]');
      const rect = bar.getBoundingClientRect();
      return {fits:rect.top >= 0 && rect.width <= 320,
        scrollable:status.scrollHeight > status.clientHeight && getComputedStyle(status).overflowY === "auto"};
    });
    assert.deepEqual(size,{fits:true,scrollable:true});
    await page.setViewportSize({width:1440,height:900});
    await page.evaluate(() => {
      window.__failUndo = false;
      window.__deferUndo = true;
      window.__E2E__.app.slots.forGeneration('toast@1','toast').registerFactory('workspace.toast.content',{
        render(host, ctx) {
          window.__toastFactory = ctx;
          host.textContent = ctx.props.message;
        },
      });
    });
    assert.match(await notice.innerText(),/Session A/);
    await page.evaluate(() => {
      const {undo} = window.__toastFactory.props;
      void undo();
      void undo();
    });
    assert.equal((await calls()).length,4,'only one restore can be pending for a notice');
    const workspace = await page.evaluate(() => window.__E2E__.wsB);
    const disclosure = page.locator('[data-action="toggle-workspace"][data-workspace-id="' + workspace + '"]');
    if (await disclosure.getAttribute('aria-expanded') === 'false') await disclosure.click();
    const second = page.locator('[data-archive-session="sess_b"]');
    await page.locator('.rsi-session-item[data-session-id="sess_b"]').hover();
    await second.click();
    assert.match(await notice.innerText(),/Session B/);
    await page.evaluate(() => {
      window.__finishUndo(null);
      window.__deferUndo = false;
      window.__running = true;
    });
    assert.match(await notice.innerText(),/Session B/,'an older completion must keep the latest notice');
    assert.equal(await page.evaluate(async () => {
      const ctx = window.__toastFactory;
      window.__E2E__.app.slots.discardGeneration('toast@1');
      ctx.props.dismissToast();
      await ctx.props.undo();
      return ctx.isActionValid();
    }),false);
    await undo.click();
    await notice.waitFor({state:"detached"});
    assert.deepEqual((await calls()).slice(4),[["sess_b","archive"],["sess_b","restore"]]);
    await page.evaluate(() => {
      const plugin = window.__E2E__.app.slots.forGeneration("stop@1","stop");
      for (const key of ["archived","stoppedAndArchived"]) plugin.register({
        slot:"workspace.toast",key,id:key,order:0,
        render(host, ctx) {
          window.__stop = ctx;
          const control = document.createElement("button");
          control.className = 'rsi-btn';
          control.textContent = 'Undo ' + ctx.props.sessionId;
          control.onclick = ctx.props.undo;
          host.append(ctx.props.message,control);
          return () => window.__toastReleased = true;
        },
      });
    });
    await row.hover();
    await archive.click();
    await page.locator('dialog.rsi-archive-confirm').getByRole('button').last().click();
    const custom = notice.getByRole('button',{name:'Undo sess_a'});
    await custom.waitFor();
    assert.deepEqual(await page.evaluate(() => {
      const ctx = window.__stop;
      return [ctx.props.kind,ctx.props.sessionId,ctx.sessionId];
    }),["stoppedAndArchived","sess_a",null]);
    if (process.env.RSI_WEB_REPORT) await page.screenshot({path:join(process.env.RSI_WEB_REPORT,'archive-contribution-'+locale+'.png')});
    await custom.click();
    await notice.waitFor({state:'detached'});
    assert.deepEqual((await calls()).slice(-3),[["sess_a","archive"],["sess_a","stop_and_archive"],["sess_a","restore"]]);
    assert(await page.evaluate(() => window.__toastReleased && !window.__stop.isActionValid()));
    await page.evaluate(() => {
      window.__running = false;
      const {slots} = window.__E2E__.app;
      slots.discardGeneration("stop@1");
      slots.forGeneration("silent@1","silent").register({
        slot:"workspace.toast", key:"archived", id:"hidden", order:0,
        render(_host, {props}) {
          props.dismissToast();
          void props.undo();
          return () => window.__releasedDuringRender = true;
        },
      });
    });
    await row.hover();
    await archive.click();
    assert(await page.evaluate(() => window.__releasedDuringRender));
    assert.equal((await calls()).at(-1)[1],"archive","a synchronous dismissal ends undo access");
    assert.equal(await notice.count(),0);
  } finally { await page.close(); }
}

async function checkDirectoryOwner(browser, origin, locale, userAgent) {
  // This scenario changes the persisted directory grouping.
  const page = await browser.newPage({locale, userAgent, viewport:{width:1440, height:900}});
  try {
    await page.goto(origin + "/workbench");
    const row = page.locator('.rsi-session-item[data-session-id="sess_a"]');
    await row.waitFor();
    const title = row.locator(".rsi-session-title");
    const search = page.locator('[data-action="search-history"]');
    const prior = await title.elementHandle();
    await search.click();
    const writes = await prior.evaluate(label => {
      const {controller} = window.__E2E__;
      const observed = new MutationObserver(() => {});
      observed.observe(label, {
        subtree:true, characterData:true, childList:true,
      });
      for (let i = 0; i < 20; i++) {
        controller.store.setState(s => ({...s,sessions:s.sessions.map(item => item.sessionId === "sess_a" ?
          {...item,title:"Update " + i} : item)}));
      }
      return observed.takeRecords().length;
    });
    console.info("hidden directory writes", writes);
    assert.equal(writes,0);
    await page.keyboard.press("Escape");
    assert.equal(await title.innerText(), "Update 19");
    const nav = page.locator('[data-action="toggle-navigation"]:visible');
    const custom = page.locator('[data-test="workspace-section"]');
    const marks = await page.evaluate(() => {
      const {slots} = window.__E2E__.app;
      const stats = window.__counts = {mounted:0, disposed:0};
      slots.forGeneration("row@1","row").register({
        slot:"sidebar.session.row.trailing", id:"title", order:0,
        render(host, ctx) {
          if (ctx.props.sessionId !== "sess_a") return;
          stats.mounted++;
          host.textContent = "3";
          return () => stats.disposed++;
        },
      });
      return stats;
    });
    assert.deepEqual(marks,{mounted:1,disposed:0});
    await row.focus();
    await page.evaluate(() => {
      const {slots} = window.__E2E__.app;
      slots.forGeneration("section@1","section").register({
        slot:"sidebar.workspaces", id:"alternative", order:1200,
        render(host, ctx) {
          const button = document.createElement("button");
          button.dataset.test = "workspace-section";
          button.className = "rsi-btn-ghost";
          button.setAttribute("aria-label","Workspaces");
          button.textContent = ctx.props.wide ? "Workspaces" : "W";
          button.onclick = ctx.props.expandSidebar;
          (window.__directoryLayouts ??= []).push(ctx.props.wide);
          window.__section = ctx;
          host.append(button);
        },
      });
    });
    const focused = el => el.evaluate(node => document.activeElement === node);
    assert(await focused(nav));
    assert.equal(await row.count(),0);
    assert.deepEqual(await page.evaluate(() => window.__counts),{mounted:1,disposed:1});
    await custom.press("Control+Alt+k");
    await page.locator('.rsi-history-search').waitFor();
    assert.equal(await custom.count(),0);
    assert(!await page.evaluate(() => window.__section.isActionValid()));
    await page.keyboard.press("Escape");
    assert(await focused(custom), "the replacement regains keyboard focus after search");
    await nav.click();
    assert.equal(await custom.innerText(),"W");
    if (process.env.RSI_WEB_REPORT) await page.screenshot({path:join(process.env.RSI_WEB_REPORT,"directory-rail-"+locale+".png")});
    await page.evaluate(() => { window.__directoryLayouts = []; });
    await custom.press("Control+Alt+k");
    await page.locator('.rsi-history-search').waitFor();
    await page.keyboard.press("Escape");
    assert.deepEqual(await page.evaluate(() => window.__directoryLayouts),[false],
      "search from the rail should not mount the expanded directory");
    await page.evaluate(() => { window.__rail = window.__section; });
    await custom.press("Enter");
    assert.equal(await custom.innerText(),"Workspaces");
    await nav.click();
    await page.evaluate(() => window.__rail.props.expandSidebar());
    assert.equal(await custom.innerText(),"W", "an old callback cannot reopen the sidebar");
    await page.setViewportSize({width:390,height:780});
    await custom.waitFor({state:"detached"});
    assert(!await page.evaluate(() => window.__section.isActionValid()));
    await nav.click();
    await custom.focus();
    await page.evaluate(() => {
      const {controller, app} = window.__E2E__;
      controller.store.setState(s => ({...s, sessions:s.sessions.map(item =>
        item.sessionId === "sess_a" ? {...item,title:"Visible again"} : item)}));
      app.slots.discardGeneration("section@1");
    });
    assert.equal(await title.innerText(), "Visible again");
    assert.deepEqual(await page.evaluate(() => window.__counts), {mounted:2,disposed:1});
    assert(await focused(page.locator('#rsi-navigation [data-action="toggle-navigation"]')));
    await page.evaluate(() => window.__E2E__.app.slots.discardGeneration("row@1"));
    await page.locator('[data-action="session-view-options"]').click();
    await page.locator('[data-action="toggle-session-grouping"]').click();
    await page.evaluate(() => {
      const {controller,wsA} = window.__E2E__;
      controller.store.setState(s => ({...s, activeSessionId:null,
        sessions:Array.from({length:3000}, (_, i) => ({
          workspaceId:wsA, sessionId:"test-" + i, title:"Session " + i, lastActivityMs:4000-i,
        }))}));
    });
    const list = await page.locator(".rsi-session-scroll").elementHandle();
    await list.evaluate(el => el.scrollTop = 1400*34 + 7);
    const middle = page.locator('[data-session-id="test-1400"]');
    await middle.waitFor();
    const before = (await middle.boundingBox()).y;
    await search.click();
    const mounted = await list.evaluate(el => el.querySelectorAll(".rsi-session-item").length);
    console.info("flat rows during search", mounted);
    assert.equal(mounted,0);
    await page.keyboard.press("Escape");
    await middle.waitFor();
    assert(Math.abs((await middle.boundingBox()).y - before) < 1, "flat rows restore their scroll anchor");
    await page.locator('#rsi-navigation [data-action="toggle-navigation"]').click();
    await nav.click();
    assert(await middle.isVisible(), "reopening the drawer must retain the flat-list anchor");
    assert(Math.abs((await middle.boundingBox()).y - before) < 1);
    await page.setViewportSize({width:1440, height:900});
    await page.locator('#rsi-navigation.is-rail').waitFor();
    assert.equal(await middle.count(),0);
    await nav.click();
    assert(await middle.isVisible(), "expanding from the rail must retain the flat-list anchor");
    await page.setViewportSize({width:390,height:780});
    await page.locator('#rsi-navigation.is-drawer[hidden]').waitFor({state:"attached"});
    await nav.click();
    await middle.waitFor();
    await page.setViewportSize({width:1440,height:900});
    await page.locator('#rsi-navigation:not(.is-rail, .is-drawer)').waitFor();
    assert(await middle.isVisible(), "docking an open drawer must not jump to the top");
    for (const action of ["open-plugins", "new-session"]) {
      await search.click();
      await page.locator('[data-action="' + action + '"]').click();
      assert(await search.isVisible(), action + " restores the wide directory after search");
    }
  } finally { await page.close(); }
}

async function checkWorkspaceRefresh(context, origin, locale) {
  const page = await context.newPage();
  try {
    await page.goto(origin + '/workbench');
    await page.waitForFunction(() => Boolean(window.__E2E__));
    const button = page.locator('.rsi-workspace-chip');
    await button.click();
    const search = page.locator('.rsi-workspace-menu [role="searchbox"]');
    await search.fill('repo b');
    await page.evaluate(() => window.__E2E__.controller.store.setState(s => ({...s,entries:[...s.entries]})));
    assert(await search.isVisible(), 'A transcript update must leave the workspace search open');
    assert.equal(await search.inputValue(), 'repo b');
    assert(await search.evaluate(el => document.activeElement === el));
    assert.deepEqual(await page.locator('.rsi-workspace-choices button:visible').allTextContents(), ['Repo B']);
    await page.evaluate(() => {
      const {controller, wsA} = window.__E2E__;
      controller.store.setState(s => ({...s,workspaces:s.workspaces.filter(w => w.id !== wsA),
        activeWorkspaceId:null,activeWorkspace:{location:{kind:'local'},path:'/repo/a'}}));
    });
    assert(!await search.isVisible());
    assert.equal(await button.innerText(), locale === 'en' ? 'Choose workspace' : '选择工作区');
    assert.equal(await button.getAttribute('title'), await button.innerText());
    assert.equal(await page.evaluate(() => window.__E2E__.controller.localSessionWorkspace), '/repo/a');
    if (process.env.RSI_WEB_REPORT) await button.screenshot({path:join(process.env.RSI_WEB_REPORT,'lost-workspace-'+locale+'.png')});
  } finally {
    await page.close();
  }
}

async function checkImportSelection(context, origin) {
  const page = await context.newPage();
  try {
    await page.setViewportSize({width:1440,height:900});
    await page.goto(origin + '/workbench');
    await page.waitForFunction(() => Boolean(window.__E2E__));
    const owner = value => page.evaluate(value => window.__E2E__.controller.hostOwner.setState(value), value);
    const reads = () => page.evaluate(() => window.__E2E__.rpcLog.filter(c => c.path.includes('/chat-import-limits/')).length);
    const choose = page.locator('[data-action="choose-chat-archive"]');
    const input = page.locator('.rsi-chat-import input');
    const submit = page.locator('[data-action="import-chat"]');
    const zip = name => input.setInputFiles({name, mimeType:'application/zip', buffer:Buffer.alloc(1)});
    await owner(true);
    await openSidebarSettings(page);
    assert.equal(await reads(), 0, 'Opening General must not fetch archive limits');
    await page.evaluate(() => { window.__E2E__.limits = Promise.withResolvers(); });
    await zip('first.zip');
    await zip('second.zip');
    assert.equal(await reads(), 1);
    assert(await submit.isDisabled());
    await page.evaluate(() => {
      window.__E2E__.limits.reject(Error('Offline'));
      window.__E2E__.limits = Promise.withResolvers();
    });
    await submit.click();
    assert.equal(await reads(), 2);
    await choose.focus();
    await owner(null);
    assert.equal(await choose.count(), 0);
    assert(await page.getByRole('dialog').getByRole('tab', {selected:true})
      .evaluate(tab => tab === document.activeElement), 'Removing a focused import returns to General');
    await page.evaluate(() => window.__E2E__.limits.resolve({max_sessions:75}));
    await owner(true);
    assert(await choose.isVisible());
    assert(await submit.isHidden());
    await zip('third.zip');
    await page.locator('.rsi-chat-import small').filter({hasText:'75'}).waitFor();
    assert(await submit.isEnabled());
    assert.equal(await reads(), 3);
    await owner(false);
    assert.equal(await choose.count(), 0);
  } finally { await page.close(); }
}

async function checkQueuedPreset(context, origin, locale) {
  const page = await context.newPage();
  page.setDefaultTimeout(6_000);
  const errors = [];
  page.on("pageerror", error => errors.push(error.message));
  try {
    await page.setViewportSize({width:1240,height:850});
    await page.goto(origin+"/workbench");
    await page.waitForFunction(() => Boolean(window.__E2E__));
    await page.evaluate(async () => {
      const f = window.__E2E__;
      localStorage.removeItem("rsi.composer.preset.dismissed");
      f.extraPresets = [{id:"chat",name:"Chat",description:null,source:"system",broken:null}];
      f.controller.selectWorkspace(f.wsA,"blank");
      f.controller.mux.queueFirst = true;
      await f.controller.submitPrompt("Hold for review");
    });
    const stream = await page.waitForFunction(() => [...window.__E2E__.streams.values()].find(s =>
      s.path.endsWith("/session/surface-observe/8/stream") &&
      s.req.target === window.__E2E__.controller.store.getSnapshot().activeSessionId));
    const emit = (control_seq, fact_seq, selected_preset) => stream.evaluate(({handlers,req},cut) =>
      handlers.onItem({target:req.target,source:"projections",body:{cursor:{kind:"durable",control_seq:cut.control_seq,
        fact_seq:cut.fact_seq},selected_preset:cut.selected_preset,preset_selectable:!cut.fact_seq,entries:[]}}),
      {control_seq,fact_seq,selected_preset});
    const button = page.locator('.rsi-composer-preset button[data-action="choose-agent-preset"]');
    const tip = page.locator(".rsi-preset-notice");
    await emit(6,0,"standard");
    await tip.waitFor();
    const shot = async key => {
      const queued = page.locator(".rsi-input-queue button span").first();
      assert(await queued.evaluate(el => {
        const r=el.getBoundingClientRect();
        return el.contains(document.elementFromPoint(r.left+6,r.top+r.height/2));
      }), "the preset tip leaves the queued prompt visible");
      if (process.env.RSI_WEB_REPORT) await page.screenshot({path:join(process.env.RSI_WEB_REPORT,"preset-"+key+"-"+locale+".png")});
    };
    await shot("queued");
    await page.setViewportSize({width:390,height:844});
    await page.waitForFunction(() => window.__E2E__.app.dock.store.getSnapshot().isCompactViewport);
    await shot("phone");
    const fullyVisible = locator => locator.evaluate(el => {
      const r=el.getBoundingClientRect();
      return r.left>=0 && r.right<=innerWidth && el.scrollWidth<=el.clientWidth+1;
    });
    assert(await fullyVisible(tip));
    assert(await fullyVisible(button));
    const editor = page.locator(".rsi-composer-input");
    await editor.fill("Keep my draft");
    await tip.waitFor({state:"hidden"});
    assert.equal(await page.evaluate(() => localStorage.getItem("rsi.composer.preset.dismissed")),null);
    await emit(7,0,"standard");
    await button.click();
    await page.locator('.rsi-preset-menu [data-preset="chat"]').click();
    await page.waitForFunction(() => localStorage.getItem("rsi.composer.preset.dismissed") === "1");
    assert.deepEqual(await page.evaluate(() => window.__E2E__.rpcLog.findLast(c =>
      c.path.includes("/session/select-published-preset/")).req.input),{preset_id:"chat",control_seq:7});
    await emit(8,0,"chat");
    await button.click();
    const choice = await page.locator('.rsi-preset-menu [data-preset="notes"]').elementHandle();
    await emit(9,1,"chat");
    await button.waitFor({state:"hidden"});
    await choice.evaluate(el => el.click());
    assert.equal(await page.evaluate(() => window.__E2E__.rpcLog.filter(c =>
      c.path.includes("/session/select-published-preset/")).length),1);
    assert.equal(await editor.inputValue(),"Keep my draft");
    assert.deepEqual(errors,[]);
  } finally { await page.close(); }
}

async function checkSessionPreset(context, origin, locale) {
  const page = await context.newPage();
  try {
    await page.goto(origin + '/workbench');
    await page.waitForFunction(() => Boolean(window.__E2E__));
    const picker = page.locator('.rsi-preset-trigger');
    const choice = page.locator('.rsi-preset-menu [data-preset="notes"]');
    const privateDraft = () => page.evaluate(() => {
      const {controller,wsA} = window.__E2E__;
      controller.selectWorkspace(wsA,'blank');
    });
    await privateDraft();
    await picker.click();
    await choice.waitFor();
    const old = await choice.elementHandle();
    await choice.focus();
    await page.keyboard.press('Escape');
    await choice.waitFor({state:'detached'});
    assert(await picker.evaluate(el => el === document.activeElement));
    await old.evaluate(el => el.click());
    assert.equal(await page.evaluate(() => window.__E2E__.controller.store.getSnapshot().draft.preset), null,
      'A retired preset cannot change the private workspace draft');
    const log = operation => page.evaluate(operation => window.__E2E__.rpcLog
      .filter(c => c.path.includes('/'+operation+'/')).map(c => c.req),operation);
    const catalog = await log('agent-presets/list');
    const views = await log('preset-view');
    await page.evaluate(() => window.__E2E__.controller.selectSession('usage-fixture'));
    const label = page.locator('.rsi-fixed-preset');
    const report = id => page.evaluate(id => {
      const surface = [...window.__E2E__.streams.values()].find(s => s.path.endsWith('/session/surface-observe/8/stream'));
      surface.handlers.onItem({target:surface.req.target,source:'projections',body:{
        cursor:{kind:'durable',fact_seq:2,control_seq:1},selected_preset:id,entries:[]
      }});
    },id);
    await report('standard');
    assert.equal(await label.textContent(),locale === 'en' ? 'Standard' : '标准模式');
    assert(!await label.isVisible());
    await page.setViewportSize({width:1440,height:900});
    await label.waitFor();
    assert.equal(await label.getAttribute('aria-label'), locale === 'en' ? 'Agent preset' : 'Agent 预设');
    assert.equal(await label.evaluate(el => el.tabIndex),-1);
    const heading = await page.locator('#rsi-conversation-heading').textContent();
    if (process.env.RSI_WEB_REPORT) await page.screenshot({path:join(process.env.RSI_WEB_REPORT,'session-header-'+locale+'.png')});
    await page.evaluate(() => {
      const s = window.__E2E__;
      s.releaseHeader = s.app.slots.forGeneration('header@1','header').register({
        slot:'conversation.session.header.actions',id:'peer',order:10,render(host,ctx) {
          const b = document.createElement('button');
          b.textContent = 'Header peer';
          b.dataset.action = 'open-inspector';
          b.onclick = () => { if (ctx.isActionValid()) s.headerClicks = (s.headerClicks ?? 0) + 1; };
          host.append(b);
        },
      });
    });
    const peer = page.getByRole('button',{name:'Header peer'});
    const retiredPeer = await peer.elementHandle();
    await peer.click();
    for (const width of [540, 541]) {
      await page.setViewportSize({width, height:844});
      await page.waitForFunction(width => document.querySelector('.rsi-pane-main').clientWidth === width, width);
      assert.equal(await label.isVisible(), width > 540);
    }
    assert.equal(await page.locator('#rsi-conversation-heading').textContent(),heading);
    assert(await peer.evaluate(b => b === document.activeElement));
    const opener = page.locator('.rsi-conversation-identity > [data-action="open-inspector"]');
    await opener.click();
    assert(await retiredPeer.evaluate(el => el.isConnected), 'The inspector only removes its own opener');
    await page.locator('[data-action="close-inspector"]').click();
    assert(await opener.evaluate(el => el === document.activeElement));
    await peer.focus();
    await page.evaluate(() => window.__E2E__.releaseHeader());
    assert(await page.locator('[data-action="conversation-actions"]').evaluate(el => document.activeElement === el));
    await retiredPeer.evaluate(el => el.click());
    assert.equal(await page.evaluate(() => window.__E2E__.headerClicks),1);
    assert.deepEqual(await log('agent-presets/list'), catalog);
    assert.deepEqual(await log('preset-view'), views, 'An existing conversation needs no preset picker read');
    await privateDraft();
    assert.equal(await label.count(),0);
    await page.evaluate(() => window.__E2E__.controller.selectSession('usage-fixture'));
    await report('notes-' + 'x'.repeat(220));
    assert.equal(await label.textContent(),'notes-' + 'x'.repeat(220));
    assert(await label.evaluate(el => el.offsetWidth <= 180 && el.offsetWidth > 0));
    await privateDraft();
    await page.setViewportSize({width:390,height:844});
    await page.evaluate(() => window.__E2E__.controller.selectSession('sess_a'));
    await picker.waitFor({timeout:4000});
    assert.deepEqual(await log('agent-presets/list'), catalog);
    assert.equal(await picker.textContent(),locale === 'en' ? 'Standard' : '标准模式');
    await picker.click();
    await choice.waitFor();
    assert.equal(await page.locator('.rsi-preset-menu [data-preset=""]').count(),0);
    assert.equal(await page.locator('[data-preset="standard"]').getAttribute('aria-pressed'),'true');
    if (process.env.RSI_WEB_REPORT) await page.screenshot({path:join(process.env.RSI_WEB_REPORT,'session-preset-'+locale+'.png')});
    await choice.click();
    await page.waitForFunction(() => document.querySelector('.rsi-preset-trigger')?.textContent === 'Notebook');
    assert.deepEqual(await log('select-published-preset'),[{target:'sess_a',input:{preset_id:'notes',control_seq:5}}]);
    assert(await picker.evaluate(el => el === document.activeElement));
    await picker.click();
    await choice.click();
    assert.equal((await log('select-published-preset')).length,1);
    await page.evaluate(() => { window.__E2E__.presetCommit = Promise.withResolvers(); });
    await picker.click();
    await page.locator('[data-preset="standard"]').click();
    assert(await picker.isDisabled());
    await privateDraft();
    await page.evaluate(() => window.__E2E__.presetCommit.resolve());
    assert.equal(await picker.textContent(),locale === 'en' ? 'Default preset' : '默认预设');
    assert(await picker.isEnabled());
    await page.evaluate(() => window.__E2E__.controller.selectSession('sess_a'));
    await picker.waitFor();
    assert.equal((await log('select-published-preset'))[1].input.control_seq, 6);
    await page.evaluate(() => window.__E2E__.controller.hostOwner.setState(false));
    assert(await picker.isHidden());
    await page.evaluate(() => window.__E2E__.controller.hostOwner.setState(true));
    await picker.click();
    const detached = await choice.elementHandle();
    await page.evaluate(() => {
      const {slots} = window.__E2E__;
      slots.forGeneration('preset@1','setup').register({id:'choice',slot:'conversation.hero.agentPreset',order:0,
        render(host,ctx) { window.__binding = ctx; host.textContent = ctx.sessionId ?? 'private'; }});
    });
    const slot = page.locator('[data-slot="conversation.hero.agentPreset"]');
    assert.equal(await slot.textContent(),'sess_a');
    await detached.evaluate(el => el.click());
    assert.equal((await log('select-published-preset')).length,2);
    const retired = await page.evaluateHandle(() => window.__binding);
    await privateDraft();
    assert.equal(await retired.evaluate(ctx => ctx.isActionValid()), false);
    assert.equal(await slot.textContent(),'private');
    const before = (await log('preset-view')).length;
    const lastMount = await page.evaluateHandle(() => window.__binding);
    await page.evaluate(() => window.__E2E__.controller.selectSession('usage-fixture'));
    assert(await lastMount.evaluate(ctx => ctx === window.__binding && !ctx.isActionValid()),
      'The outgoing draft must not mount controls for the incoming history');
    await page.evaluate(() => window.__E2E__.controller.selectSession('sess_a'));
    assert.equal((await log('preset-view')).length,before,'A replaced picker needs no view');
    await page.evaluate(() => window.__E2E__.slots.discardGeneration('preset@1'));
    await picker.click();
    await page.evaluate(() => { window.__E2E__.presetCommit = Promise.withResolvers(); });
    await choice.click();
    await page.evaluate(() => window.__E2E__.presetCommit.reject(new Error('Preset changed elsewhere')));
    await page.waitForFunction(() => window.__E2E__.controller.store.getSnapshot().lastError === 'Preset changed elsewhere');
    assert.equal(await picker.textContent(),locale === 'en' ? 'Standard' : '标准模式');
    assert(await picker.isEnabled());
    await privateDraft();
    await page.evaluate(async () => {
      const f = window.__E2E__;
      f.sessionPresets.set('sess_a',{preset_id:'standard', revision:null});
      await f.controller.selectSession('sess_a');
    });
    assert(await picker.isHidden(), 'A locked Session never gets an edit action');
    await privateDraft();
    const prior = await log('preset-view');
    await page.evaluate(() => {
      window.__E2E__.controller.mux.queueFirst = true;
      return window.__E2E__.controller.submitPrompt('Pending first input');
    });
    const observe = await page.waitForFunction(() => [...window.__E2E__.streams.values()].find(s =>
      s.path.includes('/session/observe/') && s.req.target === window.__E2E__.controller.store.getSnapshot().activeSessionId));
    assert(await page.locator('.rsi-input-queue').isVisible());
    assert(await page.locator('.rsi-empty-state').isHidden());
    assert.deepEqual(await log('preset-view'),prior,'First send and queued input need no preset read');
    await observe.evaluate(({handlers, req}) => {
      const [{message_id}] = window.__E2E__.controller.store.getSnapshot().queue.items;
      handlers.onItem({target:req.target,body:{kind:'control',durable_control_seq:2,record:{type:'message_discarded',message_id}}});
    });
    assert(await page.locator('.rsi-empty-state').isVisible());
    assert.equal((await log('preset-view')).length,prior.length+1);
  } finally { await page.close(); }
}

async function checkWorkspaceMarks(context, origin, locale) {
  const page = await context.newPage();
  try {
    await page.goto(origin + '/workbench');
    await page.waitForFunction(() => Boolean(window.__E2E__));
    const button = page.locator('.rsi-workspace-chip');
    const prompt = page.locator('textarea[name="prompt"]');
    const label = locale === 'en' ? 'Build host' : '构建主机';
    const choose = locale === 'en' ? 'Choose workspace' : '选择工作区';
    assert(await button.isVisible(), 'An empty Session must offer a workspace choice');
    const marks = button.locator('[data-slot="conversation.hero.workspace.mark"]');
    assert.equal(await marks.count(), 0);
    const plainName = choose + ' · Repo A';
    assert.equal(await page.getByRole('button',{name:plainName, exact:true}).count(), 1);
    await prompt.fill('keep with session');
    await button.focus();
    await page.evaluate(label => {
      const {slots} = window.__E2E__;
      window.__marks = [];
      window.__registerMark = generation => slots.forGeneration(generation, 'machine').register({
        slot:'conversation.hero.workspace.mark', id:'host', order:0,
        render(host,ctx) {
          host.textContent = label;
          window.__marks.push(ctx);
        },
      });
      window.__registerMark('machine@1');
    }, label);
    assert.equal(await page.getByRole('button',{name:label+' '+plainName, exact:true}).count(), 1);
    assert.equal(await button.evaluate(el => el === document.activeElement), true);
    assert.deepEqual(await page.evaluate(() => window.__marks.map(ctx => ctx.sessionId)), ['sess_a']);
    if (process.env.RSI_WEB_REPORT) await button.screenshot({path:join(process.env.RSI_WEB_REPORT,'marked-workspace-'+locale+'.png')});
    await page.evaluate(() => window.__E2E__.slots.discardGeneration('machine@1'));
    assert.equal(await page.getByRole('button',{name:plainName, exact:true}).count(), 1);
    assert.equal(await page.evaluate(() => window.__marks[0].isActionValid()), false);
    assert.equal(await marks.count(), 0);
    assert.equal(await button.getAttribute('aria-labelledby'), null);
    await page.evaluate(() => window.__registerMark('machine@2'));
    await button.press('Enter');
    await page.keyboard.press('Escape');
    assert.equal(await button.evaluate(el => el === document.activeElement), true);
    await selectBlankWorkspace(page, '2'.repeat(64));
    assert.equal(await prompt.inputValue(), '');
    assert.equal(await button.getByText(label).count(), 0);
    assert.deepEqual(await page.evaluate(() => window.__marks.map(ctx => ctx.isActionValid())), [false,false]);
    await page.evaluate(() => window.__E2E__.controller.selectSession('sess_a'));
    assert.equal(await prompt.inputValue(), 'keep with session');
    assert.deepEqual(await page.evaluate(() => window.__marks.map(ctx => [ctx.sessionId,ctx.isActionValid()])),
      [['sess_a', false], ['sess_a', false], ['sess_a', true]]);
    const mark = marks.locator('span');
    await mark.evaluate(el => {el.textContent = el.textContent.repeat(40);});
    if (process.env.RSI_WEB_REPORT) await page.locator('.rsi-empty-state').screenshot({path:join(process.env.RSI_WEB_REPORT,'marked-workspace-narrow-'+locale+'.png')});
    const title = button.getByText('Repo A',{exact:true});
    assert(await title.evaluate(el => {
      const text = document.createRange();
      text.selectNodeContents(el);
      return text.getBoundingClientRect().width <= el.getBoundingClientRect().width;
    }));
    assert(await mark.evaluate(el => el.clientWidth < el.scrollWidth));
    assert(await button.evaluate(el => {
      const box = el.getBoundingClientRect();
      const transcript = el.closest('.rsi-transcript');
      return box.left >= 0 && box.right <= innerWidth && transcript.scrollWidth <= transcript.clientWidth;
    }));
    await page.setViewportSize({width:1440,height:900});
    const plugins = page.locator('[data-action="open-plugins"]');
    if (!await plugins.isVisible()) await page.locator('[data-action="toggle-navigation"]:visible').click();
    await plugins.click();
    assert.equal(await page.evaluate(() => window.__marks.at(-1).isActionValid()), false);
    await page.locator('[data-action="close-plugins"]').click();
    assert.equal(await page.evaluate(() => window.__marks.at(-1).isActionValid()), true);
    await page.evaluate(() => {
      window.__E2E__.controller.store.setState(s => ({...s,entries:[{id:'done',role:'user',text:'Done',turnId:'done'}]}));
    });
    assert.equal(await page.evaluate(() => window.__marks.at(-1).isActionValid()), false);
  } finally {
    await page.close();
  }
}

async function checkEmptySessionLayout(context, origin, locale) {
  const page = await context.newPage();
  try {
    await page.setViewportSize({width:1440,height:900});
    await page.goto(origin + '/workbench');
    await page.waitForFunction(() => Boolean(window.__E2E__));
    const hero = page.locator('.rsi-empty-state');
    const bar = page.locator('.rsi-composer');
    const heading = hero.locator('h2');
    const handles = page.locator('.rsi-width-handle:visible');
    const prompt = bar.locator('textarea[name="prompt"]');
    await prompt.fill('keep this draft');
    const original = await prompt.elementHandle();
    const show = phase => page.evaluate(phase => {
      window.__E2E__.controller.store.setState(s => ({
        ...s,
        historyLoaded:phase === 'loaded' || phase === 'message',
        activeSummary:{...s.activeSummary, draftKind:phase === 'draft' ? 'shared' : undefined},
        entries:phase === 'message' ? [{id:'q',role:'user',text:'First message',turnId:'t'}] : s.entries,
      }));
    },phase);
    if (process.env.RSI_WEB_REPORT) await page.locator('.rsi-conversation-body').screenshot({
      path:join(process.env.RSI_WEB_REPORT,'empty-session-'+locale+'.png'),
    });
    assert.equal(await heading.locator('small:visible').count(), 1, 'An empty Session uses the main heading');
    assert.equal(await handles.count(), 0);
    const strip = page.locator('.rsi-surface-strip');
    const card = await strip.boundingBox();
    const header = await hero.boundingBox();
    assert(card && Math.abs(header.y + header.height - card.y) < 16);
    assert(Math.abs(header.width - card.width) < 2);
    const dock = page.locator('[data-slot="conversation.composer.dock"]');
    assert.equal(await dock.locator('[data-composer-stat]').count(), 0);
    await strip.getByRole('button',{name:/Workspace A Card$/}).click();
    await strip.waitFor({state:'hidden'});
    await prompt.focus();
    const sheet = await hero.boundingBox();
    const composer = await bar.boundingBox();
    if (process.env.RSI_WEB_REPORT) await page.locator('.rsi-conversation-body').screenshot({
      path:join(process.env.RSI_WEB_REPORT,'empty-no-card-'+locale+'.png'),
    });
    assert(Math.abs(sheet.width-composer.width)<2 && Math.abs(sheet.y+sheet.height-composer.y)<16,
      'The empty Session row belongs directly above the composer');
    const frame = page.locator('[data-slot="conversation.hero.frame"]');
    assert.equal(await frame.locator(':scope > .rsi-conversation-body').count(), 1);
    await prompt.evaluate(el => el.setSelectionRange(3, 8, 'backward'));
    const checkSelection = () => prompt.evaluate((el,original) => [
      el === original && el === document.activeElement,el.selectionStart,el.selectionEnd,el.selectionDirection,
    ],original);
    const focused = [true,3,8,'backward'];
    await page.evaluate(() => {
      window.__frames = [];
      window.__E2E__.slots.forGeneration('frame@1','home').register({
        id:'background', slot:'conversation.hero.frame', order:0,
        render(host,ctx) {
          window.__frames.push(ctx);
          const inner = document.createElement('section');
          inner.style.display = 'contents';
          inner.dataset.hero = String(ctx.props.hero);
          host.append(inner);
          ctx.renderChildren(inner);
        },
      });
    });
    assert.equal(await frame.locator('[data-hero="true"] .rsi-empty-state').count(), 1);
    assert.deepEqual(await checkSelection(), focused);
    assert.deepEqual(await bar.boundingBox(), composer);
    const midpoint = (sheet.y + composer.y + composer.height) / 2;
    assert(Math.abs(midpoint - page.viewportSize().height / 2) < 32, 'Center the empty Session controls');
    await show('unknown');
    assert.equal(await hero.count(), 0, 'An unresolved history must not flash an empty conversation');
    await show('draft');
    assert(await heading.isVisible(), 'The draft summary is sufficient before history resolves');
    assert.deepEqual(await hero.boundingBox(), sheet);
    await show('loaded');
    assert.deepEqual(await hero.boundingBox(), sheet);
    await show('message');
    assert.equal(await hero.count(), 0);
    assert.equal(await handles.count(), 2);
    assert.equal(await dock.locator('[data-composer-stat]').count(), 3);
    assert.deepEqual(await checkSelection(), focused);
    assert.equal(await frame.locator('[data-hero="false"] .rsi-composer').count(), 1);
    assert.deepEqual(await page.evaluate(() => window.__frames.map(ctx => [ctx.sessionId,ctx.props.hero,ctx.isActionValid()])),
      [[null,true,false],[null,false,false],[null,true,false],[null,false,true]]);
    await page.evaluate(() => window.__E2E__.slots.discardGeneration('frame@1'));
    assert.equal(await frame.locator(':scope > .rsi-conversation-body').count(), 1);
    assert.equal(await page.evaluate(() => window.__frames.at(-1).isActionValid()), false);
    assert.deepEqual(await checkSelection(), focused);
    assert.equal(await prompt.inputValue(), 'keep this draft');
  } finally {
    await page.close();
  }
}

async function checkHeroOptions(context, origin, locale) {
  const page = await context.newPage();
  try {
    await page.goto(origin + '/workbench');
    await page.waitForFunction(() => Boolean(window.__E2E__));
    const row = page.locator('.rsi-blank-choices');
    const workspace = row.locator('.rsi-workspace-chip');
    const actions = row.locator('[data-slot="conversation.hero.options"]');
    const label = locale === 'en' ? 'Check setup' : '检查配置';
    const button = actions.getByRole('button',{name:label, exact:true});
    const before = await workspace.boundingBox();
    await page.evaluate(label => {
      const {slots} = window.__E2E__;
      window.__option = {mounts:[], clicks:[]};
      window.__offer = (generation, name) => slots.forGeneration(generation, 'setup').register({
        slot:'conversation.hero.options', id:generation.split('@')[0], order:0,
        render(host,ctx) {
          const control = document.createElement('button');
          control.type = 'button';
          control.className = 'rsi-btn-ghost';
          control.textContent = name;
          control.onclick = () => {
            if (ctx.isActionValid()) window.__option.clicks.push(ctx.sessionId);
          };
          window.__option.mounts.push(ctx);
          host.append(control);
        },
      });
      window.__offer('check@1', label);
    }, label);
    assert.equal(await button.count(), 1, 'The empty Session must display late options');
    const retired = await button.elementHandle();
    assert(await button.evaluate(el => {
      const box = el.getBoundingClientRect();
      const x = box.x + box.width / 2, y = box.y + box.height / 2;
      return [[0,-21],[0,21],[-21,0],[21,0]].every(([dx,dy]) => el.contains(document.elementFromPoint(x+dx,y+dy)));
    }), 'A Session option needs a touch target');
    await button.tap();
    await button.focus();
    assert.deepEqual(await page.evaluate(() => window.__option.clicks), ['sess_a']);
    await page.evaluate(() => window.__offer('peer@1', 'Peer'));
    assert(await button.evaluate((now, original) => now === original && now === document.activeElement, retired));
    await page.evaluate(() => window.__E2E__.slots.discardGeneration('peer@1'));
    assert(await button.evaluate(el => el === document.activeElement));
    assert(await actions.evaluate(el => {
      const box = el.getBoundingClientRect();
      const row = el.parentElement;
      return Math.abs(box.right - row.getBoundingClientRect().right) < 1 && row.scrollWidth <= row.clientWidth;
    }));
    if (process.env.RSI_WEB_REPORT) await row.screenshot({path:join(process.env.RSI_WEB_REPORT,'session-options-'+locale+'.png')});
    await page.evaluate(() => window.__E2E__.slots.discardGeneration('check@1'));
    assert(await workspace.evaluate(el => el === document.activeElement));
    assert.equal(await actions.isVisible(), false);
    assert.deepEqual(await workspace.boundingBox(), before);
    await retired.evaluate(el => el.click());
    assert.deepEqual(await page.evaluate(() => window.__option.clicks), ['sess_a']);
    await page.evaluate(label => window.__offer('check@2', label),label);
    await selectBlankWorkspace(page, '2'.repeat(64));
    assert.equal(await button.count(), 0);
    assert(await page.evaluate(() => window.__option.mounts.every(ctx => !ctx.isActionValid())));
    await page.evaluate(() => window.__E2E__.controller.selectSession('sess_a'));
    assert.equal(await button.count(), 1);
    await page.evaluate(() => window.__E2E__.controller.store.setState(s => ({
      ...s,entries:[{id:'done',role:'user',text:'Done',turnId:'done'}],
    })));
    assert(await page.evaluate(() => window.__option.mounts.every(ctx => !ctx.isActionValid())));
  } finally {
    await page.close();
  }
}

async function checkBrandSlots(context, origin, locale) {
  const page = await context.newPage();
  try {
    await page.setViewportSize({width:1440, height:900});
    await page.goto(origin + '/workbench');
    await page.waitForFunction(() => Boolean(window.__E2E__));
    const name = locale === 'en' ? 'Notebook' : '笔记本';
    await checkSettingsSections(page, name);
    const sidebar = page.locator('.rsi-pane-left');
    assert.equal(await sidebar.locator('[data-slot="sidebar.brand.name"]').innerText(), 'RSIversi');
    const bottom = page.locator('[data-slot="shell.bottom"]');
    await page.evaluate(() => {
      const broken = window.__E2E__.app.slots.forGeneration('bad-brand@1','broken');
      for (const slot of ['sidebar.settings','sidebar.brand.name','sidebar.brand.mark','conversation.hero.brand.mark',
        'shell.bottom','settings.header','settings.close']) {
        broken.register({id:slot, slot, order:-2, render(el) {
          el.textContent = 'partial';
          throw Error('broken contribution');
        }});
      }
    });
    assert.equal(await sidebar.locator('[data-action="open-settings"]').count(), 1);
    assert.equal(await sidebar.locator('[data-slot="sidebar.brand.name"]').innerText(), 'RSIversi');
    assert.equal(await bottom.evaluate(el => el.offsetHeight), 0);
    await page.evaluate(name => {
      const slots = window.__E2E__.app.slots;
      const registrar = slots.forGeneration('brand@1', 'notebook');
      const seen = new Map();
      window.__brandMounts = seen;
      registrar.register({id:'preferences', slot:'sidebar.settings', order:0, render(host, ctx) {
        if (!host.isConnected || ctx.sessionId !== null) throw Error('Settings launcher must mount in the visible root');
        const button = document.createElement('button');
        button.textContent = ctx.props.wide ? name : 'N';
        button.setAttribute('aria-label', name);
        host.append(button);
        seen.set('settings', ctx);
      }});
      registrar.register({id:'bottom', slot:'shell.bottom', order:0, render(host, ctx) {
        const button = document.createElement('button');
        button.textContent = name;
        host.append(button);
        seen.set('bottom', ctx);
      }});
      registrar.register({id:'editor', slot:'shell.overlay', order:0, render(host, ctx) {
        const input = document.createElement('input');
        input.hidden = true;
        input.value = 'initial';
        host.append(input);
        seen.set('overlay', ctx);
      }});
      registrar.register({id:'open-notebook', slot:'sidebar.footer.action', order:1, render(host, ctx) {
        if (ctx.sessionId !== null) throw Error('Footer actions belong to the root');
        const button = document.createElement('button');
        button.textContent = ctx.props.wide ? name : 'N';
        button.setAttribute('aria-label', name);
        host.append(button);
        seen.set('footer', ctx);
      }});
      for (const [slot, label, size] of [
        ['sidebar.brand.name', name, undefined], ['sidebar.brand.mark', 'N', 24],
        ['conversation.hero.brand.mark', 'N', 34],
      ]) {
        registrar.register({id:slot, slot, order:0, render(el, ctx) {
          if (ctx.sessionId !== null || ctx.props?.size !== size) throw Error('Incorrect root brand context');
          el.textContent = label;
          seen.set(slot, ctx);
        }});
      }
    }, name);
    assert.equal(await sidebar.locator('strong').innerText(), name);
    const launcher = sidebar.locator('[data-slot="sidebar.settings"]').getByRole('button', {name, exact:true});
    const wideLauncher = await launcher.elementHandle();
    assert.equal(await launcher.innerText(), name);
    assert.equal(await sidebar.locator('[data-action="open-settings"]').count(), 0);
    await launcher.focus();
    await page.evaluate(() => {
      const remove = window.__E2E__.app.slots.forGeneration('settings-peer@1','peer').register({
        id:'other', slot:'sidebar.settings', order:3, render(el) { el.textContent = 'unused'; },
      });
      remove();
    });
    assert(await wideLauncher.evaluate(el => el.isConnected && document.activeElement === el));
    await page.keyboard.press('Control+Comma');
    const settings = page.getByRole('dialog');
    await settings.waitFor();
    assert.equal(await page.getByRole('dialog', {name:locale === 'en' ? 'Settings' : '设置', exact:true}).count(), 1);
    const close = settings.getByRole('button', {name:locale === 'en' ? 'Close' : '关闭', exact:true});
    assert.equal(await close.innerText(), '');
    assert.equal(await close.locator('[data-icon="close"]').count(), 1);
    await close.press('Enter');
    await settings.waitFor({state:'hidden'});
    const bottomButton = await bottom.getByRole('button', {name, exact:true}).elementHandle();
    assert.deepEqual(await bottom.evaluate(el => {
      const bounds = el.getBoundingClientRect();
      return [bounds.width, bounds.bottom, bounds.height > 0, bounds.top === document.querySelector('main').getBoundingClientRect().bottom];
    }), [1440, 900, true, true]);
    const footer = sidebar.locator('[data-slot="sidebar.footer.action"]');
    const footerButton = footer.getByRole('button', {name, exact:true});
    await footerButton.focus();
    const wideFooterButton = await footerButton.elementHandle();
    const peer = await page.evaluate(() => {
      const remove = window.__E2E__.app.slots.forGeneration('notes-peer@1', 'notes-peer').register({
        id:'sync', slot:'sidebar.footer.action', order:0, render(host) { host.textContent = 'Sync'; },
      });
      const first = document.querySelector('[data-slot="sidebar.footer.action"]').firstElementChild.textContent;
      remove();
      return first;
    });
    assert.equal(peer, 'Sync');
    assert(await wideFooterButton.evaluate(el => el.isConnected && el === document.activeElement));
    const shadow = await page.evaluate(() => {
      const slot = 'sidebar.brand.name';
      const previous = window.__brandMounts.get(slot);
      const undo = window.__E2E__.app.slots.forGeneration('cover@1', 'cover').register({
        id:'cover', slot, order:-1, render(host) { host.textContent = 'Cover'; },
      });
      const title = document.querySelector('.rsi-brand-bar strong').textContent;
      undo();
      return {title, previousValid:previous.isActionValid()};
    });
    assert.deepEqual(shadow, {title:'Cover', previousValid:false});
    assert.equal(await sidebar.locator('strong').innerText(), name);
    assert.equal(await page.evaluate(() => window.__brandMounts.get('conversation.hero.brand.mark')?.sessionId), null);
    const mark = await sidebar.locator('[data-slot="sidebar.brand.mark"]').elementHandle();
    const overlayInput = await page.locator('[data-slot="shell.overlay"] input').elementHandle();
    await overlayInput.evaluate(el => { el.value = 'unsaved'; });
    await page.evaluate(() => window.__E2E__.controller.selectWorkspace(window.__E2E__.wsA, 'blank'));
    const hero = page.locator('[data-slot="conversation.hero.brand.mark"]');
    assert.equal(await hero.innerText(), 'N');
    const headline = page.locator('[data-slot="conversation.hero.headline"]');
    const plain = locale === "en" ? "New conversation" : "新对话";
    assert.equal(await headline.innerText(), plain);
    await page.evaluate(name => {
      window.__E2E__.app.slots.forGeneration("greeting@1","greeting").register({
        id:"title", slot:"conversation.hero.headline", order:0, render(host,ctx) {
          window.__headlineCtx = ctx;
          const inner = document.createElement("span");
          host.append(name + " · ", inner);
          ctx.renderChildren(inner);
        },
      });
    },name);
    assert.equal(await headline.innerText(), name+" · "+plain);
    assert.equal(await headline.locator("small").count(), 0);
    assert.equal(await headline.locator("..").locator("small").innerText(),locale === "en" ? "Preview":"预览版");
    assert.equal(await page.evaluate(() => window.__headlineCtx.sessionId),null);
    await page.evaluate(() => window.__E2E__.app.slots.discardGeneration("greeting@1"));
    assert.equal(await page.evaluate(() => window.__headlineCtx.isActionValid()),false);
    assert.equal(await headline.innerText(),plain);
    assert(await wideLauncher.evaluate(el => el.isConnected));
    assert(await wideFooterButton.evaluate(el => el.isConnected));
    assert(await page.evaluate(() => window.__brandMounts.get('sidebar.brand.mark').isActionValid()));
    if (process.env.RSI_WEB_REPORT) {
      await page.screenshot({path:join(process.env.RSI_WEB_REPORT, `brand-workbench-${locale}.png`)});
    }
    await sidebar.locator('[data-action="toggle-navigation"]').click();
    await page.mouse.move(500, 300);
    assert.equal(await footerButton.innerText(), 'N');
    assert.equal(await launcher.innerText(), 'N');
    assert(!await wideLauncher.evaluate(el => el.isConnected));
    assert.equal(await wideFooterButton.evaluate(el => el.isConnected), false);
    assert.equal(await page.evaluate(() => window.__brandMounts.get('footer').props.wide), false);
    assert(await mark.evaluate(el => el.isConnected && Boolean(el.closest('button'))));
    assert.equal(await page.evaluate(() => window.__brandMounts.get('sidebar.brand.name').isActionValid()), false);
    await page.setViewportSize({width:390, height:844});
    await sidebar.waitFor({state:'hidden'});
    assert(await bottomButton.evaluate(el => el.isConnected));
    assert.deepEqual(await page.evaluate(() => {
      const ctx = window.__brandMounts.get('bottom');
      return [ctx.sessionId, ctx.isActionValid()];
    }), [null, true]);
    assert.equal(await page.evaluate(() => window.__brandMounts.get('footer').isActionValid()), false);
    assert.equal(await page.evaluate(() => window.__brandMounts.get('settings').isActionValid()), false);
    assert.equal(await page.evaluate(() => window.__brandMounts.get('sidebar.brand.mark').isActionValid()), false);
    assert.deepEqual(await overlayInput.evaluate(el => [el.isConnected, el.value]), [true, 'unsaved']);
    assert.deepEqual(await page.evaluate(() => {
      const ctx = window.__brandMounts.get('overlay');
      return [ctx.sessionId, ctx.isActionValid()];
    }), [null, true]);
    await page.evaluate(() => window.__E2E__.app.slots.discardGeneration('brand@1'));
    assert.equal(await bottom.evaluate(el => el.offsetHeight), 0);
    assert.equal(await bottomButton.evaluate(el => el.isConnected), false);
    assert.equal(await page.evaluate(() => window.__brandMounts.get('bottom').isActionValid()), false);
    assert.equal(await overlayInput.evaluate(el => el.isConnected), false);
    assert.equal(await page.evaluate(() => window.__brandMounts.get('overlay').isActionValid()), false);
    assert.equal(await hero.locator('img').getAttribute('src'), '/logo.svg');
    assert.equal(await page.evaluate(() => window.__brandMounts.get('conversation.hero.brand.mark').isActionValid()), false);
    await page.locator('main:visible [data-action="toggle-navigation"]').click();
    const fallback = sidebar.locator('[data-action="footer-menu"]');
    await openSidebarSettings(page);
    await settings.waitFor();
    await page.keyboard.press('Escape');
    assert(await fallback.evaluate(el => el === document.activeElement));
  } finally { await page.close(); }
}

async function checkRemoteRecovery(page, dialog) {
  const remote = dialog.locator('.rsi-remote');
  const remoteForm = await remote.locator('form').elementHandle();
  const refresh = remote.getByRole('button',{name:/^(Refresh|刷新)$/});
  const publish = () => page.evaluate(() => {
    const observer = [...window.__E2E__.streams.values()].find(s => s.path.includes('/browser-pairing/'));
    observer.handlers.onItem({listeners:[{id:1,origin:"https://example.test",invitation:null}],devices:[]});
  });
  await publish();
  assert.equal(await refresh.count(), 0, 'a live device list needs no resubscribe control');
  const input = remote.locator('form input');
  await input.fill('New device');
  await input.press('Enter');
  await refresh.waitFor();
  assert(await refresh.evaluate(el => document.activeElement === el));
  await refresh.press('Enter');
  await publish();
  assert.equal(await refresh.count(), 0);
  assert.equal(await input.inputValue(), 'New device');
  await input.focus();
  await page.evaluate(() => {
    const { streams } = window.__E2E__;
    const [key, stream] = [...streams].find(([,s]) => s.path.includes('/browser-pairing/'));
    streams.delete(key);
    stream.handlers.onEnd();
  });
  assert(!await input.isVisible());
  assert(await refresh.evaluate(el => el === document.activeElement && el.getBoundingClientRect().height >= 44));
  const resubscribe = await refresh.elementHandle();
  await refresh.press('Enter');
  await publish();
  assert(await input.isVisible());
  assert(await remote.evaluate(el => el.contains(document.activeElement)));
  return { resubscribe, remoteForm };
}

async function checkSettingsSections(page, name) {
  const zoomConsumed = await page.evaluate(() => {
    const primary = /Mac|iPhone|iPad|iPod/i.test(navigator.platform) ? "metaKey" : "ctrlKey";
    const input = document.activeElement;
    return ["Equal", "Minus"].some(code => !input.dispatchEvent(new KeyboardEvent("keydown", {
      code, [primary]:true, bubbles:true, cancelable:true,
    })));
  });
  assert.equal(zoomConsumed, false, "the browser keeps its own zoom keys");
  const opener = page.locator('button[data-action="footer-menu"]');
  await openSidebarSettings(page);
  const dialog = page.getByRole('dialog');
  const general = dialog.getByRole('tab').first();
  const close = dialog.locator('[data-action="close-settings"]');
  assert(await general.evaluate(el => el === document.activeElement), 'opening Settings focuses its selected tab');
  const retiredTab = await dialog.locator('[data-settings-tab="remote"]').elementHandle();
  const retiredClose = await close.elementHandle();
  await retiredTab.click();
  const { resubscribe, remoteForm } = await checkRemoteRecovery(page, dialog);
  await page.keyboard.press("Escape");
  await openSidebarSettings(page);
  assert.deepEqual(await page.evaluate(([tab, dismiss, refresh, form]) => {
    const {streams, rpcLog} = window.__E2E__;
    const count = () => [...streams.values()].filter(s => s.path.includes('/browser-pairing/')).length;
    const closed = count();
    refresh.click();
    form.dispatchEvent(new Event('submit', {bubbles:true, cancelable:true}));
    const resumed = count();
    const invited = rpcLog.filter(c => c.path.includes('/browser-pairing/invite/')).length;
    tab.click();
    const selected = document.querySelector('.rsi-settings-tabs [aria-selected=true]')?.dataset.settingsTab;
    dismiss.click();
    return {closed, resumed, invited, selected, open:!!document.querySelector('dialog.rsi-modal[open]')};
  }, [retiredTab, retiredClose, resubscribe, remoteForm]), {
    closed:0, resumed:0, invited:1, selected:"general", open:true,
  });
  for (const handle of [retiredTab, retiredClose, resubscribe, remoteForm]) await handle.dispose();
  const priorView = await dialog.locator('#rsi-setting-display-transcript_view').elementHandle();
  const priorLink = await dialog.locator('[data-slot="settings.navigation.action"] button').elementHandle();
  await page.keyboard.press('ArrowDown');
  assert(await dialog.getByRole('tab').nth(1).evaluate(el => el === document.activeElement && el.ariaSelected === 'true'));
  await page.keyboard.press('Home');
  const documentAction = dialog.getByRole("button", {name: name === "Notebook" ? "Open configuration file" : "打开配置文件"});
  const originalDocument = await documentAction.elementHandle();
  await documentAction.press("Enter");
  await documentAction.press("Space");
  assert.equal(await documentAction.getAttribute("aria-disabled"), "true");
  assert(await documentAction.evaluate(el => document.activeElement === el));
  await page.evaluate(() => window.__E2E__.finishDocument(false));
  const documentStatus = dialog.getByRole("status").filter({hasText:/Host desktop|主机桌面/});
  await documentStatus.waitFor({state:"visible"});
  assert.deepEqual(await page.evaluate(() => window.__E2E__.rpcLog.filter(c =>
    c.path.endsWith('/directory-picker/open-settings/1/mutation')).map(c => c.req)), [null]);
  await documentAction.click();
  await page.evaluate(() => window.__E2E__.finishDocument(true));
  await documentStatus.waitFor({state:"hidden"});
  assert.equal(await page.evaluate(() => window.__E2E__.rpcLog.filter(c =>
    c.path.endsWith('/directory-picker/settings-document/1/read')).length), 1);
  const presetTab = dialog.getByRole('tab', {name:name === 'Notebook' ? 'Agent presets' : 'Agent 预设', exact:true});
  await page.evaluate(() => {
    window.__E2E__.notesDescription = 'Notes in ' + 'q'.repeat(1500) + '/last';
  });
  await presetTab.click();
  const cards = dialog.locator('.rsi-preset-roster li');
  assert.equal(await cards.count(), 3);
  const custom = cards.nth(1);
  const choice = custom.getByRole('radio', {name:'Notebook', exact:true});
  assert.equal(await choice.count(), 1);
  const noteInfo = custom.locator('.rsi-preset-description');
  const clipped = () => noteInfo.evaluate(text => text.scrollHeight > text.clientHeight);
  assert(await clipped());
  assert(await choice.evaluate(control => {
    const detail = control.getAttribute('aria-describedby').split(' ').map(id => document.getElementById(id)?.textContent);
    return detail.includes('notes') && detail.includes(window.__E2E__.notesDescription);
  }));
  await choice.hover();
  assert((await choice.getAttribute('title')).endsWith('/last'));
  await cards.last().getByRole('button').focus();
  await page.keyboard.press('Shift+Tab');
  assert(await custom.getByRole('button').evaluate(el => el === document.activeElement));
  assert(!await clipped());
  const group = dialog.getByRole('group', {name:/Default preset for new conversations|新会话的默认预设/});
  const standard = group.getByRole('radio', {name:/Standard|标准模式/});
  assert(await standard.isChecked());
  assert(await cards.last().getByRole('radio').isDisabled());
  assert.equal(await group.locator('h4').count(), 2);
  assert.equal(await page.evaluate(() => window.__E2E__.rpcLog.filter(c =>
    c.path.includes('settings/read/') && c.req.namespace === 'rsi.agent-presets').length), 0);
  const calls = () => page.evaluate(() => window.__E2E__.rpcLog.filter(c =>
    c.path.includes('agent-presets/') || c.req?.namespace === 'rsi.agent-presets').length);
  const beforeGuide = await calls();
  const guide = page.locator('.rsi-preset-guide[open]');
  const how = cards.first().getByRole('button', {name:/How to use|如何使用/});
  await how.press('Enter');
  await guide.waitFor();
  assert(await guide.getByRole('tabpanel').locator('blockquote').isVisible());
  await page.keyboard.press('ArrowLeft');
  assert.match(await guide.getByRole('tab', {selected:true}).innerText(), /Mode details|模式说明/);
  const helpPanel = guide.getByRole('tabpanel');
  await page.keyboard.press('Tab');
  assert(await helpPanel.evaluate(el => el === document.activeElement));
  await page.keyboard.press('Tab');
  assert(await guide.locator('header button').evaluate(el => el === document.activeElement));
  await page.keyboard.press('Shift+Tab');
  assert(await helpPanel.evaluate(el => el === document.activeElement));
  await page.keyboard.press('Escape');
  await guide.waitFor({state:'detached'});
  assert(await how.evaluate(el => el === document.activeElement));
  assert.equal(await calls(), beforeGuide);
  assert(await standard.isChecked());
  await page.evaluate(() => { delete window.__E2E__.notesDescription; });
  const delayDefault = () => page.evaluate(() => { window.__E2E__.defaultWrite = Promise.withResolvers(); });
  const completeDefault = conflict => page.evaluate(conflict => {
    window.__E2E__.defaultWrite.resolve(conflict);
    delete window.__E2E__.defaultWrite;
  }, conflict);
  await delayDefault();
  await standard.press('ArrowDown');
  const notes = group.getByRole('radio', {name:/Notebook/});
  assert(await notes.isChecked());
  assert(await notes.evaluate(radio => radio === document.activeElement), "saving displaced the chosen radio");
  assert(await standard.isDisabled());
  assert(await how.isEnabled());
  await how.press("Enter");
  await guide.waitFor();
  await completeDefault(false);
  await guide.getByRole("tab", {selected:true}).waitFor();
  await page.keyboard.press("Escape");
  await guide.waitFor({state:"detached"});
  assert(await how.evaluate(el => el === document.activeElement));
  assert(!await standard.isChecked());
  assert(await standard.isEnabled());
  assert(await cards.last().getByRole('radio').isDisabled());
  assert.deepEqual(await page.evaluate(() => window.__E2E__.rpcLog.findLast(c =>
    c.path.includes('settings/set_fields/2') && c.req.namespace === 'rsi.agent-presets').req),
    {namespace:'rsi.agent-presets', expected:{scope_id:'a'.repeat(32), revision:1}, fields:{default:'notes'}});
  assert.match(await cards.last().innerText(), /Invalid preset source/);
  const reader = page.locator('.rsi-preset-document[open]');
  const broken = cards.last().getByRole('button');
  const defaultWrites = () => page.evaluate(() => window.__E2E__.rpcLog.filter(c =>
    c.path.includes('settings/set_fields/2') && c.req.namespace === 'rsi.agent-presets').length);
  const written = await defaultWrites();
  const retired = await Promise.all([standard, broken, how].map(item => item.elementHandle()));
  await delayDefault();
  await notes.press('ArrowUp');
  assert(await standard.isChecked());
  assert(await broken.isEnabled());
  await broken.click();
  assert.equal(await reader.locator('pre').textContent(), 'invalid = [<b>');
  await completeDefault(true);
  await group.locator('input[value="notes"]:checked').waitFor({state:'attached'});
  assert(await reader.isVisible());
  assert.equal(await defaultWrites(), written + 1);
  assert.match(await dialog.locator('[role="status"]').filter({hasText:/another window|其他窗口/}).innerText(), /another window|其他窗口/);
  assert.equal(await reader.locator('b').count(), 0);
  await page.keyboard.press('Escape');
  await page.locator('.rsi-preset-document').waitFor({state:'detached'});
  assert(await broken.evaluate(el => el === document.activeElement));
  const beforeRetired = await calls();
  const stale = await page.evaluate(([radio, view, help]) => {
    radio.dispatchEvent(new Event('change', {bubbles:true}));
    view.click();
    help.click();
    return {
      detached:[radio, view, help].every(el => !el.isConnected),
      editor:!!document.querySelector('.rsi-preset-document[open]'),
      guide:!!document.querySelector('.rsi-preset-guide[open]'),
    };
  }, retired);
  for (const handle of retired) await handle.dispose();
  assert.deepEqual({...stale, calls:(await calls()) - beforeRetired},
    {detached:true, editor:false, guide:false, calls:0});
  const inspect = cards.nth(1).getByRole('button');
  await inspect.press('Enter');
  assert(await page.getByRole('dialog', {name:'Notebook · TOML',exact:true}).isVisible());
  assert.equal(await reader.locator('pre').textContent(), '# notebook <b>literal text</b>');
  assert.equal(await reader.locator('pre b').count(), 0);
  assert(await reader.getByRole('region', {name:'Notebook · TOML'}).isVisible());
  const copySource = reader.getByRole('button', {name:/Make a copy|创建副本/});
  const beforeCopy = page.viewportSize();
  await page.setViewportSize({width:280, height:480});
  await copySource.click();
  const copyId = reader.getByRole('textbox');
  assert(await copyId.evaluate(input => {
    const bounds = input.getBoundingClientRect();
    const hint = input.form.querySelector('small').getBoundingClientRect();
    const submit = input.form.querySelector('button').getBoundingClientRect();
    return document.activeElement === input && input.scrollWidth <= input.clientWidth &&
      bounds.height >= 44 && hint.top >= bounds.bottom && submit.top >= hint.bottom;
  }), 'Copy ID and hint must fit above the submit button');
  await page.setViewportSize({width:320, height:267});
  const submitCopy = reader.locator('form button');
  assert(await submitCopy.evaluate(button => {
    const rect = button.getBoundingClientRect();
    const dialog = button.closest('dialog').getBoundingClientRect();
    return rect.top >= dialog.top && rect.bottom <= dialog.bottom;
  }), 'Keep the submit action visible with the keyboard open');
  await copyId.press('Shift+Tab');
  assert(await reader.locator('pre').evaluate(el => {
    const css = getComputedStyle(el);
    const line = el.getBoundingClientRect().top + parseFloat(css.paddingTop) + parseFloat(css.borderTopWidth);
    const height = parseFloat(css.lineHeight);
    const clip = el.parentElement.getBoundingClientRect();
    return document.activeElement === el && line >= 0 && line + height <= Math.min(clip.bottom, innerHeight);
  }), 'A focused source must show at least one line on short screens');
  await page.keyboard.press('Tab');
  await page.keyboard.press('Tab');
  assert(await submitCopy.evaluate(button => document.activeElement === button));
  await page.setViewportSize(beforeCopy);
  await page.keyboard.press('Escape');
  assert(await inspect.evaluate(el => el === document.activeElement));
  const formReads = () => page.evaluate(() => window.__E2E__.rpcLog.filter(c =>
    c.path.includes("agent-presets/form/")).length);
  await page.evaluate(() => { window.__E2E__.presetAuthoring = "crlf"; });
  await inspect.click();
  const savePreset = reader.getByRole('button', {name:/Save changes|保存更改/});
  const toggle = reader.getByRole('checkbox', {name:/todo/});
  assert(await toggle.isChecked());
  assert(await savePreset.isDisabled());
  assert.equal(await savePreset.evaluate(el => getComputedStyle(el).cursor), 'default');
  const tomlMode = reader.getByRole('button', {name:'TOML'});
  const visualMode = reader.locator('.rsi-preset-modes button').first();
  const sourceEditor = reader.locator('textarea');
  await tomlMode.click();
  const original = 'enabled = true\n# example\n';
  assert.equal(await sourceEditor.inputValue(),original);
  await sourceEditor.fill(original.replace('example','changed'));
  assert(await savePreset.isEnabled());
  await sourceEditor.fill(original);
  assert(await savePreset.isDisabled());
  await visualMode.click();
  assert(await toggle.isChecked());
  assert.equal(await formReads(),0);
  await toggle.press('Space');
  await tomlMode.click();
  assert.equal(await formReads(),1);
  await sourceEditor.fill(original);
  assert(await savePreset.isDisabled());
  await visualMode.click();
  assert(await toggle.isChecked());
  assert.equal(await formReads(),1);
  await page.keyboard.press('Escape');
  await reader.waitFor({state:'detached'});
  assert(await inspect.evaluate(el => el === document.activeElement));
  await page.evaluate(() => { window.__E2E__.presetAuthoring = "conflict"; });
  await inspect.click();
  await toggle.press('Space');
  await reader.getByRole('button', {name:'TOML'}).click();
  assert.equal(await reader.locator('textarea').inputValue(), 'enabled = false');
  await page.keyboard.press('Escape');
  const discard = reader.getByRole('button', {name:/Discard changes|放弃更改/});
  const cancelledDiscard = await discard.elementHandle();
  await reader.getByRole('button', {name:/Cancel|取消/}).click();
  await cancelledDiscard.evaluate(button => button.click());
  assert.equal(await reader.count(), 1, 'a cancelled confirmation cannot discard the active draft');
  assert.equal(await reader.locator('textarea').inputValue(), 'enabled = false');
  await page.evaluate(() => { window.__E2E__.presetWrite = Promise.withResolvers(); });
  const replacedSave = await savePreset.elementHandle();
  await savePreset.click();
  await page.keyboard.press('Escape');
  const confirm = reader.locator('.rsi-preset-prompt');
  assert.match(await confirm.innerText(), /may still take effect|仍可能生效/);
  await page.keyboard.press('Escape');
  assert(await reader.locator('.rsi-preset-body').evaluate(el => el.inert));
  await page.evaluate(() => {
    window.__E2E__.presetWrite.resolve();
    delete window.__E2E__.presetWrite;
  });
  const reload = reader.getByRole('button', {name:/Reload source|重新加载源文件/});
  await reload.waitFor();
  await replacedSave.evaluate(button => button.click());
  assert.match(await reader.getByRole('status').innerText(), /source has changed|源文件已更改/);
  assert.equal(await reader.locator('textarea').inputValue(), 'enabled = false');
  await reader.locator('.rsi-preset-modes button').first().click();
  assert.match(await reader.getByRole('status').innerText(), /source has changed|源文件已更改/);
  const writes = () => page.evaluate(() => window.__E2E__.rpcLog
    .filter(c => c.path.includes('agent-presets/put/1')).map(c => c.req));
  assert.deepEqual(await writes(), [{action:"edit",id:"notes",expected:"opened",draft:{content:"enabled = false"}}]);
  await reload.click();
  await reader.getByRole('button', {name:/Discard changes|放弃更改/}).click();
  assert(await toggle.isChecked());
  await page.evaluate(() => { window.__E2E__.presetAuthoring = "mismatch"; });
  await toggle.uncheck();
  await savePreset.click();
  await reload.waitFor();
  assert.match(await reader.getByRole('status').innerText(), /could not be confirmed|无法确认/);
  assert.deepEqual((await writes()).at(-1).draft, {content:"enabled = true",changes:{todo:false}});
  await page.keyboard.press('Escape');
  await reader.getByRole('button', {name:/Discard changes|放弃更改/}).click();
  assert.equal((await writes()).length, 2);
  assert(await inspect.evaluate(el => el === document.activeElement));
  await delayDefault();
  await notes.press('ArrowUp');
  const catalogs = () => page.evaluate(() => window.__E2E__.rpcLog.filter(c =>
    c.path.includes("agent-presets/list/")).length);
  const beforeEdit = await catalogs();
  await page.evaluate(() => { window.__E2E__.presetAuthoring = "edit"; });
  await inspect.click();
  await toggle.uncheck();
  await savePreset.click();
  await reader.waitFor({state:"detached"});
  assert.equal(await catalogs(), beforeEdit);
  await completeDefault(false);
  await page.waitForFunction(count => window.__E2E__.rpcLog.filter(c =>
    c.path.includes("agent-presets/list/")).length > count, beforeEdit);
  assert.equal(await catalogs(),beforeEdit + 1);
  assert(await standard.isChecked());
  assert(await notes.isEnabled());
  await page.evaluate(() => { delete window.__E2E__.presetAuthoring; });
  await page.evaluate(() => { window.__E2E__.presetRead = Promise.withResolvers(); });
  await inspect.click();
  await reader.waitFor();
  await page.evaluate(() => { window.__E2E__.controller.setup.store.setState(s => ({...s, allowed:false})); });
  assert.equal(await presetTab.count(), 0);
  assert.equal(await general.getAttribute('aria-selected'), 'true');
  assert(await page.locator('#rsi-theme-dark').isDisabled());
  assert(await page.locator('#rsi-setting-lang').isDisabled());
  assert.equal(await page.locator('#rsi-setting-fontSize').isEditable(), false);
  await page.evaluate(() => {
    window.__E2E__.presetRead.resolve();
    window.__E2E__.controller.setup.store.setState(s => ({...s, allowed:true}));
  });
  assert.equal(await reader.count(), 0);
  const previous = await page.evaluate(() => {
    window.__E2E__.themeWrite = Promise.withResolvers();
    return window.__E2E__.controller.preferences.store.getSnapshot().appearance.theme;
  });
  const theme = previous === 'dark' ? 'light' : 'dark';
  await dialog.locator('.rsi-theme-choices label:has(#rsi-theme-'+theme+')').click();
  await page.keyboard.press('Escape');
  await openSidebarSettings(page);
  assert.equal(await page.locator('html').getAttribute('data-theme'), theme);
  assert(await dialog.locator('#rsi-theme-'+theme).isChecked());
  assert.equal(await dialog.locator('#rsi-setting-display-default_permission').inputValue(), 'workspace-write');
  if (process.env.RSI_WEB_REPORT) await dialog.screenshot({
    path:join(process.env.RSI_WEB_REPORT,'theme-pending-'+await page.locator('html').getAttribute('lang')+'.png'),
  });
  const language = dialog.locator('#rsi-setting-lang');
  const displayed = await page.locator('html').getAttribute('lang');
  const other = displayed === 'en' ? 'zh-CN' : 'en';
  assert.equal(await language.inputValue(), '');
  await language.selectOption(other);
  assert.equal(await page.locator('html').getAttribute('lang'), other);
  await page.keyboard.press('Escape');
  await openSidebarSettings(page);
  assert.equal(await language.inputValue(), other);
  assert(await dialog.locator('#rsi-theme-'+theme).isChecked());
  await language.selectOption(displayed);
  assert.equal(await page.locator('html').getAttribute('lang'), displayed);
  await page.evaluate(async previous => {
    window.__E2E__.themeWrite.resolve();
    delete window.__E2E__.themeWrite;
    await window.__E2E__.controller.preferences.setTheme(previous);
  }, previous);
  assert(await dialog.locator('#rsi-theme-'+previous).isChecked());
  const fonts = dialog.locator('.rsi-font-toggle');
  assert.equal(await page.evaluate(() => window.__E2E__.controller.preferences.store.getSnapshot().locale), displayed);
  assert.equal(await language.inputValue(), displayed);
  assert.equal(await page.evaluate(() => localStorage.getItem('rsi.web.locale')), null);
  await fonts.press('Enter');
  await page.keyboard.press('Tab');
  const family = dialog.locator('#rsi-setting-textFontFamily');
  assert(await family.evaluate(input => {
    const field = input.getBoundingClientRect();
    const panel = input.closest('[role="tabpanel"]').getBoundingClientRect();
    return document.activeElement === input && field.top >= panel.top && field.bottom + 2 <= panel.bottom;
  }), 'Settings scrolls the focused font field and its ring into view');
  await family.fill('Language change draft');
  await family.evaluate(el => { window.__editingFamily = el; el.setSelectionRange(3, 9); });
  await page.evaluate(other => window.__E2E__.controller.preferences.saveLocale(other), displayed === 'en' ? 'zh-CN' : 'en');
  assert.deepEqual(await page.evaluate(() => {
    const input = document.activeElement;
    return [input === window.__editingFamily, input?.value, input?.selectionStart, input?.selectionEnd];
  }), [true, 'Language change draft', 3, 9]);
  assert.equal(await dialog.locator('label[for="rsi-setting-lang"]').textContent(), displayed === 'en' ? '语言' : 'Language');
  await page.evaluate(tag => window.__E2E__.controller.preferences.saveLocale(tag), displayed);
  await family.fill('');
  const saveFamily = value => page.evaluate(v => window.__E2E__.controller.preferences.save('appearance','text_font_family',v), value);
  await family.focus();
  await saveFamily('serif');
  assert.equal(await family.inputValue(), 'serif');
  await family.fill('monospace');
  await saveFamily('sans-serif');
  assert.equal(await family.inputValue(), 'monospace');
  await family.press('Tab');
  await page.waitForFunction(() => window.__E2E__.controller.preferences.store.getSnapshot().appearance.text_font_family === 'monospace');
  await saveFamily('');
  await fonts.click();
  const actionName = name === 'Notebook' ? 'Open notebook' : '打开笔记本';
  await page.evaluate(label => {
    const registrar = window.__E2E__.app.slots.forGeneration('notebook-header@1', 'notebook');
    const state = window.__headerAction = {clicks:0, releases:0};
    registrar.register({slot:'settings.action', id:'open', order:10, render(host, ctx) {
      const action = host.appendChild(document.createElement('button'));
      action.textContent = label;
      action.onclick = () => { if (ctx.isActionValid()) state.clicks++; };
      state.context = ctx;
      return () => { state.releases++; };
    }});
  }, actionName);
  const headerAction = dialog.getByRole('button', {name:actionName, exact:true});
  assert.equal(await headerAction.count(), 1, 'a registered header action is available while Settings is open');
  const originalAction = await headerAction.elementHandle();
  await dialog.getByRole('tab').nth(1).click();
  await general.click();
  assert(await originalAction.evaluate(el => el.isConnected));
  await close.press('Shift+Tab');
  assert(await headerAction.evaluate(el => el === document.activeElement));
  await headerAction.press('Enter');
  await headerAction.press('Shift+Tab');
  assert(await documentAction.evaluate(el => el === document.activeElement));
  await page.keyboard.press('Shift+Tab');
  assert(await dialog.evaluate(el => el.contains(document.activeElement) && !el.querySelector('.rsi-modal-header').contains(document.activeElement)));
  await page.keyboard.press('Tab');
  assert(await documentAction.evaluate(el => el === document.activeElement));
  await page.keyboard.press('Tab');
  assert(await headerAction.evaluate(el => el === document.activeElement));
  await page.evaluate(() => window.__E2E__.app.slots.discardGeneration('notebook-header@1'));
  assert(await close.evaluate(el => el === document.activeElement));
  assert.deepEqual(await page.evaluate(() => {
    const state = window.__headerAction;
    return [state.clicks, state.releases, state.context.sessionId, state.context.isActionValid()];
  }), [1, 1, null, false]);
  await originalAction.dispose();
  const viewport = page.viewportSize();
  for (const [width, rows] of [[320, 3], [350, 3], [390, 3], [640, 1]]) {
    await page.setViewportSize({width, height:viewport.height});
    assert(await documentAction.evaluate(button => {
      const rect = button.getBoundingClientRect();
      const close = button.closest("dialog").querySelector('[data-action="close-settings"]').getBoundingClientRect();
      return rect.height >= 44 && close.width >= 44 && close.height >= 44 && rect.right < close.left && close.right <= innerWidth;
    }), "compact Settings keeps the configuration and close actions separate");
    const navigation = dialog.locator('.rsi-settings-navigation');
    const spacing = await navigation.evaluate(nav => {
      const buttons = [...nav.querySelectorAll('button')];
      const edges = buttons.map(button => button.getBoundingClientRect());
      const gaps = edges.slice(1).map(({left, top, height}, i) => {
        const right = edges[i].right;
        const x = (left + right) / 2;
        const inside = x >= 0 && x < innerWidth;
        return {
          pixels: Math.round(left * devicePixelRatio) - Math.round(right * devicePixelRatio),
          hit: inside && Boolean(document.elementFromPoint(x, top + height / 2)?.closest('button')),
        };
      });
      const selectedEdge = edges[buttons.findIndex(b => b.getAttribute('aria-selected') === 'true')];
      return {gaps, scale:devicePixelRatio, selectedVisible:!selectedEdge || (selectedEdge.left >= 0 && selectedEdge.right <= innerWidth),
        css:[nav, nav.querySelector('.rsi-settings-tabs')].map(el => getComputedStyle(el).columnGap)};
    });
    assert(spacing.selectedVisible, `selected Settings tab visible at ${width}px`);
    assert.deepEqual(spacing.css, ['4px','4px']);
    assert(spacing.gaps.length >= 2 && spacing.gaps.every(gap => !gap.hit && gap.pixels >= 4 * spacing.scale),
      'Settings hit targets at ' + width + 'px ' + JSON.stringify(spacing));
    const positions = await dialog.locator('.rsi-theme-choices label').evaluateAll(labels =>
      labels.map(el => el.getBoundingClientRect().top));
    assert.equal(positions.length, 3);
    assert.equal(new Set(positions).size, rows, `appearance rows at ${width}px`);
    const stacked = await dialog.locator('#rsi-setting-display-default_permission, #rsi-setting-busy_submit')
      .evaluateAll(selects => selects.map(select => {
        const text = select.closest('.rsi-field').firstElementChild;
        return text.getBoundingClientRect().bottom <= select.getBoundingClientRect().top;
      }));
    assert.deepEqual(stacked, [width <= 350, width === 320], `preference layout at ${width}px`);
  }
  const plugins = dialog.locator('[data-slot="settings.navigation.action"] button');
  await general.press('Tab');
  assert(await plugins.evaluate(button => button === document.activeElement));
  await page.setViewportSize({width:280, height:viewport.height});
  await page.waitForFunction(() => {
    const active = document.activeElement;
    if (!active.closest('[data-slot="settings.navigation.action"]')) return false;
    const rect = active.getBoundingClientRect();
    return rect.left >= 0 && rect.right <= innerWidth;
  });
  await plugins.press('Shift+Tab');
  await general.press('Tab');
  assert(await plugins.evaluate(button => {
    const rect = button.getBoundingClientRect();
    return button === document.activeElement && rect.left >= 0 && rect.right <= innerWidth;
  }), "the focused navigation action must be fully visible");
  await plugins.press('Shift+Tab');
  assert(await general.evaluate(tab => tab === document.activeElement && tab.getBoundingClientRect().left >= 0));
  await page.setViewportSize(viewport);
  const interaction = dialog.locator('[data-slot="settings.general.group.interaction.item"]');
  const editShortcuts = interaction.getByRole('button', {
    name:name === 'Notebook' ? 'Edit shortcuts' : '编辑快捷键', exact:true,
  });
  assert.equal(await editShortcuts.count(), 1);
  const description = await editShortcuts.getAttribute('aria-describedby');
  assert.equal(await interaction.locator('#' + description).textContent(),
    name === 'Notebook' ? 'View and edit available shortcuts and input actions' : '查看和编辑当前可用的快捷键和输入操作');
  await editShortcuts.focus();
  await editShortcuts.press('Enter');
  const reference = page.locator('dialog.rsi-shortcuts[open]');
  await reference.getByRole('searchbox').fill('unmatched');
  await page.keyboard.press('Escape');
  assert(await reference.isHidden());
  assert(await editShortcuts.evaluate(el => el === document.activeElement));
  await page.evaluate(() => window.__E2E__.controller.hostOwner.setState(false));
  const optionalGroups = ['notifications','data','updates'];
  const names = name === 'Notebook'
    ? ['Notifications','Data management','Version and updates']
    : ['通知','数据管理','版本与更新'];
  const visibleGroups = () => dialog.getByRole('region').evaluateAll(regions =>
    regions.map(region => region.querySelector('h4')?.textContent).filter(label => label));
  const originalGroups = await visibleGroups();
  assert.ok(originalGroups.includes(name === 'Notebook' ? 'Chat experience' : '会话偏好'),
    'Chat experience group is populated by default');
  assert.deepEqual(originalGroups.filter(label => names.includes(label)), []);
  await page.evaluate(groups => {
    window.__settingsRows = new Map();
    const plugin = window.__E2E__.app.slots.forGeneration('targeted@1','targeted');
    for (const id of groups) plugin.register({slot:'settings.general.group.' + id + '.item', id, order:10,
      render(host) { window.__settingsRows.set(id,host); }});
  }, optionalGroups);
  assert.deepEqual(await visibleGroups(), originalGroups, 'empty plugin rows must keep their groups hidden');
  await page.evaluate(() => {
    for (const [id,host] of window.__settingsRows) host.textContent = id;
  });
  assert.deepEqual((await visibleGroups()).filter(label => names.includes(label)), names);
  for (const [i,id] of optionalGroups.entries()) {
    assert(await dialog.getByRole('region', {name:names[i],exact:true}).getByText(id, {exact:true}).isVisible());
  }
  await page.evaluate(() => { window.__settingsRows.get("data").replaceChildren(); });
  assert.deepEqual((await visibleGroups()).filter(label => names.includes(label)), [names[0],names[2]]);
  await page.evaluate(() => {
    const button = document.createElement("button");
    button.textContent = "Test action";
    window.__settingsRows.get("data").append(button);
  });
  const added = dialog.getByRole('region', {name:names[1],exact:true}).getByRole('button',{name:'Test action'});
  assert(await added.isVisible());
  await added.focus();
  await page.evaluate(() => window.__E2E__.app.slots.discardGeneration('targeted@1'));
  assert.equal(await added.count(),0);
  assert(await general.evaluate(el => el === document.activeElement), "removing the focused settings row lost keyboard focus");
  assert.deepEqual(await visibleGroups(), originalGroups);
  await page.evaluate(() => {
    window.__E2E__.controller.hostOwner.setState(true);
    const slots = window.__E2E__.app.slots.forGeneration('preferences@1', 'preferences');
    window.__preferencesProbe = {slots};
    slots.register({id:'draft', slot:'settings.general.item', order:5, render(host, ctx) {
      const input = host.appendChild(document.createElement('input'));
      input.setAttribute('aria-label', 'Preference draft');
      window.__preferencesProbe.context = ctx;
    }});
  });
  const preference = dialog.getByRole('textbox', {name:'Preference draft'});
  await preference.fill('Unsubmitted');
  await page.evaluate(() => {
    const slots = window.__preferencesProbe.slots;
    const remove = slots.register({id:'peer', slot:'settings.general.group', order:20, render(host) {
      host.textContent = 'Peer settings';
    }});
    remove();
  });
  assert.deepEqual(await preference.evaluate(el => [el.value, el === document.activeElement]), ['Unsubmitted',true]);
  const originalContext = await page.evaluateHandle(() => window.__preferencesProbe.context);
  await page.evaluate(() => window.__E2E__.app.slots.discardGeneration('preferences@1'));
  assert.equal(await preference.count(), 0);
  assert(await general.evaluate(el => el === document.activeElement));
  assert.deepEqual(await originalContext.evaluate(ctx => [ctx.sessionId,ctx.isActionValid()]), [null,false]);
  await originalContext.dispose();
  await page.evaluate(name => {
    const registrar = window.__E2E__.app.slots.forGeneration('notebook@1', 'notebook');
    const state = window.__settingsProbe = {mounts:0, cleanups:0};
    function register(title) {
      return registrar.register({slot:'settings.section', id:'models', title, order:100, render(el, ctx) {
        if (ctx.sessionId !== null) throw Error('Expected a root settings section');
        state.mounts++;
        const input = document.createElement('input');
        input.setAttribute('aria-label', title);
        el.append(input);
        state.context = ctx;
        return () => { state.cleanups++; };
      }});
    }
    state.register = register;
    state.remove = register(name);
    state.addPeer = () => registrar.register({slot:'settings.section', id:'peer', order:0, title:'Peer', render() {}});
  }, name);
  const tab = dialog.getByRole('tab', {name, exact:true});
  assert.equal(await tab.count(), 1, 'registered root settings section must appear in navigation');
  await general.focus();
  assert(await general.evaluate(el => el.dispatchEvent(new KeyboardEvent('keydown', {
    key:'End', isComposing:true, cancelable:true, bubbles:true,
  }))));
  assert.equal(await general.getAttribute('aria-selected'), 'true');
  const originalTabs = await dialog.getByRole('tablist').evaluateHandle(list => Array.from(list.children));
  await general.press('End');
  assert.equal(await tab.getAttribute('aria-selected'), 'true');
  assert.deepEqual(await tab.evaluate((selected, tabs) => ({
    retained: tabs.filter((el, i) => el === selected.parentElement.children[i]).length,
    total: tabs.length,
    focused: document.activeElement === selected,
    panelLabel: document.getElementById(selected.getAttribute('aria-controls')).getAttribute('aria-labelledby') === selected.id,
  }), originalTabs), {retained:5, total:5, focused:true, panelLabel:true});
  await originalTabs.dispose();
  assert(await tab.evaluate(el => document.activeElement === el));
  const input = dialog.getByRole('textbox', {name, exact:true});
  await input.fill('Local draft');
  await page.evaluate(() => {
    const peer = window.__settingsProbe.addPeer();
    window.__E2E__.controller.setup.store.setState(s => ({...s, lastDiagnostic:null}));
    peer();
  });
  assert.equal(await input.inputValue(), 'Local draft');
  assert(await input.evaluate(el => document.activeElement === el));
  if (process.env.RSI_WEB_REPORT) await page.screenshot({path:join(process.env.RSI_WEB_REPORT, `settings-section-${name}.png`)});
  await page.evaluate(name => {
    const s = window.__settingsProbe;
    s.oldContext = s.context;
    const remove = s.register(name);
    s.remove();
    s.remove = remove;
    s.oldContext.props.close();
  }, name);
  assert.equal(await input.inputValue(), '');
  assert.deepEqual(await page.evaluate(() => {
    const s = window.__settingsProbe;
    return [s.mounts, s.cleanups, s.oldContext.isActionValid(), s.context.isActionValid()];
  }), [2, 1, false, true]);
  await page.evaluate(() => window.__settingsProbe.remove());
  assert.equal(await general.getAttribute('aria-selected'), 'true');
  assert(await general.evaluate(el => document.activeElement === el));
  await page.evaluate(name => window.__settingsProbe.register(name), name);
  await tab.click();
  await page.evaluate(() => window.__settingsProbe.context.props.close());
  assert(await dialog.isHidden());
  assert(await opener.evaluate(el => document.activeElement === el));
  await originalDocument.evaluate(button => button.click());
  assert.equal(await page.evaluate(() => window.__E2E__.rpcLog.filter(c =>
    c.path.endsWith('/directory-picker/open-settings/1/mutation')).length), 2, 'the retired action must not dispatch');
  await originalDocument.dispose();
  assert.deepEqual(await page.evaluate(([view, link]) => {
    const {displayStore} = window.__E2E__.controller.preferences;
    const before = displayStore.getSnapshot();
    view.selectedIndex = [...view.options].findIndex(option => option.value !== before.transcript_view);
    view.dispatchEvent(new Event('change', {bubbles:true}));
    link.click();
    return {
      detached:!link.isConnected && !view.isConnected,
      viewChanged:displayStore.getSnapshot().transcript_view !== before.transcript_view,
      pluginsOpened:!!document.querySelector('#rsi-plugins-installed'),
    };
  }, [priorView, priorLink]), {detached:true, viewChanged:false, pluginsOpened:false});
  await priorView.dispose();
  await priorLink.dispose();
  assert.equal(await page.evaluate(() => window.__settingsProbe.cleanups), 3);
  await page.evaluate(() => window.__E2E__.app.slots.discardGeneration('notebook@1'));
}

async function checkAttachmentOutlet(context, origin, locale) {
  const page = await context.newPage();
  try {
    await page.goto(origin + '/workbench');
    await page.waitForFunction(() => !!window.__E2E__);
    const writes = await page.evaluate(() => {
      const {media} = window.__E2E__.controller.store.getSnapshot().draft;
      const observer = new MutationObserver(() => {});
      for (const name of ['composer-actions','send-prompt','alternate-send']) {
        observer.observe(document.querySelector('[data-action="'+name+'"]'),
          {attributes:true,attributeFilter:['aria-busy','hidden','disabled']});
      }
      for (let i=20; i>=0; --i) media.setState(s => ({...s,uploading:i}));
      return observer.takeRecords().map(r => r.attributeName);
    });
    console.info("upload button writes",writes.length);
    assert.deepEqual(writes,["aria-busy","aria-busy"]);
    await page.evaluate(() => {
      const env = window.__E2E__;
      const one = {id:"same",name:"twice.txt",bytes:4};
      const copy = env.__copy = {...one};
      env.controller.store.getSnapshot().draft.media.setState({files:[one,copy],uploading:0});
    });
    const remove = page.locator('.rsi-chip-remove').first();
    const original = await remove.elementHandle();
    const prompt = page.locator('textarea[name="prompt"]');
    await remove.focus();
    await page.evaluate(() => {
      const env = window.__E2E__;
      env.rows = [];
      env.slots.forGeneration("media@1","media").register({
        slot:"conversation.input.attachments",id:"media",order:1, render(host,ctx) {
          const {attachments,onRemoveAttachment,uploading} = ctx.props;
          env.rows.push(ctx);
          const control = document.createElement('button');
          control.className = "rsi-btn";
          control.textContent = "Remove first of " + attachments.length;
          control.disabled = Boolean(uploading) || !attachments.length;
          control.onclick = () => onRemoveAttachment(0);
          host.append(control);
        },
      });
    });
    assert(await prompt.evaluate(el => el === document.activeElement));
    assert.equal(await remove.count(),0);
    assert(await original.evaluate(el => !el.isConnected && !el.closest('.rsi-attachments')));
    await original.evaluate(el => el.click());
    await original.dispose();
    const first = page.getByRole('button',{name:'Remove first of 2'});
    if (await page.evaluate(() => matchMedia('(pointer: coarse)').matches)) {
      const {width,height} = await first.boundingBox();
      assert(width >= 44 && height >= 44, 'attachment control '+width+' by '+height);
    }
    await first.click();
    assert(await page.evaluate(() => {
      const env = window.__E2E__;
      const old = env.rows[0];
      old.props.onRemoveAttachment(0);
      const {files} = env.controller.store.getSnapshot().draft.media.getSnapshot();
      return !old.isActionValid() && files.length === 1 && files[0] === env.__copy;
    }));
    const primary = page.locator('[data-action="send-prompt"]');
    const finish = Promise.withResolvers();
    await page.route('**/api/v2/media/publish-file',async route => {
      await finish.promise;
      await route.fulfill({json:{id:'b'.repeat(64),name:'new.txt',bytes:3}});
    });
    try {
      await page.evaluate(() => window.__E2E__.rows.at(-1).props.onAddFiles([new File(["new"],"new.txt")]));
      assert(await primary.isDisabled());
      assert.equal(await page.evaluate(() => window.__E2E__.rows.at(-1).props.uploading),1);
    } finally { finish.resolve(); }
    await first.waitFor();
    assert(await primary.isEnabled());
    if (process.env.RSI_WEB_REPORT) await page.screenshot({path:join(process.env.RSI_WEB_REPORT,'attachment-row-'+locale+'.png')});
    await page.evaluate(async () => {
      const env = window.__E2E__;
      env.rows.length = 0;
      await env.controller.selectSession("sess_b");
      env.controller.selectWorkspace(env.wsA,"blank");
    });
    assert.deepEqual(await page.evaluate(() => window.__E2E__.rows.map(ctx => [ctx.sessionId,ctx.props.attachments.length])),
      [['sess_b',0],[null,0]],"switching drafts mounts each replacement once");
    await page.evaluate(async () => {
      const env = window.__E2E__;
      await env.controller.selectSession("sess_a");
      env.slots.discardGeneration("media@1");
      env.rows.at(-1).props.onRemoveAttachment(0);
    });
    assert.deepEqual(await page.locator('.rsi-attachments .rsi-chip > span').allTextContents(),
      ['twice.txt (4 B)','new.txt (3 B)']);
  } finally { await page.close(); }
}

async function checkDraftPreviews(context, origin) {
  const page = await context.newPage();
  try {
    await page.route('**/api/v2/media/publish-file', async route => {
      const name = decodeURIComponent(route.request().headers()['x-rsi-upload-name']);
      await route.fulfill({json:{id:'a'.repeat(64),name,bytes:route.request().postDataBuffer().length}});
    });
    await page.goto(origin + '/workbench');
    await page.waitForFunction(() => !!window.__E2E__);
    const states = await page.evaluate(async () => {
      const {controller} = window.__E2E__;
      const svg = '<svg xmlns="http://www.w3.org/2000/svg" width="8" height="8"><rect width="8" height="8"/></svg>';
      const upload = name => controller.attachFile(new File([svg],name,{type:"image/svg+xml"}));
      await upload("one.svg");
      await upload("copy.svg");
      const images = document.querySelectorAll(".rsi-attachment-thumb img");
      const url = images[0].src;
      const readable = async () => {
        try { return await (await fetch(url)).text() === svg; }
        catch { return false; }
      };
      const both = url === images[1].src && await readable();
      const remove = () => document.querySelector(".rsi-chip-remove").click();
      remove();
      const one = await readable();
      remove();
      return [both,one,await readable()];
    });
    assert.deepEqual(states,[true,true,false]);
  } finally { await page.close(); }
}

async function checkSessionDrop(context,origin,locale) {
  const page = await context.newPage();
  try {
    await page.setViewportSize({width:1366,height:850});
    await page.goto(origin+"/workbench");
    const input = page.locator("textarea[name=prompt]");
    const card = page.locator(".rsi-composer");
    const row = page.locator('.rsi-session-item[data-session-id="sess_b"]');
    const reference = page.locator('[data-session-ref-id=sess_b]');
    await input.waitFor();
    const workspace = await page.evaluate(()=>window.__E2E__.wsB);
    const group = page.locator('[data-action=toggle-workspace][data-workspace-id="'+workspace+'"]');
    if (await group.getAttribute("aria-expanded")==="false") await group.click();
    await input.fill("Keep editing");
    await input.evaluate(el=>el.setSelectionRange(2,5));
    await row.dragTo(input);
    await reference.waitFor({timeout:4000});
    assert.equal(await input.inputValue(),"Keep editing");
    assert.deepEqual(await input.evaluate(el=>[el.selectionStart,el.selectionEnd]),[2,5]);
    assert(await page.evaluate(()=>typeof window.__E2E__.finishReference==="function"));
    assert.equal(await page.evaluate(()=>window.__E2E__.finishReference()),false);
    await page.waitForFunction(()=>window.__E2E__.controller.store.getSnapshot().draft.references.getSnapshot()[0]?.raw);
    assert.equal(await reference.textContent(),"@Session B");
    await row.dragTo(card);
    assert.equal(await reference.count(),1);
    await reference.getByRole("button").click();
    assert.equal(await reference.count(),0);
    await page.locator('.rsi-session-item[data-session-id="sess_a"]').dragTo(input);
    assert.equal(await page.locator("[data-session-ref-id]").count(),0);
    assert.equal(await input.inputValue(),"Keep editing");
    if (process.env.RSI_WEB_REPORT) await card.screenshot({path:join(process.env.RSI_WEB_REPORT,"drop-clean-"+locale+".png")});
  } finally {
    await page.close();
  }
}

async function checkComposerSubmission(context, origin, locale) {
  const page = await context.newPage();
  try {
    await page.goto(origin + '/workbench');
    await page.waitForFunction(() => window.__E2E__?.controller.preferences.store.getSnapshot().version);
    const input = page.locator('textarea[name=prompt]');
    const alternate = page.locator('[data-action=alternate-send]');
    const primary = page.locator('[data-action=send-prompt]');
    const submissions = () => page.evaluate(() => window.__E2E__.rpcLog.filter(c => c.path.includes('/session/submit/'))
      .map(c => [c.req.input.content[0].text, c.req.input.delivery]));
    await input.fill('first line');
    await input.press('End');
    await input.press('Shift+Enter');
    assert.equal(await input.inputValue(), 'first line\n');
    await input.dispatchEvent('keydown', {key:'Enter', isComposing:true});
    await input.dispatchEvent('keydown', {key:'Enter', keyCode:229});
    assert.deepEqual(await submissions(), []);
    await input.fill('idle');
    await input.press('Enter');
    assert.deepEqual(await submissions(), [['idle','next_turn']]);
    assert(await page.locator('[data-action=stop-turn]').isHidden());
    await page.evaluate(() => {
      const obs = [...window.__E2E__.streams.values()].find(s => s.path.includes('/session/observe/'));
      obs.handlers.onItem({target:obs.req.target,body:{kind:'fact',durable_fact_seq:1,
        fact:{seq:1,body:{type:'message_turn_accepted',turn_id:'turn'}}}});
    });
    await input.fill('busy');
    assert(await alternate.isVisible());
    if (process.env.RSI_WEB_REPORT) {
      await mkdir(process.env.RSI_WEB_REPORT, {recursive:true});
      await page.screenshot({path:join(process.env.RSI_WEB_REPORT, 'busy-composer-' + locale + '.png')});
    }
    assert(await alternate.evaluate(el => {
      const r = el.getBoundingClientRect();
      return r.left >= 0 && r.right <= innerWidth && r.bottom <= innerHeight &&
        document.elementFromPoint(r.x + r.width / 2, r.y + r.height / 2) === el;
    }));
    await primary.click();
    await input.fill('touch');
    await alternate.click();
    await input.fill('accelerated');
    await input.press('ControlOrMeta+Enter');
    assert.deepEqual(await submissions(), [
      ['idle','next_turn'], ['busy','next_turn'], ['touch','steer'], ['accelerated','steer'],
    ]);
    await page.locator('[data-action=toggle-navigation]:visible').click();
    await openSidebarSettings(page);
    const key = page.locator('#rsi-setting-submit_key');
    const delivery = page.locator('#rsi-setting-busy_submit');
    const version = await page.evaluate(() => window.__E2E__.controller.preferences.store.getSnapshot().version.revision);
    await key.selectOption('mod_enter');
    await delivery.selectOption('steer');
    assert.deepEqual(await page.evaluate(() => window.__E2E__.rpcLog.filter(c => c.req?.parent === 'web')
      .map(c => [c.req.expected.revision,c.req.fields])), [
      [version,{submit_key:'mod_enter'}], [version + 1,{busy_submit:'steer'}],
    ]);
    await page.keyboard.press('Escape');
    await page.keyboard.press('Escape');
    await page.locator('.rsi-drawer-scrim:visible').waitFor({state:'hidden'});
    await input.fill('changed');
    await input.press('End');
    await input.press('Enter');
    assert.equal(await input.inputValue(), 'changed\n');
    await input.press('ControlOrMeta+Enter');
    assert.deepEqual((await submissions()).at(-1), ['changed\n','steer']);
    await input.fill('touch again');
    await alternate.click();
    assert.deepEqual((await submissions()).at(-1), ['touch again','next_turn']);
    const drop = (name, body) => input.evaluate((el, [name, body]) => {
      const dataTransfer = new DataTransfer();
      dataTransfer.items.add(new File([body], name, {type:'text/plain'}));
      el.dispatchEvent(new DragEvent('drop', {dataTransfer, bubbles:true, cancelable:true}));
    }, [name, body]);
    const pending = Promise.withResolvers();
    const started = Promise.withResolvers();
    await page.route('**/api/v2/media/publish-file', async route => {
      const name = decodeURIComponent(route.request().headers()['x-rsi-upload-name']);
      if (name === 'second.txt') {
        started.resolve();
        await pending.promise;
      }
      await route.fulfill({json:{id:(name === 'second.txt' ? 'b' : 'a').repeat(64),name,bytes:3}});
    });
    await (await openComposerFileChooser(page)).setFiles({name:'first.txt',mimeType:'text/plain',buffer:Buffer.from('one')});
    const chip = page.locator('.rsi-chip .rsi-chip-remove').first();
    await chip.focus();
    const retained = await chip.elementHandle();
    await drop('second.txt', 'two');
    await started.promise;
    try {
      assert(await retained.evaluate(el => el === document.activeElement && el.isConnected));
      await input.fill('Both files');
      assert(await primary.isDisabled());
      assert(await alternate.isHidden());
      const waiting = page.locator('.rsi-upload-status');
      assert(await waiting.isVisible());
      assert.equal(await waiting.textContent(), locale === 'en' ? 'Uploading…' : '正在上传…');
      const before = await submissions();
      await input.press('ControlOrMeta+Enter');
      assert.deepEqual(await submissions(), before);
      assert.equal(await input.inputValue(),'Both files');
      await chip.focus();
    } finally { pending.resolve(); }
    await page.locator('.rsi-chip').nth(1).waitFor();
    assert(await retained.evaluate(el => el === document.activeElement && el.isConnected),
      'completing another upload keeps the focused attachment control mounted');
    assert(await page.locator('.rsi-upload-status').isHidden());
    const second = await page.locator('.rsi-chip-remove').nth(1).elementHandle();
    await drop('alias.txt', 'one');
    const alias = page.locator('.rsi-chip .rsi-chip-remove').nth(2);
    await alias.waitFor();
    // Activate removal independently of focus, as an assistive control can.
    await alias.evaluate(el => el.click());
    assert(await retained.evaluate(el => el === document.activeElement && el.isConnected));
    assert(await second.evaluate(el => el.isConnected));
    await primary.click();
    const files = await page.evaluate(() => window.__E2E__.rpcLog.findLast(c => c.path.includes('/session/submit/'))
      .req.input.content.filter(c => c.kind === 'file').map(c => c.file.name));
    assert.deepEqual(files, ['first.txt','second.txt']);
    const stop = page.locator('[data-action=stop-turn]');
    await stop.click();
    assert(await stop.isVisible(), 'the request receipt has not ended the turn');
    await page.evaluate(() => {
      const obs = [...window.__E2E__.streams.values()].find(s => s.path.includes('/session/observe/'));
      obs.handlers.onItem({target:obs.req.target,body:{kind:'fact',durable_fact_seq:2,
        fact:{seq:2,body:{type:'turn_terminal',turn_id:'turn'}}}});
    });
    assert(await stop.isHidden());

    const latePicker = await openComposerFileChooser(page);
    await page.evaluate(async () => {
      const {controller, bridge} = window.__E2E__;
      const sent = window.uploads = [];
      controller.attachFile = file => sent.push([file.name, file.size]);
      const read = Promise.withResolvers();
      bridge.isDesktop = true;
      bridge.readClipboardImage = () => read.promise;
      const paste = (clipboardData = new DataTransfer()) =>
        document.querySelector('textarea[name=prompt]').dispatchEvent(
          Object.assign(new Event('paste', {bubbles:true, cancelable:true}), {clipboardData}));
      if (paste()) throw new Error('Native paste was ignored');
      await controller.selectSession('sess_b');
      read.resolve({mediaType:'image/png', bytes:new Uint8Array([0,1,2,0]).subarray(1,3)});
      await read.promise;
      if (sent.length) throw new Error('Native paste reached another draft');
      let reads = 0;
      bridge.readClipboardImage = () => { reads++; return read.promise; };
      const text = new DataTransfer();
      text.setData('text/plain', 'keep typing');
      if (!paste(text)) throw new Error('Text paste was intercepted');
      const files = new DataTransfer();
      files.items.add(new File(['file'], 'pasted.txt'));
      if (paste(files) || paste() || reads !== 1) throw new Error('Unexpected clipboard reads');
    });
    const selected = ['a.txt','b.txt'].map(name => ({name,mimeType:'text/plain',buffer:Buffer.from('x')}));
    await latePicker.setFiles(selected);
    assert(!await latePicker.element().evaluate(el => el.isConnected));
    assert.deepEqual(await page.evaluate(() => window.uploads), [['pasted.txt',4],['clipboard.png',2]]);
    const currentPicker = await openComposerFileChooser(page);
    await currentPicker.setFiles(selected);
    assert(!await currentPicker.element().evaluate(el => el.isConnected));
    assert.deepEqual(await page.evaluate(() => window.uploads.slice(2)), [['a.txt',1],['b.txt',1]]);
  } finally {
    await page.close();
  }
}

async function checkWorkspaceDockStyle(page, locale) {
  const saved = await page.evaluate(() => {
    const {mountedWorkspacePlugins,liveSurfaces} = window.__E2E__.controller.store.getSnapshot();
    return {mountedWorkspacePlugins,liveSurfaces};
  });
  const setStyle = color => page.evaluate(color => {
    const {store} = window.__E2E__.controller;
    const {activeWorkspaceId} = store.getSnapshot();
    if (!activeWorkspaceId) throw Error('Expected an active workspace');
    store.setState(s => ({...s,mountedWorkspacePlugins:[{
      workspace_id:activeWorkspaceId,plugin_id:'style-preview',slot:'right_dock_tab',
      content_sha256:(color === 'green' ? 'a' : 'b').repeat(64),
      payload:{kind:'sandbox_esm', title:'Notes preview', capabilities:[],
        module_js:'export function render(root) { const note = document.createElement("p"); note.textContent = "Published notes"; root.append(note); }',
        style_css:'p { color: '+color+'; }'},
    }]}));
  },color);
  try {
    await page.evaluate(() => {
      const {store} = window.__E2E__.controller;
      store.setState(s => ({...s,liveSurfaces:[{surface_id:'read-file',slot:'transcript_card',revision:1,
        payload:{kind:'sandbox_esm',title:'Inspect workspace',capabilities:['workspace_read_text'],
          props:{path:'workspace/'+'a'.repeat(160)+'.md'},
          module_js:'export function render(root,api,props) { api.readWorkspaceText(props.path).catch(() => { root.textContent = "Declined"; }); }'},
      }]}));
    });
    const host = page.getByRole('group', {name:'Inspect workspace',exact:true});
    const banner = host.locator('.rsi-sandbox-confirm');
    await banner.waitFor();
    assert(await banner.evaluate(el => el.scrollWidth === el.clientWidth), 'the requested path must wrap');
    await banner.getByRole('button', {name:locale === 'en' ? 'Deny' : '拒绝'}).press('Enter');
    await host.frameLocator('iframe').getByText('Declined', {exact:true}).waitFor();
    assert(await host.evaluate(el => el === document.activeElement), 'removing the read prompt lost keyboard focus');
    await setStyle('green');
    const card = page.locator('[data-surface-id="style-preview"]');
    const note = card.frameLocator('iframe').getByText('Published notes', {exact:true});
    await note.waitFor();
    assert.equal(await note.evaluate(el => getComputedStyle(el).color), 'rgb(0, 128, 0)');
    await setStyle('blue');
    await page.waitForFunction(() => document.querySelector('[data-surface-id="style-preview"]')?.dataset.surfaceRevision === 'b'.repeat(64));
    await note.waitFor();
    assert.equal(await note.evaluate(el => getComputedStyle(el).color), 'rgb(0, 0, 255)');
    if (process.env.RSI_WEB_REPORT) await card.screenshot({path:join(process.env.RSI_WEB_REPORT,'workspace-style-'+locale+'.png')});
    const publish = revision => page.evaluate(revision => {
      const {store} = window.__E2E__.controller;
      store.setState(s => ({...s, liveSurfaces:[{surface_id:'run-status',slot:'right_dock_tab',revision,
        payload:{kind:'sandbox_esm', title:'Run status', capabilities:[],props:{revision},
          module_js:'export function render(root,api,props) { let n = 0; const write = p => { root.textContent = "Revision " + p.revision + " / updates " + n; }; write(props); return {update(p){ n++; write(p); }}; }'},
      }]}));
    },revision);
    await publish(1);
    const live = page.locator('[data-surface-id="run-status"]').frameLocator('iframe');
    await live.getByText('Revision 1 / updates 0',{exact:true}).waitFor();
    await publish(1);
    await publish(2);
    await live.getByText('Revision 2 / updates 1',{exact:true}).waitFor();
  } finally {
    await page.evaluate(previous => window.__E2E__.controller.store.setState(s => ({...s,...previous})),saved);
  }
}

async function checkToolResults(page, locale) {
  const previous = await page.evaluate(() => {
    const {store} = window.__E2E__.controller;
    const {entries, viewMode} = store.getSnapshot();
    const tools = [
      ['bash', {stdout:{text:'\x1b[32mcompiled\x1b[0m 2 files\x1b]52;c;hidden\x07'}, stderr:{text:'missing export',truncated:true}, exit_code:2}],
      ['file_read', {path_hex:'7372632f696e6465782e7473',has_more:true}, 'File "src/index.ts", bytes 0..12/24 (fresh snapshot)\nexport {};'],
      ['grep', {matches:2}, 'src/index.ts:1:export\nsrc/main.ts:3:export\nCoverage: tracked files'],
      ['apply_patch', {effects:[{path:'main.ts'},{path:'build.dat'}],evidence:{version:1,omitted:true,
        diffs:[{effect:0,unified_diff:'@@ -1 +1 @@\n-old\n+new'}]}}],
      ['web_search', {version:1,sources:[{title:'Reference',url:'https://fixture.invalid/docs',text:'Recorded excerpt'},
        {title:'Unavailable URL',url:'javascript:void(0)'}]}],
      ['todo_write', {todos:[{status:'in_progress',content:'Review the build'}]}],
      ['todo_write', {todos:[]}],
      ['custom_tool', {extra:{count:42}}],
      ['run_code',42],
      ['custom_tool',{value:17},'Recorded text'],
      ['report_result',{answer:42}],
      ['external_agent',{operation:'start',conversation:'peer-one',data:{id:'peer-one',endpoint:'research',status:'ready',generation:1}}],
      ['external_agent',{operation:'follow_up',conversation:'peer-two',data:{id:'peer-two',endpoint:'notes',status:'unknown'}}],
      ['external_agent',{operation:'read',data:{snapshot:{status:'closed'}}},'Recorded history'],
      ['external_agent',{operation:'start',data:{status:'new-state'}},'Unknown receipt'],
      ['read',{path:'main.ts',shown_start:9},'L9: const example = "L3: text";\nL10: export {};'],
    ];
    store.setState(s => ({...s,viewMode:'trajectory',entries:tools.map(([toolName,value,output], i) => ({
      id:'tool-sample-'+i, factSeq:i+1, effectId:'effect-'+i, role:'tool', text:'', toolName,
      toolResult:{value,content:output ? [{type:'text',text:output}] : [],is_error:false},
    }))}));
    return {entries,viewMode};
  });
  const rpcCount = () => page.evaluate(() => window.__E2E__.rpcLog.length);
  const count = await rpcCount();
  const external = [];
  const observe = request => { if (new URL(request.url()).hostname === 'fixture.invalid') external.push(request.url()); };
  page.on('request', observe);
  const zh = locale !== 'en';
  const details = i => page.locator('[data-entry-id="tool-sample-'+i+'"] .rsi-tool-result');
  const open = async i => {
    await details(i).locator('summary').press('Enter');
    const output = details(i).locator(':scope > div .rsi-tool-output');
    await output.waitFor();
    return output;
  };
  const close = async i => {
    await details(i).locator(':scope > summary').press('Space');
    await details(i).locator(':scope > div .rsi-tool-output').waitFor({state:'detached'});
  };
  try {
    assert.equal(await page.locator('.rsi-tool-output').count(), 0);
    const shell = await open(0);
    assert.match(await details(0).locator('summary').innerText(), zh ? /退出码 2/ : /Exit code 2/);
    assert.deepEqual(await shell.locator('pre').allTextContents(), ['compiled 2 files','missing export']);
    assert.equal(await shell.locator('.rsi-term-ink-2').innerText(), 'compiled');
    assert.match(await details(0).locator('.rsi-exit-code').innerText(), /2/);
    assert.match(await shell.innerText(), zh ? /标准错误 已截断/ : /Standard error was truncated/);
    if (process.env.RSI_WEB_REPORT) await page.screenshot({path:join(process.env.RSI_WEB_REPORT,'tool-output-'+locale+'.png')});
    await page.evaluate(() => {
      const state = window.__toolProbe = {mounts:0, disposals:0};
      state.remove = window.__E2E__.app.slots.forGeneration('terminal@1','terminal').register({
        id:'terminal',slot:'tool.call.toolview',key:'bash',order:0,
        render(el, ctx) {
          state.mounts++;
          state.valid = ctx.isActionValid;
          el.textContent = [ctx.sessionId,ctx.instanceId,ctx.props.effectId,ctx.props.result.value.exit_code].join('/');
          return () => { state.disposals++; };
        },
      });
    });
    await details(0).getByText('sess_a/tool-sample-0/effect-0/2', {exact:true}).waitFor();
    await close(0);
    await page.waitForFunction(() => !window.__toolProbe.valid() && window.__toolProbe.disposals === 1);
    await details(0).locator('summary').press('Enter');
    await page.waitForFunction(() => window.__toolProbe.valid() && window.__toolProbe.mounts === 2);
    await page.evaluate(() => window.__toolProbe.remove());
    await shell.waitFor();
    await close(0);
    assert.equal(await details(1).locator('summary bdi').textContent(),'File "src/index.ts", bytes 0..12/24 (fresh snapshot)');
    const read = await open(1);
    assert.equal(await read.locator('pre').innerText(),'export {};');
    assert.match(await read.innerText(), zh ? /本页之后/ : /More bytes/);
    await close(1);
    const search = await open(2);
    assert.equal(await search.locator('strong').innerText(), zh ? '2 项匹配' : '2 matches');
    assert.match(await search.locator('pre').innerText(), /Coverage: tracked files/);
    await close(2);
    const diff = await open(3);
    assert.deepEqual(await diff.locator('strong').allTextContents(),['main.ts','build.dat']);
    assert.equal(await diff.locator('pre').innerText(),'@@ -1 +1 @@\n-old\n+new');
    assert.match(await diff.innerText(), zh ? /部分改动没有记录差异/ : /no recorded diff/);
    await diff.scrollIntoViewIfNeeded();
    await page.waitForFunction(() => ['add','del'].every(kind => CSS.highlights.get('rsi-md-'+kind)?.size));
    await close(3);
    const web = await open(4);
    assert.deepEqual(await web.getByRole('link').allTextContents(),['Reference']);
    assert.equal(await web.getByRole('link').getAttribute('href'),'https://fixture.invalid/docs');
    assert.match(await web.innerText(), /Recorded excerpt/);
    assert.match(await web.innerText(), /Unavailable URL/);
    await close(4);
    const todo = await open(5);
    assert.equal(await todo.getByRole('listitem').innerText(), (zh ? '进行中' : 'In progress') + ' Review the build');
    await close(5);
    assert.match(await (await open(6)).innerText(), zh ? /任务列表已清空/ : /task list was cleared/);
    await close(6);
    assert.equal(JSON.parse(await (await open(7)).innerText()).value.extra.count, 42);
    await close(7);
    assert.equal(await rpcCount(), count);
    assert.equal(await (await open(9)).innerText(),'Recorded text');
    assert.equal(await rpcCount(), count);
    await close(9);
    assert.deepEqual(JSON.parse(await (await open(10)).innerText()),{answer:42});
    await close(10);
    const started = await open(11);
    assert.equal(await started.locator('strong').innerText(), zh ? '发起会话 · research' : 'Start conversation · research');
    assert.equal(await started.locator('p').innerText(), zh ? '当时状态 · 已就绪' : 'Recorded state · Ready');
    assert.equal(await started.locator('pre').innerText(), 'peer-one');
    assert.doesNotMatch(await started.innerText(), /generation/);
    await close(11);
    const followed = await open(12);
    assert.equal(await followed.locator('p').innerText(), zh ? '当时状态 · 未知' : 'Recorded state · Unknown');
    await close(12);
    assert.equal(await (await open(13)).innerText(), 'Recorded history');
    await close(13);
    assert.equal(await (await open(14)).innerText(), 'Unknown receipt');
    await close(14);
    const numbered = await open(15);
    assert.deepEqual(await numbered.locator('.rsi-line-number').allTextContents(), ['L9: ', 'L10: ']);
    assert.equal(await numbered.locator('pre').textContent(), 'L9: const example = "L3: text";\nL10: export {};');
    await close(15);
    assert.equal(await rpcCount(), count);
    const programOutput = await open(8);
    assert.equal(JSON.parse(await programOutput.innerText()), 42);
    assert.equal(await rpcCount(), count);
    await close(8);
    assert.deepEqual(external, []);
    await page.evaluate(() => {
      const state = window.__E2E__;
      state.toolReadMode = 'matched';
      state.toolReadAborted = 0;
      state.controller.store.setState(s => ({...s, entries:[{...s.entries[10], intentSeq:9}]}));
    });
    const recorded = details(10).locator('.rsi-recorded-result');
    const raw = recorded.locator('summary');
    const calls = () => page.evaluate(() => window.__E2E__.rpcLog.filter(x => x.path.endsWith('/tool-result/1/read')));
    await open(10);
    assert.equal((await calls()).length,0);
    assert.equal(await raw.innerText(), zh ? '原始结果' : 'Raw result');
    await raw.press('Enter');
    await recorded.locator('pre').waitFor();
    assert.deepEqual((await calls()).map(x => x.req), [{target:'sess_a', input:{
      intent:{seq:'9',field:{kind:'tool_arguments'}}, result:{seq:'11',field:{kind:'tool_value'}},
    }}]);
    assert.match(await recorded.innerText(), /fixture\.report.*3/);
    assert.equal(await recorded.locator('dt').textContent(),'Answer');
    assert.equal(await recorded.locator('pre').textContent(),'{"answer":42,"note":"中文 <script>literal</script>"}');
    assert.equal(await details(10).locator('.rsi-tool-preview').isVisible(),false);
    assert.equal(await recorded.locator('script').count(),0);
    assert.match(await recorded.innerText(), /16 KiB/);
    if (process.env.RSI_WEB_REPORT) await page.screenshot({path:join(process.env.RSI_WEB_REPORT,'recorded-tool-'+locale+'.png')});
    await raw.press('Space');
    await recorded.locator('pre').waitFor({state:'detached'});
    await page.evaluate(() => { window.__E2E__.toolReadMode = 'mismatch'; });
    await raw.press('Enter');
    await recorded.locator('pre').waitFor();
    assert.match(await recorded.innerText(), zh ? /不匹配/ : /differs from/);
    await raw.press('Space');
    await recorded.locator('pre').waitFor({state:'detached'});
    await page.evaluate(() => { window.__E2E__.toolReadMode = 'fail'; });
    await raw.press('Enter');
    await recorded.getByText(zh ? /重新展开/ : /Reopen to retry/).waitFor();
    assert.equal(await details(10).locator('.rsi-tool-preview').isVisible(),true);
    await raw.press('Space');
    await recorded.locator('[role="status"]').waitFor({state:'detached'});
    await page.evaluate(() => { window.__E2E__.toolReadMode = 'hold'; });
    for (const [i, action] of ['inner','outer','unmount'].entries()) {
      if (action === 'unmount') await open(10);
      await raw.press('Enter');
      await recorded.locator('[role="status"]').waitFor();
      if (action === 'inner') await raw.press('Space');
      else if (action === 'outer') await close(10);
      else await page.evaluate(() => window.__E2E__.controller.store.setState(s => ({...s, entries:[]})));
      await page.waitForFunction(n => window.__E2E__.toolReadAborted === n,i + 1);
      assert.equal(await page.getByText('discard stale reply').count(),0);
    }
    assert.equal((await calls()).length,6);
    await page.evaluate(() => {
      const {store} = window.__E2E__.controller;
      const entry = (id, toolName, subcall, path) => ({id, effectId:id, turnId:'nested-turn', role:'tool',
        toolName, subcall, text:'', toolResult:{value:path ? {path} : {},content:[],is_error:false}});
      store.setState(s => ({...s,viewMode:'chat',entries:[
        {id:'nested-user',turnId:'nested-turn',role:'user',text:'Read both files'},
        entry('later-child','read',{parent_effect_id:'coordinator',ordinal:2},'b.txt'),
        entry('earlier-child','read',{parent_effect_id:'coordinator',ordinal:1},'a.txt'),
        entry('coordinator','run_code'),
        {id:'nested-answer',turnId:'nested-turn',role:'assistant',text:'Both files read.'},
      ]}));
    });
    const turn = page.locator('[data-action="toggle-turn-fold"]');
    if (await turn.isVisible() && await turn.getAttribute('aria-expanded') === 'false') await turn.click();
    const group = page.locator('[data-action="toggle-subcalls"]');
    await group.waitFor();
    assert.equal(await group.textContent(), zh ? '2 个子调用' : '2 nested calls');
    await group.focus();
    if (await group.getAttribute('aria-expanded') === 'true') await group.press('Enter');
    assert.equal(await page.locator('.rsi-subcall').count(), 0);
    await group.press('Enter');
    const children = page.locator('.rsi-subcall');
    await children.first().waitFor();
    assert.deepEqual(await children.evaluateAll(rows => rows.map(row => row.dataset.entryId)), ['earlier-child','later-child']);
    assert.deepEqual(await children.locator('summary bdi').allTextContents(), ['a.txt','b.txt']);
    assert(await group.evaluate(el => el === document.activeElement));
    if (process.env.RSI_WEB_REPORT) await page.screenshot({path:join(process.env.RSI_WEB_REPORT,'nested-calls-'+locale+'.png')});
    await group.press('Space');
    await children.first().waitFor({state:'detached'});

    await page.evaluate(() => { window.__E2E__.childPaneProbe = true; });
    const panelToggle = page.locator('[data-action="toggle-session-panel"]');
    if (await panelToggle.getAttribute('aria-expanded') === 'true') await panelToggle.click();
    await panelToggle.click();
    const activity = page.locator('[data-panel-section="activity"]');
    const branch = activity.locator('li > details').first();
    await branch.locator('summary').waitFor();
    assert.equal(await activity.locator('li').count(), 1);
    assert(await panelToggle.locator('.rsi-session-panel-badge').isHidden());
    assert.match(await panelToggle.getAttribute('aria-description'), /1/);
    const callsBeforeBranch = await rpcCount();
    const moreAgents = activity.getByRole("button",{name:zh ? "显示全部 13 个子智能体" : "Show all 13 subagents",exact:true});
    await moreAgents.press("Enter");
    assert.equal(await activity.locator('li').count(),13);
    await activity.getByRole("button",{name:"Older 11",exact:true}).scrollIntoViewIfNeeded();
    const fewerAgents = activity.getByRole("button",{name:zh ? "收起子智能体" : "Show fewer subagents",exact:true});
    await fewerAgents.press("Space");
    assert.equal(await activity.locator('li').count(),1);
    assert(await moreAgents.evaluate(el => el === document.activeElement));
    await branch.locator('summary').press('Enter');
    const nestedRow = branch.locator('ul > li');
    await nestedRow.getByRole('button',{name:'Check evidence',exact:true}).waitFor();
    assert.match(await nestedRow.innerText(), zh ? /等待中/ : /Waiting/);
    await nestedRow.scrollIntoViewIfNeeded();
    if (process.env.RSI_WEB_REPORT) await page.screenshot({path:join(process.env.RSI_WEB_REPORT,'subagent-tree-'+locale+'.png')});
    await branch.locator(':scope > summary').press('Space');
    await nestedRow.waitFor({state:'detached'});
    assert.equal(await rpcCount(), callsBeforeBranch);
    const beside = activity.getByRole("button", {name: zh ? "在侧栏打开Review" : "Open Review in the side pane", exact:true});
    await activity.getByRole("button", {name:"Review", exact:true}).press("Tab");
    assert(await beside.evaluate(el => el === document.activeElement));
    const fallback = await beside.elementHandle();
    await page.evaluate(() => {
      const slots = window.__E2E__.app.slots;
      slots.forGeneration("activity@1", "activity").register({
        id: "inspect", slot: "conversation.session.panel.activity.item.actions", order: 0,
        key: "subagents", render(host,ctx) {
          const button = document.createElement("button");
          button.textContent = ctx.props.itemId;
          host.append(button);
          window.__activityAction = ctx;
        },
      });
    });
    assert.equal(await beside.count(), 0);
    await fallback.evaluate(el => el.click());
    assert.deepEqual(await page.evaluate(() => {
      const ctx = window.__activityAction;
      return [ctx.sessionId, ctx.props.itemId, ctx.props.status, typeof ctx.props.dismissOverlay];
    }), ["sess_a", "sess_child_1", "idle", "function"]);
    await page.evaluate(() => window.__E2E__.app.slots.discardGeneration("activity@1"));
    assert.equal(await page.evaluate(() => window.__activityAction.isActionValid()), false);
    assert.equal(await rpcCount(), callsBeforeBranch);
    const childPane = page.getByRole('region', {name:zh ? '子会话' : 'Child conversation',exact:true});
    const closePane = page.locator('#rsi-inspector .rsi-dock-header [data-action="close-inspector"]');
    const childReads = () => page.evaluate(() => window.__E2E__.rpcLog.filter(x => ['sess_child_1','sess_child_2'].includes(x.req?.target)
      && x.path.includes('/conversation-history/')).length);
    const treeReads = () => page.evaluate(() => window.__E2E__.rpcLog.filter(x =>
      x.req?.target === "sess_a" && x.path.endsWith("/session/agent-subtree/1/read")).length);
    const beforeAsideInspection = await treeReads();
    const beforeAside = await childReads();
    await beside.press("Enter");
    await childPane.getByText("complete", {exact:true}).waitFor();
    const inspected = await treeReads() - beforeAsideInspection;
    const history = await childReads() - beforeAside;
    console.log("child conversation reads", JSON.stringify({locale, inspected, history}));
    assert.equal(inspected, 0);
    assert.equal(history, 1);
    const childTab = page.locator('#rsi-inspector .rsi-dock-header [aria-selected=true]');
    assert.equal(await childTab.getAttribute("title"), "Review");
    assert.equal(await panelToggle.getAttribute("aria-expanded"), "false");
    assert.equal(await page.evaluate(() => window.__E2E__.controller.store.getSnapshot().activeSessionId),"sess_a");
    await childPane.getByRole('button',{name:zh ? '加载更早的消息' : 'Load earlier messages'}).click();
    await childPane.locator('li').first().getByText('Review the notes').waitFor();
    assert.equal(await treeReads(), beforeAsideInspection);
    assert.equal(await childPane.locator('textarea').count(),0);
    if (process.env.RSI_WEB_REPORT) await page.screenshot({path:join(process.env.RSI_WEB_REPORT,'child-chat-'+locale+'.png')});
    const initialChildList = await childPane.getByRole("list").elementHandle();
    await page.evaluate(locale => {
      const env=window.__E2E__;
      env.histories=[];
      env.presentChild=(factory)=>{
        const gen=env.slots.forGeneration("child-"+factory+"@1","child-"+factory);
        const render=(host,ctx)=>{
          env.histories.push(ctx);
          const marker=document.createElement("button");
          marker.className="rsi-btn";
          marker.textContent=locale==="en"?"Latest message":"最新消息";
          marker.dataset.child=String(factory);
          marker.onclick=()=>host.querySelector("li:last-child")?.scrollIntoView();
          host.append(marker);
          ctx.props.placeHistory(host);
        };
        return factory ? gen.registerFactory("conversation.content",{render}) :
          gen.register({slot:"sidebar.chat.conversation",id:"child",render});
      };
      env.removeFactory=env.presentChild(true);
    },locale);
    const factory=childPane.locator("[data-child=true]");
    await factory.focus();
    await page.evaluate(()=>{window.__E2E__.removeView=window.__E2E__.presentChild(false);});
    const refreshChild = childPane.getByRole('button',{name:zh ? '刷新':'Refresh'});
    assert(await refreshChild.evaluate(el=>el===document.activeElement));
    const custom=childPane.locator("[data-child=false]");
    await custom.focus();
    const controls=await childPane.locator("button:visible").evaluateAll(buttons=>buttons.map(b=>b.getBoundingClientRect().height));
    console.info("child actions",JSON.stringify(controls));
    if (await page.evaluate(()=>matchMedia("(pointer:coarse)").matches)) assert(controls.length>=2 && controls.every(h=>h>=44));
    if (process.env.RSI_WEB_REPORT) await page.screenshot({path:join(process.env.RSI_WEB_REPORT,"child-view-"+locale+".png")});
    await page.evaluate(()=>window.__E2E__.removeView());
    await factory.waitFor();
    assert(await refreshChild.evaluate(el=>el===document.activeElement));
    assert(await initialChildList.evaluate(el=>el.isConnected));
    assert.equal(await childReads(), beforeAside + 2);
    assert.equal(await treeReads(), beforeAsideInspection);
    await page.evaluate(() => { window.__E2E__.childRemoved = true; });
    await refreshChild.click();
    await childPane.getByRole('status').getByText(zh ? /智能体树/ : /agent tree/).waitFor();
    assert.equal(await treeReads(), beforeAsideInspection + 1);
    assert.equal(await childReads(), beforeAside + 2);
    assert.equal(await childPane.locator('li').count(),0);
    const retired=await page.evaluate(()=>{
      const env=window.__E2E__;
      env.removeFactory();
      const empty=document.createElement("div");
      return env.histories.map(ctx=>{
        ctx.props.placeHistory(empty);
        return [ctx.props.childSessionId,ctx.isActionValid(),empty.childElementCount];
      });
    });
    assert.deepEqual(retired,Array(3).fill(["sess_child_1",false,0]));
    console.info("child bodies",JSON.stringify({retired:retired.length,history:await childReads()-beforeAside,tree:await treeReads()-beforeAsideInspection}));
    assert.equal(await childPane.getByRole('button',{name:zh ? '加载更早的消息':'Load earlier messages'}).count(),0);
    await page.evaluate(() => { window.__E2E__.childRemoved = false; window.__E2E__.holdChildHistory = true; });
    await refreshChild.click();
    await page.waitForFunction((expected) => window.__E2E__.rpcLog.filter(x => x.req?.target === 'sess_child_1'
      && x.path.includes('/conversation-history/')).length >= expected, beforeAside + 3);
    await closePane.click();
    await page.waitForFunction(() => window.__E2E__.childHistoryAborted);
    await fallback.evaluate(el => el.click());
    assert.equal(await childReads(), beforeAside + 3);
    await page.evaluate(() => { window.__E2E__.holdChildHistory = false; window.__E2E__.childPaneProbe = false; window.__E2E__.childRemoved = false; });
    await page.evaluate(() => {
      const {store} = window.__E2E__.controller;
      const paths = ['Notes/笔记 1.txt','Diagram.svg','Financial statements.xlsx','Readme.md','Summary.pdf','Final notes.txt'];
      store.setState(s => ({...s,viewMode:'chat',activeSessionRunning:false,entries:[
        {id:'delivery-user',turnId:'delivery',role:'user',text:'Share the review files.'},
        {id:'delivery-tool',turnId:'delivery',role:'tool',toolName:'present',text:'',
          toolResult:{is_error:false,content:[],value:{presented:{version:1,files:paths.map((path,i) => ({
            path_hex:new TextEncoder().encode(path).toHex(),description:i===0?'Review notes':'',length:10,
          }))}}}},
        {id:'delivery-answer',turnId:'delivery',role:'assistant',text:'Ready for review.'},
      ]}));
    });
    const cards = page.getByRole('region',{name:zh ? '交付文件':'Presented files'});
    const more = cards.locator('summary');
    await more.waitFor();
    const previews = cards.locator('.rsi-delivery-card');
    assert.equal(await previews.count(),4);
    const local = cards.locator('[data-action="open-in-app"]');
    assert.equal(await local.count(),4);
    const choose = cards.locator('[data-action="open-in-app-menu"]');
    const apps = () => page.evaluate(() => window.__E2E__.rpcLog
      .filter(call => call.path.endsWith('/directory-picker/open-app/1/mutation')).map(call => call.req));
    const reads = () => page.evaluate(() => window.__E2E__.rpcLog
      .filter(call => call.path.endsWith('/directory/open-targets/2/read')).length);
    const requests = await reads(), launches = (await apps()).length;
    assert.match(await local.first().getAttribute('aria-label'), /(Default app|默认应用).*笔记 1\.txt/);
    assert.match(await choose.first().getAttribute('aria-label'), /笔记 1\.txt/);
    for (const width of [320,640,390]) {
      await page.setViewportSize({width,height:844});
      await previews.first().scrollIntoViewIfNeeded();
      const checks = await cards.evaluate(region => {
        const first = region.querySelector('.rsi-delivery');
        return {
          overflow:first.scrollWidth-first.clientWidth,
          buttons:Array.from(first.querySelectorAll('button'), btn => {
            const r=btn.getBoundingClientRect();
            return {w:r.width,h:r.height,hit:btn.contains(document.elementFromPoint(r.x+r.width/2,r.y+r.height/2))};
          }),
        };
      });
      assert.equal(checks.overflow,0);
      assert.equal(checks.buttons.length,3);
      assert(checks.buttons.every(b => b.hit && b.w>=44 && b.h>=44), JSON.stringify({width,checks}));
    }
    await previews.first().focus();
    await page.keyboard.press('Tab');
    assert(await local.first().evaluate(el => el === document.activeElement));
    await page.keyboard.press('Tab');
    assert(await choose.first().evaluate(el => el === document.activeElement));
    await choose.first().press('ArrowUp');
    const menu = cards.getByRole('menu');
    const code = menu.getByRole('menuitemradio',{name:'VS Code'});
    assert.equal(await menu.locator('small').textContent(),zh?'默认':'Default');
    await page.keyboard.press('ArrowUp');
    assert(await code.evaluate(el => el === document.activeElement));
    await code.press('Escape');
    assert(await choose.first().evaluate(el => el === document.activeElement));
    await choose.first().press('Enter');
    await code.click();
    assert.deepEqual((await apps()).slice(launches),[{app_id:'vscode',path:'/repo/a/Notes/笔记 1.txt'}]);
    assert.match(await local.nth(1).getAttribute('aria-label'), /VS Code.*Diagram.svg/);
    await page.evaluate(() => { window.__E2E__.holdApp = true; });
    await local.nth(1).press('Enter');
    assert.equal(await local.first().getAttribute('aria-disabled'),'true');
    await local.first().evaluate(el => el.click());
    assert.deepEqual((await apps()).slice(launches+1),[{app_id:'vscode',path:'/repo/a/Diagram.svg'}]);
    await page.evaluate(() => { window.__E2E__.holdApp = false; window.__E2E__.finishApp(false); });
    await cards.getByRole('status').getByText(zh ? /请先查看主机桌面/ : /Check the Host desktop/).waitFor();
    await choose.nth(1).press('ArrowDown');
    await menu.getByRole('menuitem',{name:zh ? '在文件管理器中显示' : 'Reveal in file manager'}).press('Enter');
    assert.match(await local.first().getAttribute('aria-label'), /VS Code/);
    assert.equal(await cards.getByRole('status').count(),0);
    assert.deepEqual((await apps()).slice(launches+2),[{app_id:'file-manager',path:'/repo/a/Diagram.svg'}]);
    assert.equal(await reads(),requests);
    const beforeExpansion = await rpcCount();
    if (process.env.RSI_WEB_REPORT) {
      await page.screenshot({path:join(process.env.RSI_WEB_REPORT,'presented-files-'+locale+'.png')});
    }
    await more.press('Enter');
    await previews.nth(4).waitFor();
    assert.match(await previews.nth(4).textContent(),/Summary.pdf/);
    assert.equal(await previews.count(),6);
    assert.equal(await local.count(),6);
    const retiredLaunch = await local.nth(4).elementHandle();
    const retiredPreview = await previews.nth(4).elementHandle();
    await choose.nth(4).press('ArrowDown');
    const retiredChoice = await code.elementHandle();
    await code.press('Escape');
    assert.equal(await rpcCount(),beforeExpansion);
    const width = await page.evaluate(() => document.documentElement.clientWidth);
    assert.ok(await cards.evaluate((el,width) => el.getBoundingClientRect().right <= width + 1,width));
    await more.press('Space');
    await previews.nth(4).waitFor({state:'detached'});
    for (const target of [retiredPreview,retiredLaunch,retiredChoice]) await target.evaluate(el => el.click());
    assert.equal(await rpcCount(),beforeExpansion);
    const beforeTree = await page.evaluate(() => window.__E2E__.rpcLog.filter(entry => entry.path.includes('/files/tree/')).length);
    await previews.first().press('Enter');
    await page.waitForFunction(() => window.__E2E__.rpcLog.some(entry => entry.path.includes('/files/read-lines/') &&
      entry.req?.input.path === new TextEncoder().encode('Notes/笔记 1.txt').toHex()));
    assert.equal(await page.evaluate(() => window.__E2E__.rpcLog.filter(entry => entry.path.includes('/files/tree/')).length),beforeTree);
    await page.locator('#rsi-inspector .rsi-file-viewer .rsi-inline-preview:not([hidden])').waitFor();
    const watching = () => page.evaluate(() => Array.from(window.__E2E__.fileWatches, r => r.input.path));
    assert.deepEqual(await watching(), ['Notes/笔记 1.txt']);
    await page.locator('#rsi-inspector [aria-controls^="rsi-file-navigator"]').click();
    assert.deepEqual(await watching(), ['Notes/笔记 1.txt','']);
    await page.locator('#rsi-inspector [data-action="close-inspector"]').click();
    assert.deepEqual(await watching(), []);

  } finally {
    page.off('request', observe);
    await page.evaluate(previous => {
      window.__toolProbe?.remove();
      window.__E2E__.controller.store.setState(s => ({...s,...previous}));
    }, previous);
  }
}

async function checkCompactQueue(page, locale, touchTargets) {
  await page.setViewportSize({width:390, height:240});
  await page.evaluate(async () => {
    const {controller} = window.__E2E__;
    await controller.selectSession('usage-fixture');
    controller.store.setState(s => ({...s, queue:{...s.queue, items:Array.from({length:10}, (_, i) => ({
      slot_id:'item'+i, accepted_control_seq:2+i, message_id:'ask'+i, preview:'Queue row '+i,
    }))}}));
  });
  const prompt = page.locator('textarea[name=prompt]');
  await prompt.fill('Review the draft. '.repeat(40));
  const check = async button => {
    await button.evaluate(el => el.scrollIntoView({block:'center', behavior:'instant'}));
    await touchTargets(button, 1);
  };
  const rows = page.locator('[data-queue-slot]');
  for (const button of [rows.first(), rows.last()]) {
    await check(button);
    await button.tap();
    await page.locator('.rsi-queue-dialog').waitFor();
    await page.keyboard.press('Escape');
    await page.locator('.rsi-queue-dialog').waitFor({state:'detached'});
  }
  if (process.env.RSI_WEB_REPORT) await page.screenshot({path:join(process.env.RSI_WEB_REPORT,'queue-short-'+locale+'.png')});
  await check(page.locator('[data-action=send-prompt]'));
}

async function checkCompactGoal(page, locale, touchTargets) {
  const prompt = page.locator('textarea[name="prompt"]');
  await prompt.fill('/goal');
  await page.getByRole('option',{name:/\/goal\b/}).tap();
  const goal = page.getByRole('region',{name:locale === 'en' ? 'Goal' : '目标', exact:true});
  const input = goal.getByRole('textbox');
  const rounds = goal.getByRole('spinbutton');
  const start = goal.getByRole('button',{name:locale === 'en' ? 'Start goal' : '启动目标'});
  assert(await start.isDisabled());
  await touchTargets(goal.locator('textarea, input, button:visible'), 4);
  await input.fill('Check the report');
  await input.press('Shift+Enter');
  assert.equal(await input.inputValue(), 'Check the report\n');
  await rounds.fill('3');
  await rounds.dispatchEvent('keydown', {key:'Enter',isComposing:true});
  assert(await start.isEnabled());
  await page.setViewportSize({width:320,height:267});
  await goal.scrollIntoViewIfNeeded();
  await touchTargets(goal.locator('textarea, input, button:visible'), 4);
  const composer = page.locator('.rsi-composer');
  const box = await goal.boundingBox();
  const column = await composer.boundingBox();
  assert.deepEqual([box.x,box.width], [column.x,column.width]);
  assert(await goal.evaluate(el => el.scrollWidth <= el.clientWidth));
  if (process.env.RSI_WEB_REPORT) await page.screenshot({path:join(process.env.RSI_WEB_REPORT,'goal-touch-'+locale+'.png')});
  const send = page.locator('[data-action="send-prompt"]');
  await send.scrollIntoViewIfNeeded();
  await touchTargets(send, 1);
  assert.equal(await rounds.inputValue(), '3');
  await rounds.press('Escape');
  assert(await goal.isHidden());
  assert(await prompt.evaluate(el => el === document.activeElement));
  await page.setViewportSize({width:390,height:844});
}

async function checkTouchDeliveries(page, locale) {
  await page.evaluate(() => {
    const {controller} = window.__E2E__;
    const {entries,activeSessionRunning,viewMode} = controller.store.getSnapshot();
    const original = controller.turnResult;
    const turnId = 'touch-delivery';
    controller.turnResult = turn => turn === turnId ? {admitted_ms:0,end:{status:'completed',at_ms:2200}}
      : original.call(controller,turn);
    window.__E2E__.restoreTouchDelivery = () => {
      controller.turnResult = original;
      controller.store.setState(s => ({...s,entries,activeSessionRunning,viewMode}));
    };
    controller.store.setState(s => ({...s,viewMode:'chat',activeSessionRunning:false,entries:[
      {id:'touch-ask',turnId,role:'user',text:'The review file'},
      {id:'touch-present',turnId,role:'tool',toolName:'present',text:'',
        toolResult:{is_error:false,content:[],value:{presented:{version:1,files:[
          {path_hex:new TextEncoder().encode('docs/review.md').toHex(),description:'Notes',length:1},
        ]}}}},
      {id:'touch-answer',turnId,role:'assistant',text:'Review available.'},
    ]}));
  });
  try {
    const card = page.locator('.rsi-delivery');
    const target = page.locator('[data-action=toggle-turn-fold]');
    await card.waitFor();
    const bg = () => card.evaluate(el => getComputedStyle(el).backgroundColor);
    const color = await bg();
    await card.locator('.rsi-delivery-card').hover();
    assert.equal(await bg(),color,'touch does not leave a highlighted file');
    const {height,width} = await target.boundingBox();
    assert(height>=44 && width>=(await card.boundingBox()).width-1, JSON.stringify({height,width}));
    const name = await target.getAttribute('aria-label');
    assert.match(name,locale==='en' ? /Completed in 2s · 1 step/ : /已完成.*2.* · 1 步/);
    assert.equal(await target.getAttribute('title'),name);
    assert.equal(await target.textContent(), name.split(' · ')[0]);
    const expanded = await target.getAttribute('aria-expanded');
    for (const open of [expanded==='false',expanded==='true']) {
      await target.tap();
      assert.equal(await target.getAttribute('aria-expanded'),String(open));
      assert(await target.evaluate(el=>document.activeElement===el));
    }
    if (process.env.RSI_WEB_REPORT) await page.screenshot({path:join(process.env.RSI_WEB_REPORT,'delivery-touch-'+locale+'.png')});
  } finally {
    await page.evaluate(() => {
      window.__E2E__.restoreTouchDelivery();
      delete window.__E2E__.restoreTouchDelivery;
    });
  }
}

async function checkWorkDetails(page, locale) {
  const panel = page.locator('[data-action=toggle-session-panel]');
  const previous = await page.evaluate(() => {
    const {store, preferences} = window.__E2E__.controller;
    const {entries, liveEntries, viewMode, activeSessionRunning} = store.getSnapshot();
    const display = preferences.displayStore.getSnapshot();
    preferences.setDisplay('transcript_view', 'detailed');
    store.setState(s => ({...s, viewMode:'chat', activeSessionRunning:true, entries:[
      {role:'user',id:'inspect',text:'Check the notes.'},
      {role:'assistant',id:'explain',text:'Reading the notes.',reasoning:'Check the project folder'},
      {role:'tool',id:'notes',text:'Contents',toolName:'read'},
      {role:'assistant',id:'answer',text:'Ready.'},
    ].map(entry => ({...entry,turnId:'inspect'}))}));
    return {entries, liveEntries, viewMode, activeSessionRunning, display};
  });
  const initiallyOpen = await panel.getAttribute('aria-expanded') === 'true';
  const button = mode => page.locator('[data-fold-mode="'+mode+'"]');
  try {
    for (const width of [320,390]) {
      await page.setViewportSize({width,height:844});
      const layout = await page.locator(".rsi-topbar").evaluate(header => {
        const centers = [".rsi-conversation-identity h1", '[data-action="conversation-actions"]',
          '[data-action="toggle-session-panel"]', '[role="tab"]'].map(selector => {
          const el = header.querySelector(selector);
          const {x, y, height, width} = el.getBoundingClientRect();
          return {y:y + height / 2, hit:el.contains(document.elementFromPoint(x + width / 2, y + height / 2))};
        });
        return {centers, height:header.offsetHeight,
          sameBackground:getComputedStyle(header).backgroundColor === getComputedStyle(document.querySelector(".rsi-pane-main")).backgroundColor};
      });
      const [title, actions, panelToggle, tab] = layout.centers;
      assert(layout.centers.every(control => control.hit) && layout.height === 76 &&
        layout.sameBackground && actions.y === title.y && panelToggle.y === title.y &&
        tab.y > title.y, JSON.stringify(layout));
    }
    const more = page.locator('[data-action="conversation-actions"]');
    const open = page.locator('[data-action="open-inspector"]');
    assert.equal(await open.getAttribute('aria-controls'), 'rsi-inspector');
    assert.equal(await open.getAttribute('aria-label'), locale === 'en' ? 'Workspace Inspector' : '工作区检查器');
    await panel.focus();
    await page.keyboard.press("Tab");
    assert(await more.evaluate(el => el === document.activeElement));
    await page.keyboard.press("Tab");
    assert(await open.evaluate(el => el === document.activeElement));
    await open.press("Enter");
    assert(await open.isHidden());
    if (await page.locator('#rsi-inspector-selected[data-dock-strip-tab^="document:file-"]').count()) {
      await page.locator("#rsi-inspector :is(iframe, .rsi-inline-preview):visible").first().waitFor({timeout:3000});
    }
    assert(await page.locator('[data-action="close-inspector"]').evaluate(el => el === document.activeElement));
    await page.keyboard.press("Escape");
    assert(await open.evaluate(el => el === document.activeElement));
    await page.keyboard.press("Tab");
    assert(await page.locator('.rsi-topbar [role="tab"][aria-selected="true"]').evaluate(el => el === document.activeElement));
    const mcpReads = () => page.evaluate(() => window.__E2E__.rpcLog.filter(({path}) =>
      path.endsWith('/mcp-configuration/status/1/read')).length);
    const before = await mcpReads();
    if (await panel.getAttribute('aria-expanded') === 'false') await panel.click();
    const details = page.locator('[data-action=session-details]');
    assert.equal(await details.getAttribute('aria-expanded'), 'false');
    assert.equal(await mcpReads(), before);
    await details.press('Enter');
    assert.equal(await details.getAttribute('aria-expanded'), 'true');
    assert.equal(await mcpReads(), before + 1);
    const fold = page.locator('[data-action=toggle-turn-fold]');
    await button('detailed').waitFor();
    assert.equal(await button('detailed').getAttribute('aria-pressed'), 'true');
    assert.equal(await fold.count(), 0);
    await page.locator('[data-entry-id=notes]').waitFor();
    if (process.env.RSI_WEB_REPORT) await page.screenshot({path:join(process.env.RSI_WEB_REPORT,'work-details-'+locale+'.png')});
    await button('standard').press('Enter');
    assert.equal(await fold.getAttribute('aria-expanded'),'false');
    assert.equal(await page.locator('[data-entry-id=notes]').count(), 0);
    assert.equal(await page.locator('.rsi-turn-fold-preview').innerText(), 'Check the project folder');
    await button('compact').press('Space');
    assert.equal(await page.locator('.rsi-turn-fold-preview').count(), 0);
    await button('verbose').click();
    assert.equal(await fold.count(), 0);
    await button('detailed').click();
    if (!initiallyOpen) await panel.click();
    await page.evaluate(() => {
      const {store, preferences} = window.__E2E__.controller;
      store.setState(s => ({...s,activeSessionRunning:false}));
      preferences.setDisplay('folded_replies','final');
    });
    assert.equal(await page.locator('[data-entry-id=explain]').count(),0);
    await page.evaluate(() => window.__E2E__.controller.preferences.setDisplay('folded_replies','all'));
    await page.locator('[data-entry-id=explain]').waitFor();

    await page.evaluate(() => window.__E2E__.controller.store.setState(s => ({...s,
      liveEntries:[{role:'assistant',id:'assistant-current',effectId:'current',turnId:'now',streaming:true,text:'Start'}],
      entries:Array.from({length:200}, (_,i) => [
        {role:'user',id:'ask-'+i,turnId:'work-'+i,text:'Prompt '+i},
        {role:'assistant',id:'reply-'+i,turnId:'work-'+i,text:'Reply '+i,reasoning:'Inspect '+i},
      ]).flat(),
    })));
    const transcript = page.locator('.rsi-transcript');
    const top = page.locator('button[data-turn-key="turn:work-0"]');
    const bottom = page.locator('button[data-turn-key="turn:work-199"]');
    await transcript.evaluate(el => el.scrollTop = 0);
    await top.press('Enter');
    const original = await top.elementHandle();
    const reply = page.locator('[data-entry-id=assistant-current]');
    await reply.waitFor({state:'detached'});
    const update = text => page.evaluate(value => window.__E2E__.controller.store.setState(s => ({
      ...s,liveEntries:[{...s.liveEntries[0],text:value}],
    })), text);
    await update('Updated offscreen');
    assert(await top.isVisible());
    await transcript.evaluate(el => { el.focus(); el.scrollTop = el.scrollHeight; });
    await bottom.waitFor();
    await reply.getByText('Updated offscreen').waitFor();
    const retained = await transcript.evaluate(async el => {
      const {setLocale,localeStore} = await import('/document/assets/kernel/i18n.js');
      const original = localeStore.getSnapshot();
      const settle = () => new Promise(done => requestAnimationFrame(() => requestAnimationFrame(() => done())));
      setLocale(original === 'en' ? 'zh-CN' : 'en');
      try {
        await settle();
        const copy = el.querySelector('[data-entry-id=reply-198] .rsi-entry-actions button');
        copy.focus({preventScroll:true});
        el.scrollTop -= 490;
        await settle();
        return document.activeElement === copy;
      } finally {
        setLocale(original);
        el.focus();
        el.scrollTop = el.scrollHeight;
      }
    });
    assert(retained, 'scrolling replaced a translated control in a mounted reply');
    const atEnd = () => page.waitForFunction(() => {
      const el = document.querySelector('.rsi-transcript');
      return el.scrollHeight - el.scrollTop - el.clientHeight <= 1;
    });
    await atEnd();
    await transcript.evaluate(el => new Promise(done => {
      el.addEventListener('scroll', () => done(), {once:true});
      el.scrollTop -= 490;
    }));
    await transcript.evaluate(el => {
      // Append before dispatch of the scroll event for the return to the bottom.
      el.scrollTop = el.scrollHeight;
      const text = 'Updated offscreen\n\n' + 'Another paragraph\n\n'.repeat(48);
      window.__E2E__.controller.store.setState(s => ({...s,liveEntries:[{...s.liveEntries[0],text}]}));
    });
    await atEnd();
    await top.waitFor({state:'detached'});
    await transcript.evaluate(el => el.scrollTop = 0);
    await top.waitFor();
    assert.equal(await original.evaluate(el => el.isConnected),false);
    assert.equal(await top.getAttribute('aria-expanded'),'true');
    await original.dispose();
  } finally {
    await page.evaluate(({display,...state}) => {
      const {store,preferences} = window.__E2E__.controller;
      store.setState(s => ({...s,...state}));
      for (const [key,value] of Object.entries(display)) preferences.setDisplay(key,value);
    }, previous);
  }
}

async function checkUsageControls(context, origin, locale) {
  const page = await context.newPage();
  try {
    await page.setViewportSize({width:390, height:844});
    await page.goto(origin + '/workbench');
    await page.waitForFunction(() => window.__E2E__?.controller.preferences.store.getSnapshot().version);
    await page.setViewportSize({width:1600, height:900});
    const panel = page.locator('[data-action=toggle-session-panel]');
    const activityReads = () => page.evaluate(() => window.__E2E__.activityReads.map(s => s.aborted));
    await page.waitForFunction(() => document.querySelector('[data-action=toggle-session-panel]')?.getAttribute('aria-expanded') === 'true');
    await page.evaluate(() => {
      window.__E2E__.activityReads = [];
      return window.__E2E__.controller.selectSession("usage-fixture");
    });
    assert.deepEqual(await activityReads(), [false], 'one inspection covers the initially visible turn');
    await page.setViewportSize({width:390, height:844});
    await page.waitForFunction(() => document.querySelector('[data-action=toggle-session-panel]')?.getAttribute('aria-expanded') === 'false');
    assert.deepEqual(await activityReads(), [true], 'closing the panel releases the pending inspection');
    const dock = page.locator('[data-slot="conversation.composer.dock"]');
    const activity = dock.locator('[data-composer-stat="activity"]');
    const usage = dock.locator('[data-composer-stat="usage"]');
    const turn = page.locator('[data-action="turn-usage"]');
    const popup = page.locator('.rsi-stat-popup:popover-open');
    const reads = () => page.evaluate(() => window.__E2E__.rpcLog.filter(c =>
      c.path.includes('/session/metrics/') || c.path.includes('/conversation-history/')).length);
    await activity.getByRole('button').waitFor();
    await turn.waitFor();
    for (const width of [320,390]) {
      await page.setViewportSize({width,height:844});
      const readings = await dock.locator("button").evaluateAll(buttons => {
        const size = matchMedia("(pointer:coarse)").matches ? 44 : 24;
        return buttons.map(button => {
          const box = button.getBoundingClientRect();
          const icon = button.querySelector("svg");
          const label = button.querySelector("span");
          const extra = label?.querySelector("span")?.getBoundingClientRect();
          const text = label?.getBoundingClientRect();
          return {
            symbol:icon?.dataset.icon ?? "context",
            fits:box.width >= size && box.height >= size && box.left >= 0 && box.right <= innerWidth &&
              box.bottom <= innerHeight && icon?.getBoundingClientRect().width === 14 &&
              button.contains(document.elementFromPoint(box.x + box.width / 2,box.y + box.height / 2)),
            readable:!label || (label.clientWidth > 44 && !!extra &&
              (extra.right <= text.right + 0.5 && extra.bottom <= text.bottom + 0.5 ||
               innerWidth === 320 && extra.top >= text.bottom - 0.5) &&
              button.getAttribute("aria-label").includes(label.textContent)),
          };
        });
      });
      assert.deepEqual(readings, ["gauge","tokens","context"].map(symbol => ({symbol,fits:true,readable:true})));
      if (process.env.RSI_WEB_REPORT) await page.screenshot({path:join(process.env.RSI_WEB_REPORT,'readings-'+width+'-'+locale+'.png')});
    }
    const outcomes = page.locator('.rsi-turn-outcome');
    assert.deepEqual(await outcomes.allTextContents(), locale === 'en'
      ? ['Completed', 'Completed in 1s'] : ['已完成', '已完成，用时 1 秒']);
    assert.equal(await page.locator('.rsi-turn-fold-toggle').count(),0);
    assert.equal(await turn.count(),1);
    assert.match(await turn.getAttribute('aria-label'), /120/);
    assert.equal(await turn.getAttribute('title'), await turn.getAttribute('aria-label'));
    assert.equal(await turn.evaluate(node => node.closest('.rsi-entry-actions')?.parentElement.dataset.entryId), 'assistant-two/a');
    assert.equal(await turn.locator('span').isVisible(), false);
    await page.setViewportSize({width:1440, height:900});
    await turn.locator('span').waitFor();
    assert.match(await turn.innerText(), /120/);
    await page.waitForFunction(() => window.__E2E__.activityReads.length === 2);
    assert.equal(await panel.getAttribute('aria-expanded'), 'true');
    assert.deepEqual(await activityReads(), [true, false], 'reopening reads the current roster');
    await page.setViewportSize({width:390, height:844});
    await turn.locator('span').waitFor({state:'hidden'});
    assert.match(await activity.innerText(), /40 (?:tok\/s|Token\/秒)/);
    assert.equal(await usage.textContent(), locale === "en" ? "240 tokens · 80% cached" : "240 Token · 命中 80%");
    await page.setViewportSize({width:320,height:260});
    const cardClose = page.locator('.rsi-surface-strip').getByRole('button',{name:/Workspace A Card$/});
    await cardClose.focus();
    assert(await cardClose.evaluate(el => {
      const box = el.getBoundingClientRect();
      const reader = el.closest('.rsi-transcript');
      return reader?.clientHeight >= box.height && reader.scrollHeight > reader.clientHeight &&
        document.activeElement === el && el.contains(document.elementFromPoint(box.x + box.width/2, box.y + box.height/2));
    }), 'A keyboard user can reach the workspace card in the short transcript');
    if (process.env.RSI_WEB_REPORT) await page.screenshot({path:join(process.env.RSI_WEB_REPORT,'short-card-'+locale+'.png')});
    await page.setViewportSize({width:390,height:844});
    const initial = await reads();
    const checkReadings = async (scroll = false) => {
      assert(await popup.evaluate((el, scroll) => {
        const readings = el.querySelector("dl");
        if (scroll) readings.scrollTop = readings.scrollHeight;
        const rect = el.getBoundingClientRect();
        const hit = node => {
          const {x,y,width,height} = node.getBoundingClientRect();
          return node.contains(document.elementFromPoint(x + width/2, y + height/2));
        };
        return Math.min(rect.left, rect.top, innerWidth - rect.right, innerHeight - rect.bottom) >= 11.5 &&
          (scroll || (readings.scrollHeight === readings.clientHeight && hit(readings.querySelector("dd")))) &&
          readings.scrollWidth === readings.clientWidth && hit(el.querySelector("button")) && hit(readings.lastElementChild);
      }, scroll), "usage readings and Close stay visible and hittable");
    };
    const bounds = async (scrollTurn = false) => {
      for (const size of [{width:320,height:260}, page.viewportSize()]) {
        await page.setViewportSize(size);
        await page.locator('[data-session-panel]').waitFor({state:size.width === 1440 ? 'visible' : 'hidden'});
        if (scrollTurn) await turn.evaluate(button => {
          const transcript = button.closest(".rsi-transcript");
          transcript.scrollTop = transcript.scrollHeight;
        });
        await checkReadings(true);
        if (process.env.RSI_WEB_REPORT && size.width === 320 && !scrollTurn) {
          await page.screenshot({path:join(process.env.RSI_WEB_REPORT,'short-usage-'+locale+'.png')});
        }
      }
    };
    for (const button of [activity.getByRole("button"), usage.getByRole("button")]) {
      await button.click();
      assert.equal(await button.getAttribute("aria-expanded"), "true");
      assert(await popup.locator("button").evaluate(el => el === document.activeElement));
      await button.click();
      assert.equal(await button.getAttribute("aria-expanded"), "false");
      assert.equal(await popup.count(), 0);
    }
    await turn.click();
    assert(await popup.locator("button").evaluate(el => el === document.activeElement));
    await turn.press("Enter");
    assert.equal(await turn.getAttribute("aria-expanded"), "false");
    assert.equal(await popup.count(), 0);
    await turn.press("Enter");
    await popup.waitFor();
    assert.match(await popup.evaluate(el => getComputedStyle(el).backgroundColor), /^rgb\(/, "opaque readings");
    await bounds(true);
    assert.deepEqual(await popup.locator('dd').allTextContents(),["120","100","80","20","4","80%"]);
    if (process.env.RSI_WEB_REPORT) await page.screenshot({path:join(process.env.RSI_WEB_REPORT,'turn-usage-'+locale+'.png')});
    await page.keyboard.press('Escape');
    await popup.waitFor({state:'hidden'});
    assert(await turn.evaluate(el => el === document.activeElement));
    await activity.getByRole("button").click();
    await bounds();
    assert.deepEqual(await popup.locator('dd').allTextContents(),locale === "en"
      ? ["2","2","40 tok/s","1400 ms","200 ms"]
      : ["2","2","40 Token/秒","1400 毫秒","200 毫秒"]);
    await usage.getByRole("button").click();
    assert.equal(await activity.getByRole("button").getAttribute("aria-expanded"), "false");
    assert(await popup.locator("button").evaluate(el => el === document.activeElement));
    await bounds();
    assert.equal(await popup.count(),1);
    assert.equal((await popup.locator('dd').allTextContents())[0],"240");
    await page.mouse.click(5,150);
    await popup.waitFor({state:'hidden'});
    const mode = value => page.evaluate(value =>
      window.__E2E__.controller.preferences.setDisplay("performance_usage",value),value);
    await mode('compact');
    assert.equal(await turn.count(),0);
    assert.equal(await activity.getByRole("button").count(),0);
    assert.equal(await usage.getByRole("button").count(),0);
    const meter = dock.locator('[data-composer-stat="context"] [data-context-meter]');
    assert.equal(await dock.getByRole("button").count(),1);
    assert(await meter.isVisible());
    assert.doesNotMatch(await usage.innerText(),/240/);
    assert.match(await usage.innerText(), /80%/);
    assert.match(await activity.innerText(), /40 (?:tok\/s|Token\/秒)/);
    assert.equal(await reads(), initial);
    assert.deepEqual(await page.evaluate(() => {
      const last = window.__E2E__.rpcLog.findLast(c => c.req?.namespace === "rsi.client" && c.req.parent === "display");
      return [last?.req.fields,localStorage.getItem("rsi.transcript.usage")];
    }), [{performance_usage:"compact"},null]);
    if (process.env.RSI_WEB_REPORT) await page.screenshot({path:join(process.env.RSI_WEB_REPORT,'compact-usage-'+locale+'.png')});
    await mode('detailed');
    await turn.waitFor();
    assert.equal(await reads(),initial);
    await usage.getByRole("button").press("Enter");
    const lifecycle = await usage.getByRole("button").evaluate(old => {
      const details = document.querySelector(".rsi-stat-popup");
      const slots = window.__E2E__.slots.forGeneration("extended", "extended");
      const replace = (id, order) => slots.register({
        slot:"conversation.composer.dock", id, order, render(host) { host.textContent = "Workspace " + id; },
      });
      const removePeer = replace("activity", 0);
      const peer = details.matches(":popover-open");
      removePeer();
      window.__E2E__.removeStat = replace("usage", 1);
      const dismissed = !details.matches(":popover-open") && !details.hasChildNodes();
      old.click();
      return {peer, dismissed, reopened:details.matches(":popover-open"), expanded:old.ariaExpanded};
    });
    assert.deepEqual(lifecycle, {peer:true, dismissed:true, reopened:false, expanded:"false"});
    assert.equal(await usage.count(), 1);
    assert.equal(await usage.textContent(), "Workspace usage");
    assert.equal(await activity.getByRole('button').count(),1);
    await page.evaluate(() => window.__E2E__.removeStat());
    await usage.getByRole("button").waitFor();
    await page.setViewportSize({width:1440,height:900});
    await page.locator('[data-session-panel][data-mode=docked]').waitFor();
    await meter.click();
    const contextUsage = page.locator('[data-panel-section="context"]');
    const totals = page.locator('[data-panel-section="usage"]');
    await totals.waitFor();
    assert.match(await contextUsage.innerText(), /100 \/ 8,192 \(1%\)/);
    assert.deepEqual(await totals.locator(".rsi-session-panel-val").allTextContents(), ["200","40","8","160"]);
    assert.equal(await totals.locator("h3").textContent(), locale === "en" ? "Session token usage" : "会话用量");
    if (process.env.RSI_WEB_REPORT) await page.screenshot({path:join(process.env.RSI_WEB_REPORT,'context-'+locale+'.png')});
    await meter.click();
    assert.equal(await reads(), initial, "opening panel details reuses the existing meter reading");
    await page.evaluate(() => {
      const folder = document.querySelector('[data-action=session-details]');
      folder.focus();
      const {controller} = window.__E2E__;
      controller.store.setState(s => ({...s,liveEntries:[{id:'live',role:'assistant',text:'Working',streaming:true}]}));
      controller.store.setState(s => ({...s,liveEntries:[]}));
      if (!folder.isConnected || document.activeElement !== folder) throw Error('Streaming replaced the focused panel control');
    });
    await activity.getByRole('button').click();
    await bounds();
    if (process.env.RSI_WEB_REPORT) await page.screenshot({path:join(process.env.RSI_WEB_REPORT,'session-activity-'+locale+'.png')});
    const inspections = (await activityReads()).length;
    const nextTurn = async turns => {
      await page.evaluate(count => {
        window.__E2E__.completedTurns = count;
        window.__E2E__.controller.store.setState(s => ({...s, lastTerminalTurn:String(count)}));
      }, turns);
      await usage.getByRole("button").filter({hasText:String(turns * 120)}).waitFor();
    };
    const activeButton = await activity.getByRole("button").elementHandle();
    const closeButton = await popup.getByRole("button").elementHandle();
    const activation = await activeButton.evaluateHandle(button => button.onclick);
    const symbol = await activeButton.evaluateHandle(button => button.querySelector("svg"));
    await nextTurn(3);
    assert.ok(await activeButton.evaluate((node, previous) => node.onclick === previous, activation),
      "a new reading rebound a mounted button");
    assert.ok(await activeButton.evaluate((node, previous) => previous && node.querySelector("svg") === previous, symbol),
      "the mounted gauge must survive new readings");
    assert.equal(await popup.count(), 1, "receiving a new Session reading must not dismiss the open breakdown");
    assert.equal(await closeButton.evaluate(node => node === document.activeElement), true);
    assert.equal(await popup.locator("dd").first().textContent(), "3");
    await page.keyboard.press("Escape");
    assert.equal(await activeButton.evaluate(node => node === document.activeElement), true);
    assert.equal((await activityReads()).length, inspections + 1, "a later turn refreshes the visible activity");
    assert.equal(await reads(), initial + 1, "a later turn also refreshes the meter");
    await usage.getByRole("button").press("Enter");
    assert.equal(await popup.locator("dd").first().textContent(), "360");
    await page.setViewportSize({width:390, height:844});
    await nextTurn(4);
    assert.equal(await popup.locator("dd").first().textContent(), "480");
    assert.equal(await reads(), initial + 2, "refreshing an open breakdown reuses the Session metrics");
    if (process.env.RSI_WEB_REPORT) await page.screenshot({path:join(process.env.RSI_WEB_REPORT,'updated-usage-'+locale+'.png')});
    await page.keyboard.press("Escape");
    await turn.press("Enter");
    await nextTurn(5);
    assert.equal(await popup.locator("dd").first().textContent(), "120", "a completed Turn keeps its exact total");
    await page.keyboard.press("Escape");
    await page.evaluate(() => window.__E2E__.controller.store.setState(s => ({
      ...s, entries: [
        ...Array.from({length:150}, (_,i) => [
          {role:"user",id:"ask-"+i,turnId:"old-"+i,text:"Prompt "+i},
          {role:"assistant",id:"answer-"+i,turnId:"old-"+i,text:"Reply "+i},
        ]).flat(), ...s.entries,
      ],
    })));
    const transcript = page.locator(".rsi-transcript");
    await transcript.evaluate(el => el.scrollTop = el.scrollHeight);
    await turn.press("Enter");
    await popup.waitFor();
    await checkReadings();
    const previousTurn = await turn.elementHandle();
    await transcript.evaluate(el => el.scrollTop = 0);
    await turn.waitFor({state:"detached"});
    assert.equal(await popup.count(),0,"an unmounted Turn cannot retain its usage dialog");
    assert.equal(await page.locator(".rsi-stat-popup").evaluate(el => el.hasChildNodes()),false);
    assert.equal(await previousTurn.evaluate(el => el.ariaExpanded),"false");
    assert(await transcript.evaluate(el => el === document.activeElement && el.scrollTop === 0));
    await previousTurn.dispose();
    const landed = await transcript.evaluate(async el => {
      el.scrollTop = el.scrollHeight;
      for (let i = 0; i < 4; i++) await new Promise(requestAnimationFrame);
      const rect = el.querySelector('[data-action="turn-usage"]')?.getBoundingClientRect();
      const viewport = el.getBoundingClientRect();
      return {
        remaining: el.scrollHeight - el.clientHeight - el.scrollTop,
        visible: !!rect && rect.top >= viewport.top && rect.bottom <= viewport.bottom,
      };
    });
    assert(landed.visible && Math.abs(landed.remaining) <= 1, JSON.stringify(landed));
    await turn.press("Enter");
    await popup.waitFor();
    assert.equal(await popup.locator("dd").first().textContent(), "120");
    await page.evaluate(() => window.__E2E__.controller.selectSession("sess_b"));
    await popup.waitFor({state:'hidden'});
    await usage.waitFor({state:'hidden'});
    assert.equal(await turn.count(),0);

    await page.setViewportSize({width:1600,height:900});
    await page.evaluate(() => {
      const state = window.__E2E__;
      state.metricPages = [{through:1024}, {through:2048,ready:new Promise(resolve => state.resumeMetrics = resolve)}, {through:3072}];
      return state.controller.selectSession("usage-fixture");
    });
    const details = page.locator('[data-action=session-details]');
    await details.waitFor();
    const metrics = () => page.evaluate(() => window.__E2E__.rpcLog.filter(c =>
      c.path.endsWith('/session/metrics/1/read') && c.req.target === 'usage-fixture').length);
    await page.waitForFunction(() => window.__E2E__.metricPages.length === 2);
    const first = await metrics();
    await page.waitForFunction(() => window.__E2E__.controller.store.getSnapshot().sessionModelUnavailableReason === "from meter");
    assert.equal(await page.evaluate(() => window.__E2E__.rpcLog.filter(c =>
      c.path.endsWith('/session/model-selection/1/read') && c.req.target === 'usage-fixture').length), 0);
    assert.equal(await usage.isVisible(), false, "a partial scan must not expose a subset as the total");
    await details.press('Enter');
    await contextUsage.waitFor();
    assert.equal(await metrics(), first + 1, "opening details must resume a partial metrics scan");
    if (process.env.RSI_WEB_REPORT) await page.screenshot({path:join(process.env.RSI_WEB_REPORT,'metrics-partial-'+locale+'.png')});
    await details.press('Enter');
    await page.evaluate(() => window.__E2E__.resumeMetrics());
    await page.evaluate(() => new Promise(requestAnimationFrame));
    assert.equal(await metrics(), first + 1, "collapsed details stop after the current read");
    await details.press('Enter');
    await totals.waitFor();
    assert.deepEqual(await totals.locator(".rsi-session-panel-val").allTextContents(), ["500","100","20","400"]);
    assert.equal(await metrics(), first + 3, "resume until the last bounded page");
    assert(await details.evaluate(el => el === document.activeElement));
    if (process.env.RSI_WEB_REPORT) await page.screenshot({path:join(process.env.RSI_WEB_REPORT,'metrics-final-'+locale+'.png')});
    await details.press('Enter');
    await details.press('Enter');
    assert.equal(await metrics(), first + 3, "completed readings are reused");
  } finally { await page.close(); }
}

async function checkDraftLabels(page, locale) {
  const input = page.locator('textarea[name="prompt"]');
  const bar = page.locator('.rsi-composer-tokens');
  const paths = Array.from({length:24}, (_, i) => '@src/name-' + i + '.ts');
  await input.fill(paths.join(' ') + ' ');
  assert.equal(await bar.getByRole('button').count(), paths.length);
  const first = bar.getByRole('button').first();
  const target = await first.boundingBox();
  assert(target.width >= 44 && target.height >= 44);
  const result = await bar.evaluate(el => {
    const editor = document.querySelector('textarea[name="prompt"]');
    const observer = new MutationObserver(() => {});
    observer.observe(el, {attributes:true, childList:true, subtree:true, characterData:true});
    for (let i=0; i<20; i++) {
      editor.value += 'x';
      editor.dispatchEvent(new InputEvent('input', {data:'x', bubbles:true}));
    }
    const changes = observer.takeRecords().length;
    observer.disconnect();
    return {changes, height:el.offsetHeight, items:el.childElementCount, scrollable:el.scrollWidth > el.clientWidth};
  });
  assert.equal(result.changes, 0);
  assert(result.scrollable && result.height <= 60 && result.items === paths.length);
  const send = page.locator('[data-action=send-prompt]');
  for (const control of [input, send]) {
    assert(await control.evaluate(el => {
      const r = el.getBoundingClientRect();
      return el.contains(document.elementFromPoint(r.x + r.width / 2, r.y + r.height / 2));
    }));
  }
  if (process.env.RSI_WEB_REPORT) await page.screenshot({path:join(process.env.RSI_WEB_REPORT,'draft-labels-'+locale+'.png')});
  await bar.getByRole('button').last().press('Enter');
  assert(await input.evaluate(el => document.activeElement === el));
  assert.equal(await input.inputValue(), paths.slice(0,-1).join(' ') + ' ' + 'x'.repeat(20));
  await input.fill('  $lint-fast $lint @"src/a.ts" end');
  await bar.locator('[data-skill-pill=lint] button').tap();
  assert.equal(await input.inputValue(), '  $lint-fast @"src/a.ts" end');
  await bar.locator('[data-reference-pill=file] button').tap();
  assert.equal(await input.inputValue(), '  $lint-fast end');

  await input.fill('');
  await page.evaluate(() => window.__E2E__.bridge.drop({
    phase:'drop', entries:[{path:'src/some name.txt'}, {path:'bad"name.txt'}, {path:'src/second.ts'}],
  }));
  assert.equal(await input.inputValue(), '@"src/some name.txt" @src/second.ts ');
  assert.equal(await bar.getByRole('button').count(), 2);
  assert(await page.evaluate(() => Boolean(window.__E2E__.controller.store.getSnapshot().lastError)));
  await page.evaluate(() => window.__E2E__.controller.clearError());
  await input.fill('');
  assert(await bar.isHidden());
}

async function checkPromptRecall(page) {
  const input = page.locator('textarea[name="prompt"]');
  await input.fill('');
  const rpcCount = await page.evaluate(() => {
    const {controller,rpcLog} = window.__E2E__;
    controller.store.setState(s => ({...s, entries:[
      {id:'one', factSeq:1, role:'user', text:'Oldest @readme.md'},
      {id:'two', factSeq:2, role:'user', text:'[map.png]\nLine 1\nLine 2', promptText:'Line 1\nLine 2'},
      {id:'three', factSeq:3, role:'assistant', text:'Response'},
      {id:'four', factSeq:4, role:'user', text:'Line 1\nLine 2'},
      {id:'five', factSeq:5, role:'user', text:'[image.png]', promptText:''},
      {id:'six', factSeq:6, role:'user', text:'  '},
      {id:'seven', role:'user', text:'Sending'},
    ]}));
    return rpcLog.length;
  });
  await input.focus();
  await input.dispatchEvent('keydown', {key:'ArrowUp', isComposing:true});
  await input.dispatchEvent('keydown', {key:'ArrowUp', keyCode:229});
  await input.press('Shift+ArrowUp');
  await input.press('ArrowDown');
  assert.equal(await input.inputValue(), '');
  await input.press('ArrowUp');
  assert.equal(await input.inputValue(), 'Line 1\nLine 2');
  await input.evaluate(el => el.setSelectionRange(1, 4));
  await input.press('ArrowUp');
  assert.equal(await input.inputValue(), 'Line 1\nLine 2');
  await input.evaluate(el => el.setSelectionRange(el.value.length, el.value.length));
  await input.press('ArrowUp');
  assert.equal(await input.inputValue(), 'Oldest @readme.md');
  assert.equal(await page.locator('.rsi-token-file').count(), 1);
  await input.press(process.platform === 'darwin' ? 'Meta+z' : 'Control+z');
  assert.equal(await input.inputValue(), 'Line 1\nLine 2');
  assert.equal(await page.locator('.rsi-token-file').count(), 0);
  await input.press(process.platform === 'darwin' ? 'Meta+Shift+z' : 'Control+Shift+z');
  assert.equal(await input.inputValue(), 'Oldest @readme.md');
  assert.equal(await page.locator('.rsi-token-file').count(), 1);
  await input.press(process.platform === 'darwin' ? 'Meta+z' : 'Control+z');
  assert.equal(await input.inputValue(), 'Line 1\nLine 2');
  await input.evaluate(el => el.setSelectionRange(el.value.length, el.value.length));
  await input.press('ArrowDown');
  assert.equal(await input.inputValue(), 'Line 1\nLine 2', 'undo ends browsing');
  await input.fill('');
  await input.press('ArrowUp');
  await page.evaluate(() => window.__E2E__.controller.store.setState(s => ({...s,
    entries:[...s.entries, {id:'eight', factSeq:8, role:'user', text:'Newly arrived'}],
  })));
  await input.press('ArrowDown');
  assert.equal(await input.inputValue(), 'Newly arrived');
  await input.press('ArrowDown');
  assert.equal(await input.inputValue(), '');
  await input.press('ArrowUp');
  await input.press('End');
  await input.press('!');
  await input.press('ArrowUp');
  assert.equal(await input.inputValue(), 'Newly arrived!');
  assert.equal(await page.evaluate(() => window.__E2E__.rpcLog.length), rpcCount);
  await input.fill('');
}

async function checkUserMessage(page, locale, scale) {
  const prefix = locale === 'en' ? 'Review the sample credentials' : '请检查示例凭据';
  const sample = 'ghp_' + 'a'.repeat(36);
  const password = 'example-password';
  await page.evaluate(text => {
    window.__E2E__.controller.store.setState(s => ({
      ...s, entries: [{id:'masked-only', role:'user', text}],
    }));
  }, sample);
  const only = page.locator('[data-entry-id="masked-only"] .rsi-entry-body');
  assert.equal(await page.locator('[data-entry-id="masked-only"] time').count(), 0);
  assert.equal(await only.evaluate(body => [...body.childNodes].filter(node => node.nodeType === Node.TEXT_NODE).length), 0);
  const reveal = only.getByRole('button');
  assert.equal(await reveal.getAttribute('aria-label'), locale === 'en' ? 'Show credential' : '显示凭据');
  const token = only.locator('.rsi-secret-node');
  await page.evaluate(() => document.fonts.ready);
  const initial = await token.boundingBox();
  await reveal.press('Enter');
  assert.equal(await only.textContent(), sample);
  assert.deepEqual(await token.boundingBox(), initial);
  assert(await reveal.evaluate(button => button === document.activeElement));
  await reveal.press('Enter');
  assert.equal((await only.textContent()).includes(sample), false);
  const choices = page.getByRole('tablist', {name:locale === 'en' ? 'Conversation views' : '会话视图'});
  await choices.getByRole('tab').last().click();
  const summary = page.locator('[data-entry-id="masked-only"] button[aria-expanded]');
  assert.equal(await summary.innerText(), (locale === 'en' ? 'USER' : '用户') + '\n…');
  await choices.getByRole('tab').first().click();
  await page.evaluate(text => {
    window.__E2E__.controller.store.setState(s => ({
      ...s, entries: [{id:'quoted-mask', role:'user', text}],
    }));
  }, `> ${sample}\n\n${sample}`);
  const quoted = page.locator('[data-entry-id="quoted-mask"] .rsi-entry-body');
  assert.equal((await quoted.innerHTML()).includes(sample), false);
  const quote = quoted.locator('blockquote');
  const answer = quoted.locator('.rsi-user-body-text');
  const eye = quote.locator('.rsi-mask-toggle');
  await eye.press('Enter');
  assert.equal(await quote.textContent(), sample);
  assert.equal((await answer.textContent()).includes(sample), false);
  await eye.press('Enter');
  assert.equal((await quoted.textContent()).includes(sample), false);
  if (scale === 1) {
    await quoted.screenshot({path: join(process.env.RSI_WEB_REPORT, 'quoted-' + locale + '.png')});
  }
  const text = `  ${prefix}
${sample}
https://operator:${password}@example.invalid  `;
  await page.evaluate(text => {
    window.__E2E__.controller.store.setState(state => ({
      ...state, entries: [{ id: 'mask', role: 'user', text }],
    }));
  }, text);
  const article = page.locator('[data-entry-id="mask"]');
  const controls = article.locator('.rsi-mask-toggle');
  assert.equal(await controls.count(), 2);
  assert.equal((await article.innerHTML()).includes(sample), false);
  assert.equal((await article.innerHTML()).includes(password), false);
  if (scale === 1) {
    const viewport = page.viewportSize();
    for (const [width, height] of [[1440, 900], [390, 844]]) {
      await page.setViewportSize({ width, height });
      await page.waitForFunction(compact => window.__E2E__.app.dock.store.getSnapshot().isCompactViewport === compact, width < 768);
      assert(await article.evaluate(el => el.scrollWidth <= el.clientWidth));
      await article.screenshot({ path: join(process.env.RSI_WEB_REPORT, 'masked-' + locale + '-' + width + '.png') });
    }
    await page.setViewportSize(viewport);
  }
  await controls.first().click();
  assert.equal(await controls.first().getAttribute('aria-pressed'), 'true');
  const firstToggle = await controls.first().elementHandle();
  await choices.getByRole('tab').last().click();
  assert(await firstToggle.evaluate(el => el.isConnected && el.getAttribute('aria-pressed') === 'true'),
    'switching to Trajectory must retain a shared user message and its disclosure');
  const record = article.getByRole('button', {name: new RegExp(prefix)});
  assert.equal(await record.getAttribute('aria-expanded'), 'false');
  assert.equal(await record.innerText(), (locale === 'en' ? 'USER' : '用户') + '\n' + prefix + '…');
  assert(await controls.first().isHidden());
  await record.press('Enter');
  assert.equal(await record.getAttribute('aria-expanded'), 'true');
  assert(await controls.first().isVisible());
  await record.press('Space');
  assert(await controls.first().isHidden());
  assert(await record.evaluate(el => el === document.activeElement));
  const filter = page.getByRole('searchbox', {name:locale === 'en' ? 'Filter trajectory records' : '筛选轨迹记录'});
  assert.equal(await filter.count(), 1);
  await filter.fill('NEEDLE');
  assert(await article.isHidden());
  assert(await firstToggle.evaluate(el => !el.isConnected && el.getAttribute('aria-pressed')==='false'));
  await firstToggle.evaluate(el=>el.click());
  assert(await firstToggle.evaluate(el=>el.getAttribute('aria-pressed')==='false'));
  assert(await page.getByText(locale === 'en' ? 'No matching records' : '没有匹配的记录', {exact:true}).isVisible());
  await page.evaluate(() => {
    window.__E2E__.controller.store.setState(state => ({ ...state, liveEntries: [
      {id:'live-filter', role:'assistant', text:'**Still running**: [status](https://example.invalid/private)\n\n```js\nlet x = 1;\n```', reasoning:'the needle', streaming:true},
      {id:'tool-filter', role:'tool', text:'', toolName:'read', toolResult:{content:[{type:'text',text:'another needle'}]}},
    ] }));
  });
  assert(await page.locator('[data-entry-id="live-filter"]').isVisible());
  assert.equal(await page.locator('[data-entry-id="live-filter"] .rsi-record-toggle span').last().innerText(),
    'Still running: status let x = 1;');
  const toolOutput = page.locator('[data-entry-id="tool-filter"] pre');
  assert.equal(await toolOutput.count(), 0, 'filtering must leave the tool output disclosure unmounted');
  assert(await page.locator('[data-entry-id="tool-filter"]').isVisible());
  assert(await filter.evaluate(el => el === document.activeElement));
  await filter.fill('.*[');
  assert(await page.locator('[data-entry-id="tool-filter"]').isHidden());
  await page.evaluate(() => {
    window.__E2E__.controller.store.setState(state => ({ ...state, entries: [
      {id:'older-filter', role:'user', text:'look for .*['}, ...state.entries,
    ] }));
  });
  assert(await page.locator('[data-entry-id="older-filter"]').isVisible());
  assert(await article.isHidden());
  await filter.fill('');
  assert(await firstToggle.evaluate(el => el.isConnected && el.getAttribute('aria-pressed') === 'true'));
  await filter.fill('another needle');
  await choices.getByRole('tab').first().click();
  assert(await filter.isHidden());
  assert(await article.isVisible());
  assert(await controls.first().isVisible());
  await choices.getByRole('tab').last().click();
  assert.equal(await filter.inputValue(), '');
  await choices.getByRole('tab').first().click();
  assert(await firstToggle.evaluate(el => el.isConnected && el.getAttribute('aria-pressed') === 'true'));
  await page.evaluate(() => {
    const store = window.__E2E__.controller.store;
    store.setState(state => ({ ...state, liveEntries: [
      { id: 'live-proof', role: 'assistant', text: 'stream probe', streaming: true },
    ] }));
  });
  assert.equal(await page.getByText('stream probe', {exact:true}).count(), 1);
  assert.equal(await controls.first().getAttribute('aria-pressed'), 'true');
  await page.evaluate(() => {
    const store = window.__E2E__.controller.store;
    store.setState(state => ({ ...state, liveEntries: [],
      entries: [...state.entries, { id: 'settled-proof', role: 'assistant', text: 'stream probe' }],
    }));
  });
  assert.equal(await page.getByText('stream probe', {exact:true}).count(), 1);
  assert.equal((await article.textContent()).includes(sample), true);
  assert.equal((await article.innerHTML()).includes(password), false);
  await page.evaluate(locale => {
    window.__E2E__.controller.store.setState(state => ({
      ...state, entries: [...state.entries, {
        id: 'reply', role: 'assistant',
        text: locale === 'en' ? 'Both values use recognized credential formats.' : '这两个值均符合可识别的凭据格式。',
      }],
    }));
  }, locale);
  assert.equal(await controls.first().getAttribute('aria-pressed'), 'true');
  await controls.first().click();
  const copy = article.locator('.rsi-copy-message');
  await copy.focus();
  await copy.press('Enter');
  assert.equal(await page.evaluate(() => window.__E2E__.copied), text);
  assert.equal(await copy.getAttribute('aria-label'), locale === 'en' ? 'Copied' : '已复制');
  assert(await copy.evaluate(el => el === document.activeElement && !!el.querySelector('[data-icon="check"]')));
  await page.locator('textarea[name="prompt"]').focus();
}

async function checkTranscriptAnchor(page) {
  const offsets = await page.evaluate(() => {
    const store = window.__E2E__.controller.store;
    const transcript = document.querySelector(".rsi-transcript");
    const rows = prefix => Array.from({length:40}, (_, i) => ({
      id:prefix+i, role:"user", text:"Prompt " + i, turnId:prefix+i,
    }));
    const entries = rows("own-");
    const positions = [];
    for (const inherited of [false, true]) {
      const inheritedEntries = inherited ? rows("parent-") : [];
      store.setState(s => ({...s, entries, inheritedEntries, liveEntries:[], viewMode:"chat",
        earlierHistoryBefore:1, loadingEarlierHistory:false}));
      const key = inherited ? "parent-6" : "own-6";
      const offset = () => transcript.querySelector('[data-entry-id="' + key + '"]').getBoundingClientRect().top -
        transcript.getBoundingClientRect().top;
      transcript.scrollTop += offset() + 6;
      positions.push(offset());
      for (const viewMode of ["trajectory", "chat"]) {
        store.setState(s => ({...s, viewMode}));
        positions.push(offset());
      }
      store.setState(s => ({...s, loadingEarlierHistory:true}));
      store.setState(s => ({...s, inheritedEntries:[...rows("earlier-"), ...inheritedEntries],
        loadingEarlierHistory:false, earlierHistoryBefore:null}));
      positions.push(offset());
    }
    store.setState(s => ({...s, entries:[], inheritedEntries:[]}));
    return positions;
  });
  for (const top of offsets) assert(Math.abs(top + 6) <= 1, "shared row moved across tabs: " + offsets);
}

async function checkTrajectoryWindow(page) {
  await page.evaluate(() => {
    const entries = Array.from({length:300}, (_,i) => ({
      id:'log-'+i, role:'assistant', text:(i < 24 ? 'Group A' : 'Group B')+' '+i,
    }));
    entries[1] = {id:'log-1', role:'tool', toolName:'read', text:'Group A tool result'};
    const store = window.__E2E__.controller.store;
    store.setState(s => ({...s,entries,liveEntries:[],viewMode:'trajectory'}));
  });
  const filter = page.locator('input[type=search][aria-controls=rsi-conversation-transcript]');
  const records = page.locator('.rsi-transcript .rsi-entry');
  await filter.fill('Group A');
  assert.equal(await records.count(),24);
  const record = page.locator('[data-entry-id=log-0] .rsi-record-toggle');
  const tool = page.locator('[data-entry-id=log-1] .rsi-tool-result');
  await record.click();
  await tool.locator('summary').click();
  const output = await tool.getByText('Group A tool result',{exact:true}).elementHandle();
  await filter.fill('Group B');
  assert(await records.count() < 100, 'a long filtered list keeps a virtual window');
  assert.equal(await record.count(),0);
  assert.equal(await output.evaluate(el => el.isConnected),false);
  await filter.fill('Group A');
  assert.equal(await record.getAttribute('aria-expanded'),'true');
  assert(await tool.evaluate(el => el.open));
  await tool.getByText('Group A tool result',{exact:true}).waitFor();
  const live = page.locator('[data-entry-id=tail-test]');
  const update = text => page.evaluate(text => {
    const store = window.__E2E__.controller.store;
    store.setState(s => ({...s,liveEntries:text ? [
      {id:'tail-test',role:'assistant',streaming:true,text},
    ] : []}));
  }, text);
  await update('Group A draft');
  assert.equal(await records.count(),25);
  await update('Group A final');
  assert.match(await live.textContent(),/Group A final/);
  await update('Group B hidden');
  assert.equal(await live.count(),0);
  assert.equal(await records.count(),24);
  assert(await tool.evaluate(el => el.open));
  await update('');
  await filter.fill('');
  assert(await records.count() < 100);
  await page.evaluate(() => window.__E2E__.controller.store.setState(s => ({...s,entries:[],viewMode:'chat'})));
}

async function checkLiveReasoning(page, locale, touch) {
  const viewport = page.viewportSize();
  if (!touch) await page.setViewportSize({width:1440,height:900});
  const original = await page.evaluateHandle(() => {
    const {store, preferences} = window.__E2E__.controller;
    const {entries,liveEntries,activeSessionRunning,viewMode} = store.getSnapshot();
    const {transcript_view, collapse_timing} = preferences.displayStore.getSnapshot();
    preferences.setDisplay("transcript_view","verbose");
    preferences.setDisplay("collapse_timing","completion");
    return {entries,liveEntries,activeSessionRunning,viewMode,transcript_view,collapse_timing};
  });
  const update = (reasoning,settled = false) => page.evaluate(({reasoning,settled}) => {
    const reply = {id:"draft",turnId:"test-reasoning",role:"assistant",text:"Report ready.",reasoning};
    window.__E2E__.controller.store.setState(s => ({
      ...s,viewMode:"chat",activeSessionRunning:!settled,
      entries:settled ? [reply] : [],liveEntries:settled ? [] : [{...reply,streaming:true}],
    }));
  }, {reasoning,settled});
  const row = page.locator('[data-entry-id="draft"]');
  const details = row.locator('.rsi-reasoning');
  const summary = details.locator('summary');
  const preview = summary.locator('.rsi-reasoning-preview');
  const body = details.locator('.rsi-reasoning-body');
  try {
    await update(" \n");
    assert.equal(await details.count(),0);
    await update("**Checking notes**");
    assert.equal(await details.count(),1,"streaming reasoning must be available");
    assert.equal(await summary.innerText(),locale === "en" ? "Think" : "思考");
    assert.equal(await body.count(),0);
    await update("**Checking notes**\nFirst paragraph.\n\nNext");
    assert.equal(await preview.innerText(),"Checking notes");
    await update("**Checking notes**\nFirst paragraph.\n\nNext\nMore");
    assert.equal(await preview.innerText(),"Next");
    const target = await summary.boundingBox();
    assert(target.height >= (touch ? 44 : 24));
    const shot = async name => {
      if (process.env.RSI_WEB_REPORT) await page.screenshot({path:join(process.env.RSI_WEB_REPORT,
        'reasoning-'+name+'-'+locale+(touch ? '-touch' : '')+'.png')});
    };
    await shot('closed');
    if (touch) await summary.tap();
    else await summary.press("Enter");
    await body.waitFor();
    assert.equal(await body.locator("strong").innerText(), "Checking notes");
    await summary.focus();
    const control = await summary.elementHandle();
    await update("**Corrected**\nNotes ready.");
    assert.equal(await body.locator("strong").innerText(),"Corrected");
    await page.evaluate(() => window.__E2E__.controller.preferences.setDisplay("transcript_view","detailed"));
    await update("**Settled**\nThe report is ready.",true);
    assert(await control.evaluate(el => document.activeElement === el),"settlement displaced reasoning focus");
    assert.equal(await details.count(),1);
    assert.equal(await body.locator("strong").innerText(),"Settled");
    assert.equal(await row.locator(".rsi-entry-body").innerText(),"Report ready.");
    assert.equal(await row.locator(".rsi-entry-actions").count(),1);
    await shot('open');
    await summary.press("Space");
    await body.waitFor({state:"detached"});
    assert.equal(await preview.innerText(),"Settled");
    await page.evaluate(() => window.__E2E__.controller.preferences.setDisplay("transcript_view","compact"));
    assert(await preview.isHidden());
    await details.evaluate(el => {
      el.open = true;
      window.__E2E__.controller.store.setState(s => ({
        ...s,entries:[{...s.entries[0],reasoning:undefined}],
      }));
    });
    await page.waitForFunction(() => !document.querySelector('[data-entry-id="draft"] .rsi-reasoning'));
    await update("   \n",true);
    assert.equal(await details.count(),0);
    assert.equal(await page.locator('[data-action="toggle-turn-fold"]').count(),0);
  } finally {
    await original.evaluate(({transcript_view,collapse_timing,...previous}) => {
      const {store, preferences} = window.__E2E__.controller;
      store.setState(s => ({...s,...previous}));
      preferences.setDisplay("transcript_view",transcript_view);
      preferences.setDisplay("collapse_timing",collapse_timing);
    });
    await original.dispose();
    if (!touch) await page.setViewportSize(viewport);
  }
}

async function checkStreamingMarkdown(page) {
  const observed = await page.evaluate(async () => {
    const {renderSafeMarkdown, renderedMarkdownPrefix} = await import('/document/assets/plugins/markdown.js');
    const store = window.__E2E__.controller.store;
    const prefix = '# Heading\r\n\n```js\r\nanswer()\r\n```\r\n';
    const append=window.__E2E__.textStream();
    function show(text, reasoning = '') {
      const textCursor=append(text);
      store.setState(state => ({...state, viewMode:'chat', liveEntries:[
        {id:'stream-markdown',role:'assistant',streaming:true,text,reasoning,textCursor},
      ]}));
      return document.querySelector('[data-entry-id="stream-markdown"] .rsi-entry-body');
    }
    const divider = () => document.querySelector(".rsi-inherited-divider");
    if (divider()) throw Error("A fresh transcript mounted inherited history");
    store.setState(state => ({...state, inheritedEntries:[{id:"parent",role:"user",text:"Parent request"}]}));
    const separator = divider();
    if (!separator?.getAttribute("aria-label") ||
        !separator.previousElementSibling.querySelector('[data-entry-id="parent"]')) {
      throw Error("Inherited entries must precede their labelled separator");
    }
    const initial = show(prefix);
    const controls = new MutationObserver(() => {});
    for (const element of document.querySelectorAll('[data-action="earlier-history"], .rsi-inherited-divider, .rsi-trajectory-filter')) {
      controls.observe(element, {attributes:true, childList:true, subtree:true, characterData:true});
    }
    const heading = initial.firstElementChild;
    const copy = initial.querySelector('button');
    copy.focus();
    let replaced = 0;
    let mismatch = null;
    let text = prefix;
    const fresh = document.createElement('div');
    for (const char of '- **one**\r\n- two\n\nRead [this](https://example.invalid/)\n```\npartial\n```') {
      text += char;
      const body = show(text);
      renderSafeMarkdown(fresh,text,() => {});
      if (body.innerHTML !== fresh.innerHTML) mismatch ??= text;
      if (body.firstElementChild !== heading) replaced++;
    }
    const focused = document.activeElement === copy;
    if (focused) copy.click();
    const copied = window.__E2E__.copied;
    const previous = show(text).lastElementChild;
    const sameAfterReasoning = show(text,'new reasoning').lastElementChild === previous;
    const rewritten = 'Corrected snapshot\n\n- replacement';
    renderSafeMarkdown(fresh,rewritten,() => {});
    const reset = show(rewritten).innerHTML === fresh.innerHTML;
    const opening = '```js\r\n';
    const open = show(opening).querySelector('pre code');
    const openCopy = open?.closest('.rsi-md-codeblock')?.querySelector('button');
    openCopy?.focus();
    let fence = opening;
    let fenceReplacements = 0;
    const copies = [];
    for (const [fragment, expected] of [
      ['one\r', 'one\r'], ['\n', 'one\n'], ['two\r\n\r\n', 'one\ntwo\n\n'],
      ['`', 'one\ntwo\n\n`'], ['`', 'one\ntwo\n\n``'], ['`', 'one\ntwo\n'],
      ['   \r\nAfter', 'one\ntwo\n'],
    ]) {
      fence += fragment;
      const live = show(fence);
      renderSafeMarkdown(fresh, fence, () => {});
      if (fresh.innerHTML !== live.innerHTML) mismatch ??= fence;
      if (open !== live.querySelector('pre code') || openCopy !== document.activeElement) fenceReplacements++;
      if (openCopy) {
        openCopy.click();
        copies.push(window.__E2E__.copied === expected);
      }
    }
    const fenceStable = {fenceReplacements, copies};
    for (const prefix of ['', '### ', '- ', 'Previous\n* ']) {
      let line = prefix + '[First](https://example.invalid/)';
      const first = show(line).querySelector('a');
      first.focus();
      for (const char of ' extra **content** and [Next](https://example.invalid/next)\r\n') {
        line += char;
        const live = show(line);
        renderSafeMarkdown(fresh, line, () => {});
        if (fresh.innerHTML !== live.innerHTML) mismatch ??= line;
        if (first !== document.activeElement || first !== live.querySelector('a')) {
          throw Error("An inline append replaced the focused link");
        }
      }
    }
    let bullets = '- [First](https://example.invalid/)\r\n';
    const listLink = show(bullets).querySelector('li a');
    listLink.focus();
    for (const char of '* **two**\r\n- three\n\nNext') {
      bullets += char;
      const live = show(bullets);
      renderSafeMarkdown(fresh, bullets, () => {});
      if (fresh.innerHTML !== live.innerHTML) mismatch ??= bullets;
      if (listLink !== document.activeElement || listLink !== live.querySelector('li a')) {
        throw Error("Appending a list item replaced an earlier focused link");
      }
    }
    const header = 'Name | State | Left | Right\r\n:--- | :--: | --- | ---:\r\n';
    const firstRow = '[One](https://example.invalid/) | **ready** | `a\\|b` | 12\r\n';
    let tableSource = '';
    let firstLink;
    let newLinks = 0;
    for (const char of header + firstRow + '| Two |\\| |\r\nThree | done | A | B | extra\n') {
      tableSource += char;
      const live = show(tableSource);
      renderSafeMarkdown(fresh, tableSource, () => {});
      if (fresh.innerHTML !== live.innerHTML) mismatch ??= tableSource;
      if (tableSource === header + firstRow) {
        firstLink = live.querySelector('td a');
        firstLink?.focus();
      } else if (firstLink && (firstLink !== live.querySelector('td a') || firstLink !== document.activeElement)) newLinks++;
    }
    const table = show(tableSource).querySelector('table');
    const tableResult = table && {
      heads: [...table.querySelectorAll('th')].map(th => [th.scope, getComputedStyle(th).textAlign]),
      rows: [...table.tBodies[0].rows].map(row => [...row.cells].map(cell => cell.textContent)),
      preview: renderedMarkdownPrefix(table, 25), wideFocusable: table.parentElement.tabIndex === 0,
      focused: firstLink === document.activeElement, newLinks,
    };
    const ended = show(tableSource + '# Next').lastElementChild?.textContent;
    const invalid = !show('One | Two\n--- | --- | ---\nA | B').querySelector('table');
    for (const source of ['First\n| :- |\nonly\n\nNext', 'A | B\n-|:-:\n1\n> quoted',
      'A | B\n-|-\n#literal | B\n---\n', '- item\nFirst | Second\n-|:-\nA | B',
      'A | B\n-|-\na | b\n- tail\n* two\n```js\ncode\n```\n- next',
      '- x\n- y\n# Title\n* z\n\n- end', 'Read\nStatus\n:- |--\nNext']) {
      for (let i = 1; i <= source.length; i++) {
        const prefix = source.slice(0, i);
        renderSafeMarkdown(fresh, prefix, () => {});
        if (show(prefix).innerHTML !== fresh.innerHTML) mismatch ??= prefix;
      }
    }
    const quoted = show('A | B\n-|-\nx | y\n> quote');
    const endsAtQuote = quoted.querySelectorAll('tbody tr').length === 1 && quoted.lastElementChild.matches('blockquote') && quoted.lastElementChild.textContent === 'quote';
    const controlMutations = controls.takeRecords().length;
    controls.disconnect();
    if (divider() !== separator) throw Error("Streaming replaced the inherited history separator");
    const {assistantEntryId, LiveTurnReconciler} = await import('/document/assets/models/model-live.js');
    const entries = store.getSnapshot().entries;
    for (const [effect, final] of [['kept',prefix], ['revised','Final replacement']]) {
      const live = new LiveTurnReconciler();
      const id = assistantEntryId('turn',effect);
      live.applyLiveSnapshot({id, after_seq:1, effect_id:effect,turn_id:'turn',status:{state:'streaming'},content:{text:prefix,reasoning:''}},0);
      store.setState(state => ({...state, entries:[], liveEntries:live.visibleLiveMessages()}));
      const button = document.querySelector('.rsi-entry-assistant .rsi-md-codebar button');
      button.focus();
      store.setState(state => ({...state,liveEntries:[],entries:[
        {id,role:'assistant',turnId:'turn',effectId:effect,text:final,factSeq:3},
      ]}));
      const row = document.querySelector('[data-entry-id="'+id+'"]');
      if (!row.querySelector('.rsi-entry-actions')) throw Error('Missing settled reply actions');
      if (final === prefix && document.activeElement !== button) throw Error('Settlement replaced the focused Copy button');
      if (final !== prefix && (button.isConnected || row.querySelector('.rsi-entry-body').textContent !== final))
        throw Error('Settlement kept obsolete text');
    }
    store.setState(state => ({...state, entries, liveEntries:[], inheritedEntries:[]}));
    if (divider() || document.querySelector('[data-entry-id="parent"]')) throw Error("Inherited rows outlived their session");
    return {replaced, focused, copied, sameAfterReasoning, mismatch, reset, fenceStable, tableResult, ended, invalid, endsAtQuote, controlMutations};
  });
  assert.deepEqual(observed,{replaced:0, focused:true, copied:'answer()', sameAfterReasoning:true, mismatch:null, reset:true,
    fenceStable:{fenceReplacements:0,copies:Array(7).fill(true)}, tableResult:{
      heads:[['col','left'],['col','center'],['col','start'],['col','right']],
      rows:[['One','ready','a|b','12'],['Two','|','',''],['Three','done','A','B']],
      preview:'Name State Left Right One',wideFocusable:true,focused:true,newLinks:0,
    }, ended:'Next',invalid:true,endsAtQuote:true,controlMutations:0});
}

async function checkCodeFenceHighlights(page) {
  const result = await page.evaluate(async () => {
    const { streamMarkdown, renderSafeMarkdown } = await import('/document/assets/plugins/markdown.js');
    const { applyCssHighlights } = await import('/document/assets/primitives/syntax-highlight.js');
    const host = document.createElement('div');
    host.style.cssText = 'position:fixed;top:120vh;left:0;width:340px;background:var(--rsi-surface)';
    document.body.append(host);
    const paint = () => new Promise(done => requestAnimationFrame(() => requestAnimationFrame(done)));
    const tokens = kind => Array.from(CSS.highlights.get('rsi-md-' + kind) ?? []);
    const source = node => tokens('kw').filter(range => range.startContainer === node);
    try {
      const render = streamMarkdown(host, () => {});
      const append=window.__E2E__.textStream();
      const stream=text=>render(text,append(text));
      const prefix = '```typescript\nconst n = 1;\nret';
      stream(prefix);
      const text = host.querySelector('pre code').firstChild;
      await paint();
      const offscreen = source(text).length;
      host.style.top = '0';
      await paint();
      const [first] = source(text);
      stream(prefix + 'urn n;\r');
      const growing = source(text).map(r => text.substringData(r.startOffset, r.endOffset - r.startOffset));
      stream(prefix + 'urn n;\r\n```');
      const stable = first && first === source(text)[0] && text.data === 'const n = 1;\nreturn n;';
      const other = document.createElement('section');
      host.append(other);
      renderSafeMarkdown(other, '```js\nlet x = 1;\n```\n```unknown\nlet y\n```\n```ts\nconst ' + 'x'.repeat(1000) + '\n```');
      await paint();
      const counts = [...other.querySelectorAll('pre code')].map(code => source(code.firstChild).length);
      const paintPane = () => applyCssHighlights([{ textNode:text, text:text.data, offset:0 }], 'ts');
      const firstPane = paintPane(), secondPane = paintPane();
      firstPane();
      const split = [...CSS.highlights.get('rsi-tok-kw')].filter(range => range.startContainer === text).length;
      secondPane();
      other.remove();
      const retained = source(text).length;
      render('Replaced');
      return { offscreen, growing, stable, counts, retained, split, released:source(text).length === 0 };
    } finally { host.remove(); }
  });
  assert.deepEqual(result, {offscreen:0, growing:['const', 'return'], stable:true, counts:[1,0,0], retained:2, split:2, released:true});
}

async function checkCodeBlockLayout(page) {
  const layout = await page.evaluate(() => {
    const store = window.__E2E__.controller.store;
    const language = 'language-'.repeat(64);
    const line = '0123456789'.repeat(90);
    store.setState(state => ({...state,entries:[{
      id:'wide-code', role:'assistant', text:['```'+language,line,'```'].join('\n'),
    }]}));
    const block = document.querySelector('[data-entry-id="wide-code"] .rsi-md-codeblock');
    const label = block.querySelector('.rsi-md-codebar > span');
    const button = block.querySelector('button');
    const pre = block.querySelector('pre');
    const rect = button.getBoundingClientRect();
    button.click();
    return {
      gap: parseFloat(getComputedStyle(label.parentElement).columnGap),
      separated: Math.round((rect.left - label.getBoundingClientRect().right) * devicePixelRatio)
        >= Math.round(12 * devicePixelRatio),
      clippedLabel: label.scrollWidth > label.clientWidth,
      wrappedSource: pre.scrollWidth <= pre.clientWidth + 1,
      buttonFits: rect.right <= innerWidth && rect.height >= 24,
      copied: window.__E2E__.copied === line,
    };
  });
  assert(layout.gap >= 12 && layout.separated && layout.clippedLabel && layout.wrappedSource && layout.buttonFits && layout.copied, JSON.stringify(layout));
}

async function checkReadingColumn(page) {
  const viewport = page.viewportSize();
  try {
    for (const width of [1920, 1440, 1040, 1024, 1023, 768, 767, 390]) {
      await page.setViewportSize({width, height:900});
      const sizes = await page.evaluate(async () => {
        // ResizeObserver updates the Session panel inset after the viewport changes.
        await new Promise(resolve => requestAnimationFrame(() => requestAnimationFrame(resolve)));
        const pane = document.querySelector('.rsi-pane-main');
        const transcript = pane.querySelector('.rsi-transcript');
        const reply = transcript.querySelector('[data-entry-id="wide-code"]').getBoundingClientRect();
        const composer = pane.querySelector('.rsi-composer').getBoundingClientRect();
        const panel = pane.querySelector('[data-session-panel][data-mode="docked"]')?.getBoundingClientRect();
        return {pane:pane.clientWidth, gutter:pane.clientWidth - transcript.clientWidth,
          text:reply.width, composer:composer.width, left:reply.left - composer.left,
          right:composer.right - reply.right, space:panel && panel.left - reply.right,
          start:composer.left - pane.getBoundingClientRect().left};
      });
      const preferred = Math.min(880, Math.max(680, sizes.pane * 0.64));
      const text = Math.min(sizes.pane - 64 - sizes.gutter, preferred);
      const composer = text + 32;
      assert(Math.abs(sizes.text - text) <= 1 && Math.abs(sizes.composer - composer) <= 1,
        JSON.stringify({width, ...sizes, expectedText:text, expectedComposer:composer}));
      assert(Math.abs(sizes.left - 16) <= 1 && Math.abs(sizes.right - 16) <= 1, JSON.stringify(sizes));
      if (sizes.space !== undefined) assert(sizes.space >= 40, JSON.stringify(sizes));
      if (width === 1440) {
        assert(sizes.space < 50, JSON.stringify(sizes));
        const handle = page.locator('.rsi-width-handle[data-side="left"]');
        const box = await handle.boundingBox();
        const x = Math.round(box.x + box.width / 2);
        const y = Math.round(box.y + box.height / 2);
        const value = async () => Number(await handle.getAttribute("aria-valuenow"));
        const original = await value();
        for (const selector of ['.rsi-width-handle[data-side="left"]', '.rsi-width-handle[data-side="right"]',
          '[data-action="send-prompt"]']) {
          assert(await page.locator(selector).evaluate(el => {
            const box = el.getBoundingClientRect();
            return el.contains(document.elementFromPoint(box.x + box.width / 2, box.y + box.height / 2));
          }), selector);
        }
        await page.mouse.move(x, y);
        await page.mouse.down();
        await page.mouse.move(x + 28, y, {steps:4});
        await page.mouse.up();
        assert.equal(await value(), original - 28);
        await page.mouse.down();
        await page.mouse.move(x + 48, y);
        await page.keyboard.press("Escape");
        await page.mouse.up();
        assert.equal(await value(), original - 28);
        await handle.press("Delete");
        assert.equal(await value(), original);
        assert(await handle.evaluate(el => el === document.activeElement));
      }
      if (width === 1920) assert(Math.abs(sizes.start * 2 + composer - sizes.pane) <= 8, JSON.stringify(sizes));
    }
    await page.setViewportSize({width:1440, height:900});
    await page.evaluate(() => {
      const columns = Array.from({length:10}, (_, i) => String(i));
      const text = [columns.join(" | "), columns.map(() => "---").join(" | "), columns.join(" | ")].join("\n");
      window.__E2E__.controller.store.setState(state => ({
        ...state, entries:[{id:"wide-table", role:"assistant", text}],
      }));
    });
    const table = page.locator('[data-entry-id="wide-table"] .rsi-md-table-wide');
    await table.locator("td").first().click();
    await table.press("ArrowRight");
    await page.waitForFunction(() => document.querySelector('[data-entry-id="wide-table"] .rsi-md-table-wide').scrollLeft > 0);
  } finally {
    await page.setViewportSize(viewport);
  }
}

async function checkAnswerActions(page, locale, crossMidnight = false) {
  const source = '**Answer** with [a link](https://example.invalid/)';
  await page.evaluate(() => window.__E2E__.controller.selectSession('sess_a'));
  await page.evaluate(source => window.__E2E__.controller.store.setState(state => ({
    ...state, entries: [
      { id: 'answer-one', role: 'assistant', text: 'Earlier reply', factSeq: 2,
        timestampMs: new Date(2020, 1, 3, 9, 4).getTime() },
      { id: 'question-two', role: 'user', text: 'Follow-up', timestampMs: new Date().setHours(10, 3, 0, 0) },
      { id: 'answer-two', role: 'assistant', text: source, turnId: 'turn-two', factSeq: 5,
        timestampMs: new Date().setHours(10, 5, 0, 0) },
    ],
  })), source);
  const old = page.locator('[data-entry-id="answer-one"]');
  const last = page.locator('[data-entry-id="answer-two"]');
  const userTime = page.locator('[data-entry-id="question-two"] .rsi-entry-actions > time:first-child');
  const answerTime = last.locator('.rsi-entry-actions > time:last-child');
  assert.equal(await userTime.textContent(), '10:03');
  assert.equal(await answerTime.textContent(), '10:05');
  assert.equal(await old.locator('time').textContent(), locale === 'en' ? '2020-2-3 09:04' : '2020年2月3日 09:04');
  if (crossMidnight) {
    await page.clock.fastForward(61000);
    assert.equal(await answerTime.textContent(), locale === 'en' ? '2026-12-31 10:05' : '2026年12月31日 10:05');
    const bubble = await page.locator('[data-entry-id="question-two"] .rsi-entry-body').boundingBox();
    const footer = await userTime.locator('..').boundingBox();
    assert(bubble.width < footer.width && Math.abs(bubble.x + bubble.width - footer.x - footer.width) <= 1);
  }
  const opacity = row => row.locator('.rsi-entry-actions').evaluate(node => getComputedStyle(node).opacity);
  await page.mouse.move(0, 0);
  const hover = await page.evaluate(() => matchMedia('(hover: hover)').matches);
  assert.equal(await opacity(old), hover ? '0' : '1');
  assert.equal(await opacity(last), '1');
  const earlierCopy = old.getByRole('button', { name: locale === 'en' ? 'Copy message' : '复制消息' });
  await earlierCopy.focus();
  assert.equal(await opacity(old), '1');
  const rating = last.getByRole('button', { name: locale === 'en' ? 'Helpful' : '有帮助', exact: true });
  assert.equal(await rating.getAttribute('aria-pressed'), 'false');
  await rating.click();
  const dialog = page.locator('dialog.rsi-feedback');
  const chips = dialog.getByRole('group').locator('button[aria-pressed]');
  assert.equal(await chips.count(),7);
  const task = dialog.locator('button[value="task-result"]');
  await task.click();
  assert.equal(await task.getAttribute("aria-pressed"),"true");
  await dialog.getByRole('textbox').fill('  Reviewed 界  ');
  if (process.env.RSI_WEB_REPORT) {
    await mkdir(process.env.RSI_WEB_REPORT, { recursive: true });
    await page.screenshot({path:join(process.env.RSI_WEB_REPORT, `feedback-${locale}-${hover ? 'pointer' : 'touch'}.png`)});
  }
  await dialog.locator('button[type="submit"]').click();
  await dialog.waitFor({state: 'detached'});
  assert.deepEqual(await page.evaluate(() => window.__E2E__.feedback.value),
    {rating:'positive', category:'task-result', note:'  Reviewed 界  '});
  assert.equal(await rating.getAttribute('aria-pressed'), 'true');
  await page.locator(".rsi-feedback-toast").waitFor();
  assert(await rating.evaluate(button => button === document.activeElement));
  const copy = last.getByRole('button', { name: locale === 'en' ? 'Copy message' : '复制消息' });
  await copy.click();
  assert.equal(await page.evaluate(() => window.__E2E__.copied), source);
  assert.equal(await old.locator('[data-action="fork-turn"]').count(), 0);
  assert.equal(await last.locator('[data-action="fork-turn"]').count(), 1);
  if (!hover) {
    const bounds = await copy.boundingBox();
    assert(bounds && bounds.width >= 44 && bounds.height >= 44);
  }
  if (process.env.RSI_WEB_REPORT) {
    await mkdir(process.env.RSI_WEB_REPORT, { recursive: true });
    await page.screenshot({ path: join(process.env.RSI_WEB_REPORT, `answer-actions-${locale}-${hover ? 'pointer' : 'touch'}.png`) });
  }
  await rating.click();
  await page.waitForFunction(() => window.__E2E__.feedback === null);
  assert.equal(await rating.getAttribute('aria-pressed'), 'false');
  await rating.click();
  await dialog.getByRole('textbox').fill('Keep this draft');
  await page.evaluate(() => { window.__E2E__.feedback = {version: 8, value: {rating:'negative'}}; });
  await dialog.locator('button[type="submit"]').click();
  await dialog.getByRole('status').getByText(locale === 'en' ? /Needs Work/ : /需改进/).waitFor();
  assert.equal(await dialog.getByRole('textbox').inputValue(), 'Keep this draft');
  assert.equal(await page.evaluate(() => window.__E2E__.feedback.version), 8);
  await dialog.locator('button[type="submit"]').click();
  await dialog.waitFor({state:'detached'});
  assert.deepEqual(await page.evaluate(() => window.__E2E__.feedback), {version:9, value:{rating:'positive', note:'Keep this draft'}});
  await last.getByRole('button', {name:locale === 'en' ? 'Needs Work' : '需改进'}).click();
  await dialog.getByRole('textbox').fill('Private draft');
  await page.evaluate(() => window.__E2E__.controller.selectSession('sess_b'));
  await dialog.waitFor({state:'detached'});
  assert.equal(await page.evaluate(() => window.__E2E__.feedback.value.note), 'Keep this draft');
  await page.evaluate(() => window.__E2E__.controller.selectSession('sess_a'));
  await page.locator('textarea[name="prompt"]').focus();
}

async function checkTeamIndicator(page, locale, compact) {
  const button = page.locator('.rsi-model-trigger');
  const indicator = button.locator('[data-slot="conversation.input.model.teamIcon"]');
  const team = async enabled => page.evaluate(enabled => {
    const entry = [...window.__E2E__.streams.values()].find(s => s.path.endsWith('/session/surface-observe/8/stream'));
    const cursor = {kind:'durable',control_seq:enabled ? 7 : 8,fact_seq:21};
    const value = {enabled, total:0, completed:0, tasks:[]};
    entry.handlers.onItem({target:entry.req.target,source:'projections',body:{
      cursor, entries:[{producer:'rsi.team.view',content:{kind:'value',value}}],
    }});
  }, enabled);
  await team(true);
  await indicator.locator('[data-icon="team"], [data-icon="agents-outline"]').waitFor();
  const badge = button.locator('.rsi-team-badge');
  assert.equal(await badge.textContent(), locale === 'en' ? 'Team' : '团队');
  assert.equal(await badge.isVisible(), await button.evaluate(el => el.clientWidth >= 86));
  assert.equal(await button.getAttribute('aria-describedby'), 'rsi-team-summary');
  assert.equal(await indicator.getAttribute('aria-hidden'), 'true');
  assert(await button.evaluate(el => el.scrollWidth <= el.clientWidth + 1));
  if (process.env.RSI_WEB_REPORT) await page.screenshot({
    path:join(process.env.RSI_WEB_REPORT, `team-indicator-${locale}-${compact ? "touch" : "desktop"}.png`),
  });
  const savedState = await page.evaluate(() => {
    const {store, setup} = window.__E2E__.controller;
    const {activeSessionRunning, sessionModelSelection, sessionModelUnavailableReason} = store.getSnapshot();
    const fallbackModel = setup.store.getSnapshot().configuredModels[0] ?? null;
    store.setState(s=>({
      ...s,
      activeSessionRunning:true,
      sessionModelUnavailableReason:null,
      sessionModelSelection:s.sessionModelSelection ?? (fallbackModel ? {model:fallbackModel, reasoning_effort:null} : null),
    }));
    return {activeSessionRunning, sessionModelSelection, sessionModelUnavailableReason};
  });
  await button.click();
  const menu = page.locator(".rsi-model-menu");
  await menu.locator("#rsi-team-summary").click();
  const change = menu.locator("[data-action=toggle-agent-team]");
  await menu.locator("[data-action=toggle-agent-team]:enabled").waitFor();
  await change.press("Space");
  const confirm = page.locator("dialog[open]").filter({has:page.locator("[data-action=confirm-disable-team]")});
  await confirm.waitFor({timeout:3000});
  assert(await menu.isHidden());
  assert(await confirm.locator('button[value="cancel"]').evaluate(el=>el===document.activeElement));
  await page.keyboard.press("Escape");
  await confirm.waitFor({state:"detached"});
  await page.waitForFunction(()=>document.activeElement?.dataset.action==="model-options");
  assert.equal(await button.locator('.rsi-team-badge').textContent(), locale === 'en' ? 'Team' : '团队');
  await page.evaluate(activeSessionRunning=>{
    window.__E2E__.controller.store.setState(s=>({...s,activeSessionRunning}));
  },savedState.activeSessionRunning);
  await button.focus();
  await page.evaluate(() => {
    const {slots} = window.__E2E__.app;
    slots.forGeneration("team@1", "team").register({
      id:"mode",slot:"conversation.input.model.teamIcon",order:0,
      render(host, ctx) {
        host.textContent = String(ctx.props.size);
        window.__teamIcon = ctx;
      },
    });
  });
  assert.equal(await indicator.textContent(), "16");
  assert(await button.evaluate(el => el === document.activeElement));
  await team(false);
  assert(await indicator.isHidden());
  assert.equal(await button.getAttribute('aria-describedby'), null);
  assert.equal(await page.evaluate(() => window.__teamIcon.isActionValid()), false);
  await page.evaluate(() => window.__E2E__.app.slots.discardGeneration("team@1"));
  assert(await badge.isHidden());
  await button.click();
  if (!await change.isVisible()) await menu.locator("#rsi-team-summary").click();
  await change.click();
  await page.keyboard.press("Escape");
  const command = page.locator(".rsi-team-command");
  await command.waitFor({timeout:3000});
  assert.equal(await command.textContent(), locale === 'en' ? 'Teamwork enabled' : '已开启团队协作');
  assert(await indicator.isHidden(), 'a receipt alone cannot change the saved mode');
  await command.getByRole("button").press("Enter");
  await command.waitFor({state:"detached"});
  assert(await page.locator('textarea[name=prompt]').evaluate(el => el === document.activeElement));
  await page.evaluate(({sessionModelSelection, sessionModelUnavailableReason}) => {
    window.__E2E__.controller.store.setState(s => ({...s, sessionModelSelection, sessionModelUnavailableReason}));
  }, savedState);
}

async function checkPlugins(page, locale, compact) {
    const prompt = page.locator('textarea[name="prompt"]');
    const previousDraft = await prompt.inputValue();
    await prompt.fill('Draft still on this page');
    const opener = page.locator('[data-action="open-plugins"]');
    if (!await opener.isVisible()) await page.locator('[data-action="toggle-navigation"]:visible').click();
    const profileReads = () => page.evaluate(() => window.__E2E__.rpcLog.filter(c => c.path.includes('profile-leaves/catalog')).length);
    const reads = await profileReads();
    const navigation = compact ? null : await page.locator('.rsi-pane-left').evaluateHandle(el => [
      el.querySelector('[data-action="search-history"]'), ...el.querySelectorAll('[data-action="select-workspace"]'),
    ]);
    const inventoryReads = () => page.evaluate(() => window.__E2E__.rpcLog.filter(c => c.path.includes('/configuration/plugins/')).length);
    const unopened = await inventoryReads();
    if (compact) {
      await openSidebarSettings(page);
      const dialog = page.getByRole('dialog');
      const activeTab = dialog.locator('[role="tab"][aria-selected="true"]');
      await activeTab.press('Tab');
      const link = dialog.getByRole('button', {name:locale === 'en' ? 'Plugins' : '插件', exact:true});
      assert(await link.evaluate(el => el === document.activeElement));
      assert.equal(await inventoryReads(), unopened);
      await link.press('Enter');
      await dialog.waitFor({state:'detached'});
    } else {
      await opener.click();
    }
    const main = page.getByRole('main', {name: locale === 'en' ? 'Plugins' : '插件', exact:true});
    await main.waitFor();
    if (navigation) assert(await navigation.evaluate(rows => rows.length > 1 && rows.every(row => row?.isConnected)));
    assert(await main.getByRole('tab').evaluateAll(tabs =>
      tabs.every(tab => document.getElementById(tab.getAttribute('aria-controls'))?.getAttribute('aria-labelledby') === tab.id)));
    assert(await main.getByRole('tablist').evaluate(list => list.scrollWidth <= list.clientWidth + 1));
    assert.equal(await page.locator('.rsi-session-item.is-active').count(), 0);
    assert.equal(await prompt.isVisible(), false);
    assert.equal(await main.locator('h1').evaluate(el => document.activeElement === el), true);
    assert.equal(await inventoryReads(), unopened);
    const settings = main.locator('[data-settings-page]');
    assert.equal(await settings.count(), 6);
    const toggle = main.locator('[data-action="toggle-navigation"]');
    if (compact) {
      const original = page.viewportSize();
      for (const width of [320, 390, 767]) {
        await page.setViewportSize({width, height:844});
        assert(await toggle.isVisible(), 'Plugins must let a user reach the navigation drawer');
        const size = await main.locator('header :is([data-action="toggle-navigation"], [role="tab"], [data-action="close-plugins"]):visible').evaluateAll(buttons =>
          buttons.map(button => {
            const bounds = button.getBoundingClientRect();
            return bounds.width >= 44 && bounds.height >= 44 &&
              button.contains(document.elementFromPoint(bounds.x + bounds.width / 2, bounds.y + bounds.height / 2));
          }));
        assert(size.length >= 4);
        assert.deepEqual(size, Array(size.length).fill(true));
        assert(await main.getByRole('tablist').evaluate(list => list.scrollWidth <= list.clientWidth + 1));
      }
      await page.setViewportSize({width:768,height:844});
      await toggle.waitFor({state:'hidden'});
      await page.setViewportSize(original);
      await toggle.tap();
      const drawer = page.locator('#rsi-navigation');
      const dismiss = drawer.locator('[data-action="toggle-navigation"]');
      assert(await dismiss.evaluate(btn => btn === document.activeElement));
      await dismiss.tap();
      assert(await toggle.evaluate(btn => btn === document.activeElement));
      assert.equal(await inventoryReads(), unopened);
    } else assert(await toggle.isHidden());
    assert(await settings.evaluateAll(buttons => buttons.every(button => {
      const description = document.getElementById(button.getAttribute('aria-describedby'));
      return description?.innerText.trim() && button.clientWidth >= button.scrollWidth - 1;
    })));
    if (process.env.RSI_WEB_REPORT) {
      await mkdir(process.env.RSI_WEB_REPORT, {recursive:true});
      await page.screenshot({ path: join(process.env.RSI_WEB_REPORT, `plugins-${locale}-${compact ? "touch" : "desktop"}.png`) });
    }
    await page.evaluate(() => {
      window.__E2E__.app.slots.forGeneration("settings@1","monitor").register({
        id:"status",slot:"plugins.item.control",key:"diagnostics",order:0,
        render(host,ctx) {
          window.__detailCtx = ctx;
          const button = document.createElement("button");
          button.textContent = "Monitor";
          host.append(button);
        },
      });
    });
    const filter = main.getByRole('searchbox', {name: locale === 'en' ? 'Search plugin names' : '搜索插件名称'});
    assert.equal(await filter.count(), 1);
    await filter.fill(locale === 'en' ? 'HOW LONG EACH COMMAND' : '每条命令最多');
    assert.deepEqual(await settings.evaluateAll(rows => rows.filter(row => !row.hidden).map(row => row.dataset.settingsPage)), ['shell']);
    await filter.fill('nothing matches');
    await main.getByRole('status').filter({hasText: locale === 'en' ? 'No matching plugins found' : '未找到匹配的插件'}).waitFor();
    await filter.press('Escape');
    assert.equal(await filter.inputValue(), '');
    assert.equal(await settings.filter({visible:true}).count(), 6);
    await page.evaluate(() => {
      const {slots} = window.__E2E__.app;
      const plugin = slots.forGeneration("build@1", "build");
      for (const id of ["compiler", "targets"]) plugin.register({
        slot:"plugins.item", id, title:"Build " + id, order:0,
        render(host, ctx) { host.textContent = ctx.props.view === "summary" ? "Build options" : "Build page"; },
      });
      plugin.register({
        slot:"plugins.section.detail", id:"detail", key:"build", order:0,
        render(host, ctx) {
          const {entryId, selectEntry, clearSelection} = ctx.props;
          window.__buildDetail = ctx;
          return slots.mountFactory("plugins.detail.shell", host, {
            title:"Build " + entryId, description:"Use <local> targets",
            iconSrc:"https://example.invalid/remote.png",
            preview:entryId === "compiler" ? {src:"/logo.svg",alt:"Build graph"} : undefined,
            facts:{title:"Package",items:[{label:"Name",value:"build-" + entryId,mono:true}]},
            primaryAction:entryId === "compiler"
              ? {label:"Choose targets",onClick:() => selectEntry("targets")}
              : {label:"Done",onClick:clearSelection},
          });
        },
      });
    });
    const extensions = main.getByRole("heading", {name: locale === "en" ? "Installed" : "已安装", exact:true});
    await extensions.waitFor();
    await filter.fill('Build compiler');
    assert(await main.getByRole("heading", {name:locale === "en" ? "Built-in" : "内置", exact:true}).isHidden());
    await filter.press('Enter');
    const summary = main.locator('[data-factory="plugins.detail.shell"]');
    assert.equal(await summary.locator('code').textContent(), 'build-compiler');
    await summary.getByRole("img", {name:"Build graph"}).evaluate(img => img.decode());
    assert.equal(await summary.locator('img').count(), 1, 'Only the local illustration loads');
    assert.equal(await summary.locator('p').textContent(), 'Use <local> targets');
    assert.equal(await filter.isVisible(), !compact);
    await page.evaluate(() => { window.__firstBuild = window.__buildDetail; });
    await summary.getByRole('button', {name:'Choose targets'}).click();
    await page.evaluate(() => window.__firstBuild.props.clearSelection());
    assert.equal(await summary.locator('code').textContent(), 'build-targets');
    assert(await summary.evaluate(el => el.scrollWidth <= el.clientWidth + 1));
    if (process.env.RSI_WEB_REPORT) await page.screenshot({
      path:join(process.env.RSI_WEB_REPORT, `section-${locale}-${compact ? "touch" : "desktop"}.png`),
    });
    await summary.getByRole('button', {name:'Done'}).click();
    assert(await filter.evaluate(el => el === document.activeElement));
    await filter.press('Enter');
    await summary.getByRole('button', {name:'Choose targets'}).focus();
    assert.equal(await page.evaluate(() => {
      const {slots} = window.__E2E__.app;
      slots.discardGeneration("build@1");
      window.__buildDetail.props.selectEntry("targets");
      return window.__buildDetail.isActionValid();
    }), false);
    assert.equal(await summary.count(), 0);
    assert(await extensions.isHidden());
    assert(await filter.evaluate(el => el === document.activeElement));
    await filter.press('Escape');
    await filter.fill('diagnostics');
    await filter.dispatchEvent('keydown', {key:'Enter', isComposing:true});
    await filter.dispatchEvent('keydown', {key:'Enter', keyCode:229});
    assert.equal(await main.locator('[data-plugin-settings]').count(), 0);
    assert.equal(await inventoryReads(), unopened);
    const openDiagnostics = main.locator('[data-settings-page="diagnostics"]');
    await filter.press('Enter');
    const control = main.getByRole("button", {name:"Monitor"});
    await control.waitFor();
    assert.equal(await page.evaluate(() => window.__detailCtx.sessionId),null);
    assert(await main.locator(".rsi-plugin-detail h2").evaluate(el => document.activeElement === el));
    await page.keyboard.press("Tab");
    assert(await control.evaluate(el => el === document.activeElement));
    const diagnostics = await main.locator('input[name="diagnostics"]').elementHandle();
    assert.equal(await openDiagnostics.getAttribute('aria-current'), 'page');
    assert.equal(await filter.isVisible(), !compact);
    if (process.env.RSI_WEB_REPORT) await main.screenshot({path:join(process.env.RSI_WEB_REPORT,
      "plugin-item-"+locale+(compact ? "-touch":"-desktop")+".png")});
    await main.getByRole("button",{name:locale === "en" ? "Back to plugins":"返回插件列表"}).click();
    assert.equal(await page.evaluate(() => window.__detailCtx.isActionValid()),false);
    assert(await openDiagnostics.evaluate(el => el === document.activeElement));
    assert.equal(await filter.inputValue(), 'diagnostics');
    await filter.press('Tab');
    assert(await openDiagnostics.evaluate(el => el === document.activeElement));
    assert(await openDiagnostics.locator('small').evaluate(hint => hint.getBoundingClientRect().height > 1));
    await filter.press('Escape');
    assert(await diagnostics.evaluate(input => {
      const {mux} = window.__E2E__.controller;
      const before = mux.diagnostics;
      input.checked = !before;
      input.dispatchEvent(new Event("change", {bubbles:true}));
      return mux.diagnostics === before;
    }), 'a retired switch cannot start or stop diagnostics');
    await diagnostics.dispose();
    await page.evaluate(() => window.__E2E__.app.slots.discardGeneration("settings@1"));
    const host = main.locator('.rsi-plugin-status');
    const reload = host.getByRole('button', {name:locale === 'en' ? 'Refresh' : '刷新'});
    const previousPage = host.getByRole('button', {name:locale === 'en' ? 'Previous page' : '上一页'});
    const holdRead = () => page.evaluate(() => { window.__E2E__.inventoryRead = Promise.withResolvers(); });
    const releaseRead = result => page.evaluate(result => {
      window.__E2E__.inventoryRead.resolve(result);
      delete window.__E2E__.inventoryRead;
    }, result);
    const inventory = main.locator('summary').filter({hasText:locale === 'en' ? 'Host plugin status' : '宿主插件运行状态'});
    const message = host.getByRole('status');
    const stale = message.filter({hasText:locale === 'en' ? 'Showing' : '仍显示'});
    await holdRead();
    await inventory.press('Enter');
    await message.filter({hasText:locale === 'en' ? 'Loading' : '加载中'}).waitFor();
    await releaseRead('fail');
    await message.filter({hasText:locale === 'en' ? 'Select Refresh' : '刷新重试'}).waitFor();
    assert.equal(await inventoryReads(), unopened + 1);
    await reload.press('Enter');
    await page.getByText('fixture-0 (rsi.fixture)', {exact:true}).waitFor();
    assert.equal(await inventoryReads(), unopened + 2);
    await page.getByText('fixture-31 (rsi.fixture)', {exact:true}).waitFor();
    await page.getByText('fixture-31 (rsi.fixture)', {exact:true}).scrollIntoViewIfNeeded();
    assert.ok(await page.locator('[data-action="close-plugins"]').evaluate(el => {
      const bounds = el.getBoundingClientRect();
      return bounds.top >= 0 && bounds.bottom <= innerHeight;
    }));
    await page.getByRole('button', {name: locale === 'en' ? 'Next page' : '下一页'}).click();
    await page.getByText('fixture-32 (rsi.fixture)', {exact:true}).waitFor();
    assert.equal(await page.getByText('fixture-0 (rsi.fixture)', {exact:true}).count(), 0);
    await inventory.press('Space');
    await page.getByText('fixture-32 (rsi.fixture)', {exact:true}).waitFor({state:'hidden'});
    await inventory.press('Enter');
    await page.getByText('fixture-32 (rsi.fixture)', {exact:true}).waitFor();
    assert.equal(await inventoryReads(), unopened + 3);
    await holdRead();
    await reload.press('Enter', {timeout:3000});
    assert(await reload.isDisabled());
    assert(await previousPage.isDisabled());
    await previousPage.evaluate(el => el.click());
    await reload.evaluate(el => el.click());
    assert.equal(await inventoryReads(), unopened + 4);
    const oldRow = host.getByText('fixture-32 (rsi.fixture)', {exact:true});
    assert(await oldRow.isVisible());
    await releaseRead('fail');
    await stale.waitFor();
    assert(await oldRow.isVisible());
    assert(await reload.evaluate(el => el === document.activeElement));
    if (process.env.RSI_WEB_REPORT) await main.screenshot({path:join(process.env.RSI_WEB_REPORT,
      "plugin-refresh-"+locale+(compact ? "-touch":"-desktop")+".png")});
    await holdRead();
    await reload.press('Space');
    await releaseRead('changed');
    await host.getByText('new-32 (rsi.fixture)', {exact:true}).waitFor();
    assert.equal(await inventoryReads(), unopened + 5);
    assert.equal(await message.textContent(), '');
    await holdRead();
    await previousPage.press('Enter');
    await releaseRead('fail');
    await stale.waitFor();
    assert(await previousPage.evaluate(el => el === document.activeElement));
    assert(await host.getByText('new-32 (rsi.fixture)', {exact:true}).isVisible());
    await holdRead();
    await reload.press('Enter');
    await releaseRead('shrunk');
    await host.getByText(locale === 'en' ? 'No plugins left on this page.' : '此页已经没有插件。').waitFor();
    await holdRead();
    await previousPage.press('Enter');
    const installed = page.locator('[data-plugin-tab="installed"]');
    const operations = () => page.evaluate(() => window.__E2E__.rpcLog.filter(call =>
      /\/settings\/read\/|\/profile-leaves\/catalog\/|\/workspace-plugins\/list\/|\/package-market\//.test(call.path)).length);
    const beforeNavigation = await operations();
    await installed.press('End');
    const discover = page.locator('[data-plugin-tab="discover"]');
    assert(await discover.evaluate(btn => document.activeElement === btn));
    assert.equal(await installed.getAttribute('aria-selected'), 'true');
    assert.equal(await operations(), beforeNavigation);
    await discover.press('Enter');
    assert.equal(await discover.getAttribute('aria-selected'), 'true');
    await releaseRead('ok');
    await host.locator('[data-offset="0"]').waitFor({state:'attached'});
    assert(await discover.evaluate(el => el === document.activeElement));
    assert.equal(await inventoryReads(), unopened + 8);
    const market = page.locator('#rsi-plugins-discover');
    const retry = market.getByRole('button', {name: locale === 'en' ? 'Refresh' : '刷新'});
    if (await retry.isVisible()) {
      await retry.click({timeout:3000});
    } else {
      await market.locator('.rsi-discover-empty button, summary').first().waitFor();
    }
    const initial = await page.evaluate(() => {
      window.__E2E__.mcpStatus = {reads:0};
      return window.__E2E__.rpcLog.length;
    });
    await installed.click();
    await main.locator('[data-plugin-tab="connectors"]').press("Enter");
    const servers = main.locator("#rsi-plugins-connectors");
    const active = servers.locator('[data-server="sample"]');
    await active.waitFor();
    assert.equal(await active.locator(".rsi-pill:visible").count(), 0);
    assert(await servers.locator('[data-server="inactive"] .rsi-pill').isVisible());
    await servers.getByRole("button", {name:locale === "en" ? "Retry status" : "重试读取状态"}).press("Enter");
    await active.getByText(locale === "en" ? "Ready" : "已就绪", {exact:true}).waitFor();
    assert(await servers.getByRole("button", {name:locale === "en" ? "Refresh all tools" : "刷新全部工具"})
      .evaluate(button => document.activeElement === button));
    assert.deepEqual(await page.evaluate(start => {
      const {rpcLog} = window.__E2E__;
      delete window.__E2E__.mcpStatus;
      return rpcLog.slice(start).filter(c => c.req.namespace === "rsi.mcp" || c.path.includes("/mcp-configuration/"))
        .map(c => c.path.split("/").at(-3));
    },initial), ["read", "status", "status"]);
    await active.getByRole("button", {name:locale === "en" ? "Edit" : "编辑"}).press("Enter");
    const tools = servers.locator('input[name="tool"]');
    assert.deepEqual(await tools.evaluateAll(inputs => inputs.map(o => [o.value, o.checked])),
      [["read",true],["lookup",true],["search",false]]);
    await tools.first().press("Space");
    await tools.first().press("Space");
    await tools.last().press("Space");
    await servers.locator('button[type="submit"]').press("Enter");
    await active.waitFor();
    assert.deepEqual(await page.evaluate(() => window.__E2E__.rpcLog.findLast(c =>
      c.req.namespace === "rsi.mcp" && c.path.includes("/settings/set_fields/")).req.fields.servers[0].tools),
      ["read","lookup","search"]);
    await installed.click();
    const workspace = page.locator('[data-plugin-tab="workspace"]');
    await workspace.click();
    assert.equal(await workspace.getAttribute('aria-selected'), 'true');
    if (!compact) assert.equal(await workspace.evaluate(el => document.activeElement === el), true);
    const forgetBtn = page.locator('button[data-action="forget-workspace-plugin-ws_stale_disabled"]');
    await forgetBtn.waitFor({ state: 'visible' });
    await forgetBtn.click();
    await page.waitForFunction(() =>
      window.__E2E__.rpcLog.some(
        c => c.path.includes('workspace-plugins/set-approval/1') && c.req.remove === true,
      ),
    );

    assert.equal(await profileReads(), reads);
    if (compact) await installed.click();
    const profileTab = page.locator('[data-plugin-tab="profile"]');
    await profileTab.click();
    assert.equal(await profileTab.getAttribute('aria-selected'), 'true');
    const workspaceReads = () => page.evaluate(() => window.__E2E__.rpcLog.filter(c => c.path.includes('/workspace-plugins/list/')).length);
    const readsBeforeReturn = await workspaceReads();
    const oldWorkspace = await main.evaluateHandle(el => [...el.querySelectorAll('#rsi-plugins-workspace button')]);
    assert(await oldWorkspace.evaluate(buttons => buttons.length >= 2));
    const tryRetired = () => oldWorkspace.evaluate(buttons => {
      const {rpcLog} = window.__E2E__;
      const start = rpcLog.length;
      for (const button of buttons) button.click();
      return rpcLog.slice(start).filter(call => call.path.includes('/workspace-plugins/')).map(call => call.path);
    });
    await page.evaluate(() => {
      const {controller, streams} = window.__E2E__;
      const watch = [...streams.values()].find(s => s.path.includes('/workspace-plugins/observe/'));
      const {workspacePlugins} = controller.store.getSnapshot();
      const panel = document.getElementById('rsi-plugins-workspace');
      const original = panel.firstElementChild;
      for (const title of ['First update', 'Latest update']) {
        watch.handlers.onItem({
          workspace_id:watch.req.workspace_id, supported_location:true,
          plugins:workspacePlugins.map(p => ({...p, title})),
        });
      }
      if (panel.firstElementChild !== original) throw new Error('Hidden Workspace tab rebuilt its inventory');
    });
    assert.deepEqual(await tryRetired(), [], 'hidden inventory actions must retire with their snapshot');
    if (compact) await installed.click();
    const connectors = page.locator('[data-plugin-tab="connectors"]');
    await connectors.click();
    assert.equal(await connectors.getAttribute('aria-selected'), 'true');
    if (compact) await installed.click();
    await workspace.click();
    await main.getByText('Latest update (ws_card_a)', {exact:true}).waitFor();
    if (!compact) assert.equal(await workspace.evaluate(el => document.activeElement === el), true);
    assert.equal(await workspaceReads(), readsBeforeReturn);
    assert.deepEqual(await tryRetired(), [], 'replaced controls cannot change the new inventory');
    await oldWorkspace.dispose();
    await main.locator('[data-action="rescan-workspace-plugins"]').click();
    await main.getByText('Workspace A Card (ws_card_a)', {exact:true}).waitFor();
    assert.equal(await workspaceReads(), readsBeforeReturn + 1);
    if (compact) await installed.click();
    await profileTab.click();
    const profile = main.getByRole('combobox');
    await page.waitForFunction(() => typeof window.__E2E__.finishAlpha === 'function', undefined, {timeout:5000});
    await profile.selectOption('beta', {timeout:5000});
    const firstLeaf = page.locator('[data-leaf="beta-first"]');
    await firstLeaf.waitFor();
    assert(await firstLeaf.isDisabled());
    const feedback = page.locator('#rsi-plugins-profile footer [role=status]');
    assert.match(await feedback.innerText(), /read-only|只读/);
    await page.evaluate(() => window.__E2E__.finishAlpha());
    await main.getByRole('button', {name:locale === 'en' ? 'More profiles' : '更多配置档案'}).click();
    await profile.getByRole('option', {name:'omega', exact:true}).waitFor({state:'attached'});
    assert.equal(await profile.inputValue(), 'beta');
    assert.equal(await page.locator('[data-leaf="alpha-first"]').count(), 0);
    await main.getByRole('button', {name:locale === 'en' ? 'More leaves' : '更多插件项'}).click();
    const changedLeaf = await page.locator('[data-leaf="beta-second"]').elementHandle();
    await changedLeaf.check();
    if (compact) {
      const original = page.viewportSize();
      const save = main.locator('[data-action="apply-profile-leaves"]');
      for (const [width, height] of [[568,320], [320,280]]) {
        await page.setViewportSize({width, height});
        assert(await changedLeaf.evaluate(box => {
          const row = box.closest('label');
          row.scrollIntoView({block:'nearest'});
          const r = row.getBoundingClientRect();
          return r.height >= 44 &&
            row.contains(document.elementFromPoint(r.x + r.width/2, r.y + r.height/2));
        }), 'profile choices remain reachable in a short viewport');
        await save.scrollIntoViewIfNeeded();
        assert(await save.evaluate(button => {
          const r = button.getBoundingClientRect();
          return button.contains(document.elementFromPoint(r.x + r.width/2, r.y + r.height/2));
        }));
      }
      await page.setViewportSize(original);
    }
    assert.equal(await feedback.innerText(), '');
    if (process.env.RSI_WEB_REPORT) {
      await page.screenshot({path:join(process.env.RSI_WEB_REPORT, `profile-${locale}-${compact ? "touch" : "desktop"}.png`)});
    }
    await main.locator('[data-action="apply-profile-leaves"]').click();
    await page.waitForFunction(() => window.__E2E__.savedLeaf === 'beta-second');
    await feedback.filter({hasText:/Applied\.|已生效/}).waitFor();
    assert(await feedback.evaluate(el => {
      const r = el.getBoundingClientRect();
      return r.top >= 0 && r.bottom <= innerHeight && el.contains(document.elementFromPoint(r.x+r.width/2,r.y+r.height/2));
    }));
    assert(await changedLeaf.evaluate(box => {
      box.dispatchEvent(new Event("change", {bubbles:true}));
      return document.querySelector('[data-action="apply-profile-leaves"]').disabled;
    }), 'reloaded leaves cannot reapply a saved edit');
    await changedLeaf.dispose();
    const profileCalls = await page.evaluate(() => window.__E2E__.rpcLog.filter(c => c.path.includes('profile-leaves/')));
    assert.deepEqual(profileCalls.filter(c => c.path.includes('/catalog/') && !c.req.profile).map(c => c.req.after), [null,'beta']);
    const committed = profileCalls.find(c => c.path.includes('/commit/'));
    assert.deepEqual(committed.req, {target:{root:'1'.repeat(64),profile:'beta',leaf:'beta-second'}, change:{kind:'enabled',enabled:true}, digest:'a'.repeat(64), host_epoch:'preview-epoch'});
    await installed.click();
    await holdRead();
    await reload.click();
    const retired = await main.evaluateHandle(el => [
      ...el.querySelectorAll('#rsi-plugins-workspace button, #rsi-plugins-profile button'),
      el.querySelector('#rsi-plugins-profile select'),
      el.querySelector('[data-plugin-tab="workspace"]'), el.querySelector('[data-settings-page="shell"]'),
    ]);
    await page.locator('[data-action="close-plugins"]').click();
    assert(await page.evaluate(() => window.__E2E__.inventoryRead.signal.aborted));
    await releaseRead('fail');
    assert.deepEqual(await retired.evaluate(buttons => {
      const {rpcLog} = window.__E2E__;
      const start = rpcLog.length;
      for (const control of buttons) {
        if (control instanceof HTMLSelectElement) control.dispatchEvent(new Event("change"));
        else control.click();
      }
      return rpcLog.slice(start).map(call => call.path);
    }), []);
    await retired.dispose();
    assert.equal(await prompt.inputValue(), 'Draft still on this page');
    assert.equal(await (compact ? prompt : opener).evaluate(el => document.activeElement === el), true);
    if (navigation) {
      assert(await navigation.evaluate(rows => rows[0].isConnected));
      await navigation.dispose();
    }
    await prompt.fill(previousDraft);
}

async function checkToolApproval(page, locale) {
  const publish = (digest, tool, args) => page.evaluate(({digest, tool, args}) => {
    const source = [...window.__E2E__.streams.values()].find(s => s.path.includes("/interactions/"));
    source.handlers.onItem({target: source.req.target, body: {questions:[], approvals:[{deadline_ms:null,request:{
      id:"prepared", subject:{session_id:"child", turn_id:"turn", effect_id:"effect"},
      action:tool ? "run tool " + tool : digest[0] === "a" ? "run tool read_file" : "Read file",
      reason:digest[0] === "a" ? "Required by the execution policy" : "Check release notes",
      review:{request_sha256:digest, arguments:args ?? {path:"<em>release</em>.md", revision:digest[0]},
        cwd:"/work/docs", sandbox:"read-only", execution:{binding:{location:{kind:"ssh",target:"docs-host"}},workspace:"/work"}},
    }}]}});
  }, {digest, tool, args});
  const card = page.locator('[data-approval-id="prepared"]');
  const command = 'echo "<b>文件</b>"\nprintf \'%s\' "$name"';
  const extra = {timeout_ms:30000, run_in_background:true};
  await publish("c".repeat(64), "bash", {command, ...extra});
  const blocks = card.locator("pre");
  assert.equal(await blocks.first().textContent(), command);
  assert.equal(await card.locator("b").count(), 0);
  assert.deepEqual(JSON.parse(await blocks.nth(1).textContent()), extra);
  assert.equal(await card.locator("dt").nth(-2).textContent(), locale === "en" ? "Command" : "命令");
  await publish("d".repeat(64), "pwsh", {command});
  assert.deepEqual(await blocks.allTextContents(), [command]);
  await publish("e".repeat(64), "custom", {command});
  assert.deepEqual(JSON.parse(await blocks.textContent()), {command});
  await publish("a".repeat(64));
  const deny = card.getByRole("button", {name:locale === "en" ? "Deny" : "拒绝"});
  const allow = card.getByRole("button", {name:locale === "en" ? "Allow once" : "仅允许此次执行"});
  assert.equal(await card.locator("strong").textContent(), locale === "en" ? "Run read_file" : "运行 read_file");
  assert.equal(await card.locator("p").textContent(), locale === "en" ? "The execution policy requires approval." : "执行策略要求审批。");
  assert.deepEqual(JSON.parse(await card.locator("pre").textContent()), {path:"<em>release</em>.md",revision:"a"});
  assert.equal(await card.locator("em").count(), 0);
  assert.deepEqual((await card.locator("dd").allTextContents()).slice(0,4),
    ["SSH · docs-host","/work","/work/docs",locale === "en" ? "Read Only" : "只读沙箱"]);
  await deny.click();
  assert(await allow.isDisabled() && await deny.isDisabled());
  assert.deepEqual(await page.evaluate(() => window.__E2E__.rpcLog.findLast(c=>c.path.includes("/answer-approval/")).req.input),
    {owner:"child",id:"prepared",decision:"deny"});
  await page.evaluate(() => window.__E2E__.settleReview("reject"));
  await allow.click();
  await publish("b".repeat(64));
  await page.evaluate(() => window.__E2E__.settleReview(true));
  assert.equal(JSON.parse(await card.locator("pre").textContent()).revision, "b");
  assert.equal(await card.locator("strong").textContent(), "Read file");
  assert.equal(await card.locator("p").textContent(), "Check release notes");
  await deny.click();
  await page.evaluate(() => window.__E2E__.settleReview(false));
  await card.waitFor({state:"detached"});
  assert.equal(await page.evaluate(() => window.__E2E__.controller.store.getSnapshot().lastError),
    locale === "en" ? "This request is no longer pending." : "此请求已结束。");
  await page.evaluate(() => window.__E2E__.controller.clearError());
}

async function checkPendingQuestion(page, locale) {
  await page.evaluate(() => {
    const source = [...window.__E2E__.streams.values()].find(s => s.path.includes("/interactions/"));
    source.handlers.onItem({target: source.req.target, body: {approvals: [], questions: [
      {deadline_ms: Date.now()+30000,request:{id:"choices",turn_id:"question-turn",session_id:source.req.target, questions:[
        {id:"color",prompt:"Accent color",options:["Teal","Blue"]},
        {id:"notes",prompt:"Describe the effect",options:[]},
      ]}},
    ]}});
  });
  const card = page.locator('form[data-question-id="choices"]');
  const choice = card.getByRole('button',{name:'Teal',exact:true});
  const notes = card.getByRole('textbox',{name:'Describe the effect',exact:true});
  const answer = card.getByRole('textbox',{name:'Accent color',exact:true});
  const next = card.locator('button[type="submit"]');
  assert.equal(await notes.count(),0);
  assert.match(await card.getByRole('timer').textContent(),/\d+/);
  await card.locator('[data-action=hold]').click();
  await card.getByRole('timer').waitFor({state:"detached"});
  assert.deepEqual(await page.evaluate(()=>window.__E2E__.rpcLog.findLast(c=>c.path.includes('/hold-interaction/')).req.input),
    {kind:"question",id:"choices"});
  await choice.click();
  assert.equal(await choice.getAttribute('aria-pressed'), 'true');
  await answer.fill('Custom');
  assert.equal(await card.getByRole('button', {pressed:true}).count(), 0);
  await answer.fill('Blue');
  assert.equal(await card.getByRole('button', {pressed:true}).textContent(), 'Blue');
  await choice.click();
  assert.equal(await card.getByRole('button', {pressed:true}).textContent(), 'Teal');
  await next.click();
  assert.equal(await notes.evaluate(el => el === document.activeElement),true);
  await notes.fill('  Quiet · 柔和  ');
  await card.getByRole("button",{name:locale==="en"?"Back":"上一步",exact:true}).click();
  assert.equal(await answer.inputValue(),"Teal");
  await answer.press("Enter");
  assert.equal(await notes.inputValue(),'  Quiet · 柔和  ');
  assert.equal(await page.evaluate(()=>JSON.parse(sessionStorage.getItem("rsi.questions.v1/" + window.__E2E__.controller.store.getSnapshot().activeSessionId)).drafts[0].page),1);
  const calls = () => page.evaluate(() => window.__E2E__.rpcLog.filter(x => x.req?.input?.id === "choices" &&
    x.path.includes("/session/answer-question/")).map(x => x.req.input.answer));
  await card.evaluate(form => { form.requestSubmit(); form.requestSubmit(); });
  assert.deepEqual(await calls(), [{answers:['Teal','  Quiet · 柔和  ']}]);
  assert.equal(await card.getAttribute('aria-busy'),'true');
  assert.equal(await card.locator('input:enabled, button:enabled').count(),0);
  await page.evaluate(() => window.__E2E__.settleReview("reject"));
  await card.locator('input:enabled:visible').first().waitFor();
  assert.equal(await card.getAttribute('aria-busy'), null);
  assert.equal(await notes.inputValue(), '  Quiet · 柔和  ');
  await page.evaluate(() => window.__E2E__.controller.clearError());
  await notes.press('Enter');
  assert.equal((await calls()).length,2);
  await page.evaluate(() => window.__E2E__.settleReview(true));
  await card.waitFor({state:'detached'});
  assert.equal(await page.evaluate(()=>sessionStorage.getItem("rsi.questions.v1/" + window.__E2E__.controller.store.getSnapshot().activeSessionId)),null);
}

async function checkClosedReview(page, locale) {
  const plan = "**Release notes**\n\n<em>Check every heading.</em>\n" + "界".repeat(200);
  const original = await page.evaluate(() => {
    const {store} = window.__E2E__.controller;
    const entries = store.getSnapshot().entries;
    store.setState(s => ({...s, entries:Array.from({length:16}, (_, i) => ({
      id:"review-turn-" + i, role:"user", text:"Review the release documentation.",
    }))}));
    return entries;
  });
  const publish = (binding, prompt) => page.evaluate(({binding, prompt}) => {
    const source = [...window.__E2E__.streams.values()].find(s => s.path.includes("/interactions/"));
    source.handlers.onItem({target: source.req.target, body: {approvals: [], questions: [
      {deadline_ms:null,request:{id:"review", turn_id:"turn", session_id:"sess_a", questions:[{id:"doc", prompt, options:[]}],
        review:{binding, choices:[{id:"approve_execute",label:"Approve and execute"}, {id:"request_changes",label:"Revise"}]}}},
    ]}});
  }, {binding, prompt});
  await publish("first", plan);
  const card = page.locator('[data-question-id="review"]');
  assert.deepEqual(await card.getByRole('button').allTextContents(), [locale === "en" ? "Approve and execute" : "批准并执行", "Revise"]);
  const paragraphs = card.locator('.rsi-review-document p');
  assert.equal(await paragraphs.first().locator('strong').textContent(), 'Release notes');
  assert.deepEqual(await paragraphs.allTextContents(), ['Release notes', plan.split('\n\n')[1]]);
  assert.equal(await card.locator('em').count(), 0);
  const feedback = card.getByRole('textbox', {name:locale === 'en' ? 'Feedback (optional)' : '反馈（选填）'});
  await feedback.fill("  Keep examples. 界  ");
  const viewport = page.viewportSize();
  for (const size of [{width:390, height:844}, viewport]) {
    await page.setViewportSize(size);
    const layout = await card.evaluate(async el => {
      await new Promise(resolve => requestAnimationFrame(() => requestAnimationFrame(resolve)));
      const box = el.getBoundingClientRect();
      const composer = document.querySelector('.rsi-composer').getBoundingClientRect();
      const buttons = [...el.querySelectorAll('button')];
      return {
        aligned: Math.max(Math.abs(box.left - composer.left), Math.abs(box.right - composer.right)) <= 1,
        fits: el.scrollWidth <= el.clientWidth + 1,
        hit: buttons.every(button => {
          const r = button.getBoundingClientRect();
          return button.contains(document.elementFromPoint(r.x + r.width / 2, r.y + r.height / 2));
        }),
      };
    });
    assert.deepEqual(layout, {aligned:true, fits:true, hit:true}, JSON.stringify({size, layout}));
  }
  assert.equal(await feedback.inputValue(), "  Keep examples. 界  ");
  await feedback.press('Enter');
  assert.equal(await page.evaluate(() => window.__E2E__.rpcLog.filter(c=>c.path.includes("/answer-question/") && c.req.input.id === "review").length), 0);
  const revise = card.getByRole('button',{name:'Revise'});
  await revise.click();
  assert.equal(await revise.isDisabled(), true);
  assert.deepEqual(await page.evaluate(() => window.__E2E__.rpcLog.findLast(c=>c.path.includes("/answer-question/")).req.input), {
    id:"review", answer:{answers:[],review:{binding:"first",choice_id:"request_changes",feedback:"  Keep examples. 界  \n"}},
  });
  await page.evaluate(() => window.__E2E__.settleReview("reject"));
  await revise.waitFor();
  assert.equal(await feedback.inputValue(), "  Keep examples. 界  \n");
  await revise.click();
  await publish("second", "Replacement document");
  assert.equal(await feedback.inputValue(), "");
  await page.evaluate(() => window.__E2E__.settleReview(true));
  assert.equal(await card.locator('.rsi-review-document').textContent(), "Replacement document");
  await revise.click();
  await page.evaluate(() => window.__E2E__.settleReview(true));
  await card.waitFor({state:"detached"});
  await page.evaluate(entries => {
    const {controller} = window.__E2E__;
    controller.clearError();
    controller.store.setState(s => ({...s, entries}));
  }, original);
}

async function checkReadingArea(context, origin, locale) {
  const page = await context.newPage();
  try {
    await page.setViewportSize({width:390,height:780});
    await page.goto(origin+"/workbench");
    const prompt = page.locator("textarea[name=prompt]");
    await prompt.fill("Notes to keep");
    const transcript = page.locator("#rsi-conversation-transcript");
    const session = page.locator('[data-slot="conversation.session"] button');
    const shared = page.locator('[data-slot="main.conversation"] button');
    const focused = element => element.evaluate(el=>document.activeElement===el);
    const setEntries = () => page.evaluate(() => {
      const {controller} = window.__E2E__;
      for (let i=0;i<40;i++) controller.store.setState(s=>({...s,
        entries:[{id:"question-"+i,role:"user",text:"Question "+i}],
      }));
    });
    await transcript.focus();
    await page.evaluate(locale => {
      const env = window.__E2E__;
      const plugin = env.slots.forGeneration("reading@1","reading");
      env.readers = [];
      env.reader = (slot, id, text) => plugin.register({
        slot,id,order:0,render(host,ctx) {
          const button = document.createElement("button");
          button.className = "rsi-btn";
          button.textContent = text;
          host.append(button);
          env.readers.push([id, ctx.sessionId]);
          env[id] = ctx;
          return () => env.readers.push([id,"retired"]);
        },
      });
      env.installSession = () => env.reader("conversation.session","section",locale==="en"?"Session notes":"会话笔记");
      env.installMain = () => env.reader("main.conversation","primary",locale==="en"?"Workspace overview":"工作区概览");
      env.removeSession = env.installSession();
    },locale);
    assert(await session.isVisible(),"Session renderer takes the reading area");
    assert(await focused(session));
    const touchSize = await session.evaluate(el=>el.getBoundingClientRect().height);
    console.info("reading target",touchSize);
    if (await page.evaluate(()=>matchMedia("(pointer: coarse)").matches)) assert(touchSize>=44);
    assert(await transcript.isHidden());
    assert(await page.locator("#rsi-tab-chat").isHidden());
    await page.evaluate(() => {
      const env = window.__E2E__;
      env.flowWrites = 0;
      env.observer = new MutationObserver(records=>env.flowWrites+=records.length);
      env.observer.observe(document.querySelector(".rsi-transcript-rows"),{childList:true,subtree:true,characterData:true});
    });
    await setEntries();
    const writes = await page.evaluate(()=>{
      const env=window.__E2E__;
      env.observer.disconnect();
      return env.flowWrites;
    });
    assert.equal(writes,0);
    assert.equal(await prompt.inputValue(),"Notes to keep");
    assert(await page.locator('[data-action="conversation-actions"]').isVisible());
    if (process.env.RSI_WEB_REPORT) await page.screenshot({path:join(process.env.RSI_WEB_REPORT,"reading-"+locale+".png")});
    await page.evaluate(()=>{ const env=window.__E2E__;env.removeMain=env.installMain(); });
    assert(await focused(shared));
    assert.equal(await page.evaluate(()=>window.__E2E__.section.isActionValid()),false);
    assert.equal(await session.count(),0);
    await page.evaluate(()=>window.__E2E__.removeMain());
    assert(await focused(session));
    await page.evaluate(()=>window.__E2E__.removeSession());
    assert(await focused(transcript));
    await transcript.getByText("Question 39",{exact:true}).waitFor();
    assert.equal(await prompt.inputValue(),"Notes to keep");
    await page.evaluate(()=>{
      const env=window.__E2E__;
      env.controller.store.setState(s=>({...s,
        entries:Array.from({length:240},(_,i)=>({id:"m"+i,role:"user",text:"Question "+i})),
      }));
    });
    const position = () => transcript.evaluate(async el=>{
      for (let i=0;i<3;i++) await new Promise(requestAnimationFrame);
      return el.scrollTop;
    });
    await position();
    await transcript.evaluate(el=>el.scrollTop=Math.floor(el.scrollHeight*0.35));
    await position();
    const offset = await position();
    assert(offset>0);
    await page.evaluate(()=>{ const env=window.__E2E__;env.removeSession=env.installSession(); });
    await session.waitFor();
    await page.evaluate(()=>window.__E2E__.removeSession());
    assert.equal(await position(),offset,"resume the same reading position");
    await page.evaluate(()=>{
      const env=window.__E2E__;
      env.installMain();
      env.installSession();
    });
    await page.evaluate(()=>window.__E2E__.controller.selectWorkspace(window.__E2E__.wsA,"blank"));
    assert.equal(await page.evaluate(()=>window.__E2E__.primary.sessionId),null);
    assert(await shared.isVisible());
    assert(await transcript.isHidden(), "shared reading remains exclusive in a private draft");
    assert(await page.locator(".rsi-empty-state").isHidden());
    await page.evaluate(()=>window.__E2E__.controller.selectSession("sess_b"));
    await shared.focus();
    await page.evaluate(()=>window.__E2E__.slots.discardGeneration("reading@1"));
    assert(await transcript.isVisible());
    assert(await page.locator("#rsi-tab-chat").isVisible());
    const log = await page.evaluate(()=>window.__E2E__.readers);
    console.info("reading lifecycle",JSON.stringify({writes,log}));
    for (const id of ["primary","section"]) {
      const rows = log.filter(row=>row[0]===id);
      assert(rows.length>1 && rows.length%2===0 && rows.every((row,i)=>(row[1]==="retired")===!!(i%2)));
    }
  } finally { await page.close(); }
}

async function checkHeaderSelection(context, origin, locale) {
  const page = await context.newPage();
  try {
    await page.setViewportSize({width:320,height:700});
    await page.goto(origin+"/workbench");
    const prompt = page.locator("textarea[name=prompt]");
    await prompt.fill("Title draft");
    const header = page.locator(".rsi-topbar");
    await header.locator('[data-action="conversation-actions"]').focus();
    const title = locale === "en" ? "Project notes" : "项目笔记";
    const summary = locale === "en" ? "Overview" : "概览";
    await page.evaluate(({title,summary}) => {
      const env = window.__E2E__;
      const plugin = env.slots.forGeneration("header@1","header");
      env.headers = [];
      const register = (id,slot,label) => plugin.register({id,slot,order:0,render(host,ctx) {
        const button = document.createElement("button");
        button.textContent = label;
        button.className = "rsi-btn";
        host.append(button);
        env[id] = ctx;
        env.headers.push([id,ctx.sessionId,ctx.props?.hideChrome]);
        return () => env.headers.push([id,"retired"]);
      }});
      register("leading","conversation.header.leading","A");
      register("title","conversation.session.header",title);
      env.replace = () => { env.release = register("whole","conversation.header",summary); };
    },{title,summary});
    const get = name => page.getByRole("button",{name,exact:true});
    const leading = get("A");
    const active = btn => btn.evaluate(el=>el===document.activeElement);
    const current = key => page.evaluate(key=>window.__E2E__[key].isActionValid(),key);
    const button = get(title);
    assert(await header.isHidden(),"Session headers can replace the built-in navigation");
    assert(await active(button));
    assert(await leading.isVisible());
    const drawer = async () => {
      const toggle = page.locator('main [data-action=toggle-navigation]:visible');
      const box = await toggle.boundingBox();
      assert(box.width>=44 && box.height>=44);
      await toggle.tap();
      const nav = page.locator("#rsi-navigation");
      await nav.waitFor();
      await page.keyboard.press("Escape");
      await nav.waitFor({state:"hidden"});
      assert(await active(toggle));
    };
    await drawer();
    await button.focus();
    const hide = () => page.evaluate(()=>window.__E2E__.title.props.hideChrome);
    assert.equal(await hide(),true);
    await page.evaluate(()=>window.__E2E__.controller.store.setState(s=>({...s,
      entries:[{id:"header",role:"user",text:"Meeting"}],
    })));
    assert.equal(await hide(),false);
    assert(await active(button),"the first message keeps keyboard focus");
    await page.keyboard.press("Shift+Tab");
    await page.keyboard.press("Tab");
    assert(await active(button));
    const ring = await button.evaluate(el => {
      const style = getComputedStyle(el);
      const edge = parseFloat(style.outlineWidth) + parseFloat(style.outlineOffset);
      const box = el.getBoundingClientRect();
      const host = el.closest("[data-slot]").getBoundingClientRect();
      return [box.left-host.left-edge,box.top-host.top-edge,host.bottom-box.bottom-edge];
    });
    console.info("visible header ring",JSON.stringify(ring));
    assert(ring.every(space=>space>=0));
    assert.equal(await prompt.inputValue(),"Title draft");
    if (process.env.RSI_WEB_REPORT) await page.screenshot({path:join(process.env.RSI_WEB_REPORT,"session-header-"+locale+".png")});
    await button.focus();
    await page.evaluate(()=>window.__E2E__.replace());
    assert.equal(await current("title"),false);
    assert(await get(summary).isVisible());
    assert(await leading.isHidden());
    await drawer();
    await page.evaluate(()=>window.__E2E__.controller.selectWorkspace(window.__E2E__.wsA,"blank"));
    assert.equal(await page.evaluate(()=>window.__E2E__.whole.sessionId),null);
    assert(await get(summary).isVisible());
    await get(summary).focus();
    await page.evaluate(()=>window.__E2E__.release());
    assert.equal(await current("whole"),false);
    assert(await header.isVisible());
    assert(await header.locator('[data-action="open-inspector"]').evaluate(el=>el===document.activeElement));
    await page.evaluate(()=>window.__E2E__.controller.selectSession("sess_b"));
    assert(await button.isVisible());
    await button.focus();
    await page.evaluate(()=>window.__E2E__.slots.discardGeneration("header@1"));
    assert(await header.isVisible());
    assert(await active(header.locator('[data-action="conversation-actions"]')));
    const releases = await page.evaluate(() => {
      const {app,slots} = window.__E2E__;
      let n = 0;
      slots.inject("conversation.header",()=>()=>{ n++; });
      app.dispose();
      return n;
    });
    assert.equal(releases,1,"header disposal releases active injectors");
    const log = await page.evaluate(()=>window.__E2E__.headers);
    console.info("header lifecycle",JSON.stringify(log));
    for (const name of ["title","whole"]) {
      const rows = log.filter(row=>row[0]===name);
      assert(rows.length>1 && rows.every((row,i)=>(row[1]==="retired")===!!(i%2)));
    }
  } finally { await page.close(); }
}

async function checkDecisionControls(context, origin, locale) {
  const page = await context.newPage();
  try {
    await page.goto(origin+'/workbench');
    await page.locator("textarea[name=prompt]").waitFor();
    const inspect = locale === "en" ? "Inspect call" : "查看调用";
    const copy = locale === "en" ? "Use plan text" : "使用计划文本";
    const publish = (kind, revision) => page.evaluate(({kind,revision}) => {
      const {controller} = window.__E2E__;
      controller.store.setState(s=>({...s,
        approvals: kind === "tool" ? [{
          id:"prepared", subject:{session_id:"child",turn_id:"t",effect_id:"cmd"},
          action:"run tool read_file", reason:"Inspect release notes",
          review:{request_sha256:revision.repeat(64),arguments:{path:"notes.md"},cwd:"/work",sandbox:"read-only"},
        }] : [],
        questions: kind === "plan" ? [{
          id:"plan",turn_id:"t1",questions:[{id:"doc",prompt:"Plan "+revision,options:[]}],
          review:{binding:"private-"+revision,choices:[{id:"request_changes",label:"Revise"}]},
        }] : [],
      }));
    },{kind,revision});
    const plans = page.locator('[data-question-id=plan]');
    const review = plans.locator(".rsi-review-document");
    const feedback = plans.locator("textarea");
    const approvals = page.locator('[data-approval-id=prepared]');
    const allow = approvals.locator('[data-action=approve-tool]');
    const counts = () => page.evaluate(()=>window.__E2E__.rpcLog.filter(c=>/\/answer-(question|approval)\//.test(c.path)).length);
    await publish("plan","A");
    const stale = await plans.getByText("Revise",{exact:true}).elementHandle();
    await publish("plan","B");
    const before = await counts();
    await stale.evaluate(el => el.click());
    assert.equal(await counts(),before,"a retired review cannot send a decision");
    assert.equal(await page.locator('[data-review-binding]').count(),0);
    await page.evaluate(({inspect,copy}) => {
      const env = window.__E2E__;
      const plugin = env.slots.forGeneration("decisions@1","decisions");
      env.events = [];
      const register = (slot,id,label) => plugin.register({slot,id,order:0,render(host,ctx) {
        const button = document.createElement("button");
        button.type = "button";
        button.className = "rsi-btn";
        button.textContent = label;
        button.onclick = () => {
          if (ctx.isActionValid()) env.read = ctx.props.review?.plan ?? ctx.props.callId;
        };
        host.append(button);
        env.current = ctx;
        env.events.push(["mount",id]);
        return () => { env.events.push(["retire",id]); };
      }});
      register("conversation.approval.detail","detail",inspect);
      register("conversation.plan-review.actions","plan",copy);
    }, {inspect,copy});
    const action = plans.getByRole("button",{name:copy});
    await action.click();
    assert.equal(await page.evaluate(()=>window.__E2E__.read),"Plan B");
    const props = () => page.evaluate(()=>window.__E2E__.current.props);
    const first = await props();
    assert.deepEqual(first,{requestKey:first.requestKey,review:{id:"plan",plan:"Plan B"}});
    await feedback.fill("keep feedback");
    await publish("plan","B");
    assert.equal(await feedback.inputValue(),"keep feedback");
    await action.focus();
    if (process.env.RSI_WEB_REPORT) await page.screenshot({path:join(process.env.RSI_WEB_REPORT,"plan-tools-"+locale+".png")});
    await page.evaluate(()=>{ window.__E2E__.previous = window.__E2E__.current; });
    await publish("plan","C");
    assert.equal(await review.textContent(),"Plan C");
    assert.notEqual((await props()).requestKey,first.requestKey);
    assert.equal(await page.evaluate(()=>window.__E2E__.previous.isActionValid()),false);
    await publish("tool","a");
    const original=await allow.elementHandle();
    const covered=await page.evaluate(()=>{
      const env=window.__E2E__;
      env.layouts=[];
      env.unlayout=env.slots.forGeneration("layout@1","layout").registerFactory("conversation.approval.card",{
        render(host,ctx) {
          env.layouts.push(ctx);
          const panel=document.createElement("div");
          panel.id="approval-layout";
          host.append(panel);
          if (env.layouts.length===1) ctx.props.placeContent(panel);
        },
      });
      return env.layouts.length;
    });
    console.info("approval layouts",covered);
    assert.equal(covered,1);
    assert.ok(await original.evaluate(el=>el.isConnected&&el.closest("#approval-layout")!==null));
    const scope=await page.evaluate(()=>{
      const {props}=window.__E2E__.layouts[0];
      return [Object.keys(props).sort(),props.callId,props.ownerSessionId];
    });
    assert.deepEqual(scope,[["callId","ownerSessionId","placeContent","requestKey"],"prepared","child"]);
    const details = approvals.getByRole("button",{name:inspect});
    await details.click();
    assert.deepEqual(await props(),{callId:"prepared",ownerSessionId:"child"});
    assert.equal(await page.evaluate(()=>window.__E2E__.read),"prepared");
    const previous = await allow.elementHandle();
    await publish("tool","b");
    const live=await page.evaluate(()=>{
      const env=window.__E2E__;
      env.layouts[0].props.placeContent(document.body);
      return [env.layouts.length,env.layouts[0].props.requestKey!==env.layouts[1].props.requestKey,
        env.layouts[0].isActionValid(),env.layouts[1].isActionValid()];
    });
    console.info("approval owners",JSON.stringify(live));
    assert.deepEqual(live,[2,true,false,true]);
    assert.equal(await approvals.count(),1);
    assert.ok((await approvals.locator("pre").textContent()).includes("notes.md"));
    assert.ok(await allow.isVisible());
    const retained=await allow.elementHandle();
    await allow.focus();
    await page.evaluate(()=>window.__E2E__.unlayout());
    assert.ok(await retained.evaluate(el=>el===document.activeElement));
    await previous.evaluate(el=>el.click());
    assert.equal(await counts(),before,"a stale approval cannot authorize a replacement");
    await details.focus();
    if (process.env.RSI_WEB_REPORT) await page.screenshot({path:join(process.env.RSI_WEB_REPORT,"approval-tools-"+locale+".png")});
    await page.evaluate(()=>window.__E2E__.slots.discardGeneration("decisions@1"));
    assert(await approvals.evaluate(el=>el===document.activeElement));
    assert(await allow.isEnabled());
    assert.equal(await counts(),before);
    const events = await page.evaluate(()=>window.__E2E__.events);
    console.info("decision controls",JSON.stringify(events));
    assert.deepEqual(events,["plan","plan","detail","detail"].flatMap(id=>[["mount",id],["retire",id]]));
  } finally { await page.close(); }
}

async function checkComposerReplacement(context, origin, locale) {
  const page = await context.newPage();
  try {
    await page.setViewportSize({width:390,height:700});
    await page.goto(origin+'/workbench');
    const prompt = page.locator('textarea[name=prompt]');
    const draft = 'Keep this text';
    await prompt.fill(draft);
    const greeting = locale === "en" ? "Continue editing" : "继续编辑";
    const choose = locale === "en" ? "Choose folder" : "选择目录";
    await prompt.evaluate((el, greeting) => {
      const env = window.__E2E__;
      env.input = el;
      el.setSelectionRange(1, 7);
      env.mounts = 0;
      env.releases = 0;
      const plugin = env.slots.forGeneration("resume@1","resume");
      env.release = plugin.register({slot:"conversation.composer",id:"resume",order:0,
        select: ctx => ctx.props.sessionId === "sess_a",
        render(host,ctx) {
          env.composer = ctx;
          env.mounts++;
          const button = document.createElement("button");
          button.className = "rsi-btn";
          button.textContent = greeting;
          button.onclick = () => { if (ctx.isActionValid()) env.release(); };
          host.append(button);
          return () => { env.releases++; };
        },
      });
    },greeting);
    const button = page.getByRole('button',{name:greeting,exact:true});
    const focused = loc => loc.evaluate(el => document.activeElement === el);
    assert(await prompt.isHidden(), "a selected composer hides the native editor");
    const checkFocus = async control => {
      assert(await focused(control));
      if (await page.evaluate(()=>matchMedia("(pointer:coarse)").matches)) {
        const box = await control.boundingBox();
        console.info("composer action",box.height);
        assert(box.height >= 44 && box.width >= 44);
        assert(await control.evaluate(el => {
          const {x,y,width,height} = el.getBoundingClientRect();
          return [-21,0,21].every(dy=>el.contains(document.elementFromPoint(x+width/2,y+height/2+dy)));
        }));
      }
    };
    await checkFocus(button);
    const snapshot = () => page.evaluate(() => {
      const env = window.__E2E__;
      const {session,pendingInteraction} = env.composer.props;
      return [env.mounts, env.releases, session, pendingInteraction ?? null];
    });
    const session = {sessionId:"sess_a",running:false,blank:true};
    assert.deepEqual(await snapshot(),[1,0,session,null]);
    await page.evaluate(() => {
      const {controller} = window.__E2E__;
      const send = document.querySelector('[data-action=send-prompt]');
      send.click();
      controller.store.setState(s=>({...s,lastError:""}));
    });
    assert.equal(await prompt.inputValue(), draft);
    assert.deepEqual(await snapshot(),[1,0,session,null]);
    await page.evaluate(() => window.__E2E__.controller.store.setState(s=>({...s,
      questions:[{id:"q1",turn_id:"t1",questions:[{id:"which",prompt:"Which folder?",options:[]}]}],
    })));
    await page.evaluate(() => window.__E2E__.controller.store.setState(s=>({...s,
      approvals:[],questions:s.questions.map(q=>({...q})),
    })));
    console.info("composer status",JSON.stringify(await snapshot()));
    const key = (await snapshot())[3].key;
    assert.equal(typeof key, "string");
    assert.deepEqual(await snapshot(),[2,1,session,{key,sessionId:"sess_a",kind:"question"}]);
    assert(await focused(button));
    assert(await page.getByText("Which folder?", {exact:true}).isVisible());
    if (process.env.RSI_WEB_REPORT) await page.screenshot({path:join(process.env.RSI_WEB_REPORT,"composer-replacement-"+locale+".png")});
    const replacePlan = binding => page.evaluate(binding => window.__E2E__.controller.store.setState(s=>({...s,
      questions:[{...s.questions[0],review:{binding, choices:[{id:"request_changes",label:"Revise"}]}}],
    })), binding);
    await replacePlan("first");
    const first = (await snapshot())[3];
    assert.deepEqual(first, {key:first.key, sessionId:"sess_a", kind:"plan-review"});
    assert.notEqual(first.key,key);
    await replacePlan("second");
    const second = (await snapshot())[3];
    assert.notEqual(first.key,second.key);
    assert.notEqual(second.key,"second");
    assert(await focused(button));
    await button.click();
    assert(await focused(prompt));
    assert.deepEqual(await prompt.evaluate(el=>[el===window.__E2E__.input,el.value,el.selectionStart,el.selectionEnd]),
      [true,draft,1,7]);
    assert.equal(await page.evaluate(()=>window.__E2E__.composer.isActionValid()),false);
    await page.evaluate(()=> {
      const {controller,slots}=window.__E2E__;
      slots.discardGeneration("resume@1");
      controller.selectWorkspace(null,"blank");
    });
    await prompt.focus();
    await page.evaluate(choose => {
      const env = window.__E2E__;
      env.seats = [];
      env.slots.forGeneration("bar@1","bar").register({slot:"conversation.composer.bar",id:"bar",order:1,
        render(host,ctx) {
          const {occurrence,variant,disabled,placeholder,onRequestWorkspace} = ctx.props;
          env.seats.push([ctx.sessionId,occurrence,variant,Boolean(disabled),Boolean(placeholder)]);
          if (disabled) env.choose = onRequestWorkspace;
          const button = document.createElement('button');
          button.textContent = choose;
          button.onclick = onRequestWorkspace;
          host.append(button);
        },
      });
    },choose);
    const workspace = page.getByRole("button",{name:choose,exact:true});
    await checkFocus(workspace);
    await workspace.click();
    const dialog = page.locator("dialog.rsi-workspace-picker");
    await dialog.waitFor();
    await page.keyboard.press("Escape");
    await dialog.waitFor({state:"detached"});
    await page.evaluate(async()=>{
      const {controller,wsA,choose}=window.__E2E__;
      controller.selectWorkspace(wsA,"blank");
      choose();
      await controller.selectSession("sess_b");
    });
    assert.equal(await dialog.count(),0);
    const seats = await page.evaluate(()=>window.__E2E__.seats);
    console.info("composer bars",JSON.stringify(seats));
    assert.deepEqual(seats,[[null,"main","hero",true,true],[null,"main","hero",false,false],["sess_b","main","composer",false,false],
      ["sess_b","main","hero",false,false]]);
    await workspace.focus();
    await page.evaluate(()=>window.__E2E__.slots.discardGeneration("bar@1"));
    assert(await focused(prompt));
    assert(await prompt.evaluate(el=>el===window.__E2E__.input));
  } finally { await page.close(); }
}

async function checkInputHint(context, origin, locale) {
  const page = await context.newPage();
  try {
    await page.setViewportSize({width:390,height:700});
    await page.goto(origin+'/workbench');
    const prompt = page.locator('textarea[name=prompt]');
    await prompt.focus();
    const guide = locale === "en" ? "Describe the bug" : "描述遇到的问题";
    const normal = await prompt.getAttribute("placeholder");
    const label = await prompt.getAttribute("aria-label");
    await page.evaluate(guide => {
      const env = window.__E2E__;
      const plugin = env.slots.forGeneration("guide@1","guide");
      const slot = "conversation.input.placeholder";
      const log = env.guides = {select:0, sessions:[], retired:0};
      plugin.register({slot, id:"broken",order:0,render(host) {
        host.textContent = "discarded";
        throw new Error("test");
      }});
      plugin.register({slot,id:"guide",order:1,
        select(ctx) {
          log.select++;
          return !ctx.isActionValid() && ctx.props.sessionId === "sess_a";
        },
        render(host,ctx) {
          log.sessions.push(ctx.sessionId);
          const el = document.createElement("strong");
          el.textContent = guide;
          host.append(el);
          return () => log.retired++;
        },
      });
      plugin.register({slot,id:"other",order:2,render(host){ host.textContent=""; }});
    },guide);
    const check = async placeholder => {
      assert.equal(await prompt.getAttribute("placeholder"),placeholder);
      assert.equal(await page.getByRole("textbox",{name:label,exact:true}).evaluate(el => el.name), "prompt");
      assert.equal(await prompt.getAttribute("aria-description"),placeholder === guide ? guide : null);
    };
    await check(guide);
    if (process.env.RSI_WEB_REPORT) await page.screenshot({path:join(process.env.RSI_WEB_REPORT,'input-guide-'+locale+'.png')});
    const counts = () => page.evaluate(() => window.__E2E__.guides);
    const before = await counts();
    assert.deepEqual(before,{select:1,sessions:["sess_a"],retired:0});
    await prompt.pressSequentially("abc");
    const mutations = await prompt.evaluate(el => {
      const observer = new MutationObserver(() => {});
      observer.observe(el,{attributes:true,attributeFilter:['aria-label','aria-description','placeholder']});
      for (let i = 0; i < 100; ++i) el.dispatchEvent(new InputEvent("input",{bubbles:true}));
      return observer.takeRecords().length;
    });
    assert.equal(mutations,0);
    assert.equal(await prompt.getAttribute('aria-label'),label);
    assert.deepEqual(await counts(),{...before,retired:1});
    await prompt.fill("");
    await check(guide);
    const compose = type => prompt.evaluate((el,type) => el.dispatchEvent(
      new CompositionEvent(type,{data:"",bubbles:true})), type);
    await compose('compositionstart');
    await check("");
    await prompt.evaluate(el => el.dispatchEvent(new InputEvent("input",{bubbles:true,isComposing:true})));
    await check("");
    await compose('compositionend');
    await check(guide);
    const files = count => page.evaluate(count => {
      window.__E2E__.controller.store.getSnapshot().draft.media.setState({
        files:count ? [{id:"f",name:"readme.txt",bytes:12}] : [],uploading:0,
      });
    },count);
    await files(1);
    await check("");
    await files(0);
    await check(guide);
    await compose('compositionstart');
    const during = await counts();
    await prompt.evaluate(el => {
      el.value = "中文";
      el.dispatchEvent(new CompositionEvent('compositionend',{bubbles:true,data:el.value}));
      el.dispatchEvent(new InputEvent('input',{bubbles:true,inputType:"insertCompositionText",data:el.value}));
    });
    assert.deepEqual(await counts(),during,'compositionend sees committed text before the trailing input');
    await prompt.fill('/plan');
    await page.getByRole('option',{name:/\/plan\b/}).click();
    const command = page.locator('[data-command-pill=plan]');
    await command.waitFor();
    assert.equal(await prompt.inputValue(),"");
    await check("");
    await command.getByRole("button").click();
    await check(guide);
    await page.evaluate(async () => { await window.__E2E__.controller.selectSession('sess_b'); });
    await check(normal);
    await page.evaluate(async () => { await window.__E2E__.controller.selectSession('sess_a'); });
    await check(guide);
    await page.evaluate(() => window.__E2E__.controller.store.setState(s => ({...s,connected:false})));
    await check(normal);
    await page.evaluate(() => window.__E2E__.controller.store.setState(s => ({...s,connected:true})));
    await check(guide);
    await page.evaluate(() => window.__E2E__.slots.discardGeneration("guide@1"));
    await check(normal);
    const after = await counts();
    console.info("guide lifecycle",JSON.stringify(after));
    assert.deepEqual(after.sessions,Array(7).fill("sess_a"));
    assert.equal(after.retired,7);
  } finally { await page.close(); }
}

async function checkInputActivity(context, origin, locale) {
  const page = await context.newPage();
  try {
    await page.setViewportSize({width:320,height:640});
    await page.goto(origin + '/workbench');
    const prompt = page.locator('textarea[name=prompt]');
    await prompt.fill('Draft');
    await page.evaluate(() => {
      const env = window.__E2E__;
      env.controller.store.setState(s => ({...s,activeSessionRunning:true}));
      env.actions = [];
      env.attach = () => env.slots.forGeneration('test@1','test').register({
        id:"voice", slot:"conversation.input.activity", order:1, render(host, ctx) {
          const {locked,onActiveChange} = ctx.props;
          env.actions.push(ctx);
          const toggle = document.createElement("button");
          toggle.className = "rsi-btn-ghost";
          toggle.textContent = "Mic";
          toggle.disabled = locked;
          toggle.setAttribute('aria-expanded','false');
          toggle.onclick = () => {
            const active = toggle.getAttribute('aria-expanded') !== 'true';
            toggle.setAttribute('aria-expanded',String(active));
            toggle.textContent = active ? "Close mic" : "Mic";
            onActiveChange(active);
          };
          host.append(toggle);
        },
      });
      env.attach();
    });
    const bar = page.locator('.rsi-composer-bar');
    const mic = bar.getByRole("button",{name:"Mic",exact:true});
    const collapse = bar.getByRole("button",{name:"Close mic",exact:true});
    const model = bar.locator('.rsi-model-trigger');
    const launcher = bar.locator('[data-action=composer-actions]');
    const send = bar.locator('[data-action=send-prompt]');
    const stop = bar.locator('[data-action=stop-turn]');
    const fits = async () => {
      assert(await bar.evaluate(el => el.scrollWidth <= el.clientWidth + 1), 'activity overflows the composer');
      await send.click({trial:true});
      await stop.click({trial:true});
    };
    await mic.waitFor();
    if (await page.evaluate(() => matchMedia('(pointer: coarse)').matches)) {
      const {width,height} = await mic.boundingBox();
      assert(width >= 44 && height >= 44);
    }
    await fits();
    if (process.env.RSI_WEB_REPORT) await page.screenshot({path:join(process.env.RSI_WEB_REPORT,'input-compact-'+locale+'.png')});
    await mic.click();
    assert(await model.isHidden() && await launcher.isHidden());
    assert(await prompt.isEditable());
    await prompt.press("End");
    await page.keyboard.type(" more");
    await fits();
    if (process.env.RSI_WEB_REPORT) await page.screenshot({path:join(process.env.RSI_WEB_REPORT,'input-activity-'+locale+'.png')});
    await collapse.focus();
    await page.keyboard.press("Space");
    assert(await model.isVisible() && await launcher.isVisible());
    await launcher.click();
    await page.locator('.rsi-autocomplete').waitFor();
    await page.evaluate(() => window.__E2E__.actions.at(-1).props.onActiveChange(true));
    assert(await page.locator('.rsi-autocomplete').isHidden());
    await mic.focus();
    await page.evaluate(() => {
      const env = window.__E2E__;
      const previous = env.actions.at(-1);
      env.attach();
      previous.props.onActiveChange(true);
    });
    assert(await prompt.evaluate(el => document.activeElement === el));
    assert(await launcher.isVisible());
    await mic.click();
    await page.evaluate(() => window.__E2E__.controller.store.setState(s => ({...s,connected:false})));
    assert(await mic.isDisabled() && await model.isVisible());
    await page.evaluate(() => window.__E2E__.controller.store.setState(s => ({...s,connected:true})));
    await mic.click();
    await page.evaluate(() => {
      const env = window.__E2E__;
      env.controller.selectWorkspace(env.wsA,'blank');
      env.actions.at(-1).props.onActiveChange(true);
    });
    assert(await mic.isHidden() && await launcher.isVisible());
    await page.evaluate(async () => { await window.__E2E__.controller.selectSession('sess_a'); });
    await mic.click();
    await page.evaluate(() => {
      const env = window.__E2E__;
      env.slots.discardGeneration('test@1');
      env.actions.at(-1).props.onActiveChange(true);
    });
    assert(await prompt.evaluate(el => el === document.activeElement));
    assert.equal(await prompt.inputValue(),'Draft more');
    assert(await launcher.isVisible() && await model.isVisible());
    await page.evaluate(() => { window.__E2E__.attach(); });
    await launcher.focus();
    await prompt.evaluate(el => {
      const env = window.__E2E__;
      el.addEventListener('focus',() => env.slots.discardGeneration('test@1'),{once:true});
      env.actions.at(-1).props.onActiveChange(true);
    });
    assert(await mic.isHidden());
    assert(await launcher.isVisible(), 'a control retired during focus cannot keep the toolbar hidden');
  } finally { await page.close(); }
}

async function checkPickerSeats(context, origin, locale) {
  const page = await context.newPage();
  try {
    await page.setViewportSize({width:390, height:844});
    await page.goto(origin + '/workbench');
    const prompt = page.locator('textarea[name=prompt]');
    await prompt.fill('Draft');
    await page.evaluate(() => {
      const env = window.__E2E__;
      const {controller,slots} = env;
      const model = {deployment:'alpha',model:'chat'};
      controller.setup.cachedDescription = () => ({profile:{}});
      controller.setup.store.setState(s => ({...s, allowed:true, configuredModels:[model]}));
      controller.store.setState(s => ({...s, sessionModelSelection:{model, reasoning_effort:null}}));
      controller.listSessionCommands = async () => ({
        revision:{kind:"durable",control_seq:5},
        commands:[{id:"rsi.permission.select",name:"permission",description:"",inputKind:"none"}],
      });
      const plugin = slots.forGeneration('selectors@1','selectors');
      env.labels = [];
      plugin.register({id:'label', slot:'conversation.input.model.label', order:1, render(host,ctx) {
        env.labels.push(ctx);
        host.textContent = "Alpha";
      }});
      env.seats = [];
      env.take = name => plugin.register({
        slot:'conversation.input.'+name, id:name, order:1,
        render(host,ctx) {
          env.seats.push({name,ctx});
          const button = document.createElement("button");
          button.className = "rsi-btn-ghost";
          button.textContent = name === 'model' ? 'Route' : 'Access';
          button.disabled = ctx.props.locked;
          host.append(button);
        },
      });
    });
    const model = page.locator('.rsi-model-trigger');
    const permission = page.locator('.rsi-permission-trigger');
    await model.click();
    await page.locator('.rsi-model-menu:popover-open [data-action="choose-model"]').first().focus();
    await page.evaluate(() => { window.__E2E__.take('model'); });
    assert(await prompt.evaluate(el => document.activeElement === el));
    assert.equal(await model.count(), 0);
    assert(await page.evaluate(() => {
      const {labels} = window.__E2E__;
      return labels.length > 0 && labels.every(ctx => !ctx.isActionValid());
    }));
    const access = page.getByRole('button',{name:'Access',exact:true});
    const route = page.getByRole('button',{name:'Route',exact:true});
    await page.evaluate(() => {
      const env = window.__E2E__;
      env.controller.hostOwner.setState(true);
      const stream = [...env.streams.values()].find(s => s.path.endsWith('/session/surface-observe/8/stream'));
      stream.handlers.onItem({target:stream.req.target,source:'projections',body:{
        cursor:{kind:'durable',control_seq:10,fact_seq:10},entries:[
          {producer:'rsi.permission.view',content:{kind:'value',value:{sandbox:'read-only',approval:'ask'}}}]}});
      env.saved = Promise.withResolvers();
      env.permissions = [];
      env.controller.executeSessionCommand = (name, mode) => {
        env.permissions.push([name,mode]);
        return env.saved.promise;
      };
    });
    await permission.click();
    await page.locator('[data-permission-preset=danger-full-access]').click();
    const dialog = page.locator('dialog.rsi-risk-dialog[open]');
    await dialog.waitFor();
    await page.evaluate(() => { window.__E2E__.release = window.__E2E__.take('permission'); });
    assert.equal(await dialog.count(),0);
    assert(await prompt.evaluate(el => document.activeElement === el), 'restore focus after retiring a confirmation');
    await page.evaluate(() => window.__E2E__.release());
    await permission.click();
    await page.locator('[data-permission-preset=workspace-write]').click();
    const primary = page.locator('[data-action=send-prompt]');
    assert(await primary.isDisabled());
    await page.evaluate(async () => {
      const env = window.__E2E__;
      env.take('permission');
      env.saved.resolve(true);
      await env.saved.promise;
    });
    assert.deepEqual(await page.evaluate(() => window.__E2E__.permissions),[['rsi.permission.select','workspace-write']]);
    assert(await primary.isEnabled(), 'a pending save must release Send even during a picker takeover');
    assert.equal(await permission.count(),0);
    for (const button of [route,access]) {
      const {width,height} = await button.boundingBox();
      if (await page.evaluate(() => matchMedia('(pointer: coarse)').matches)) {
        assert(width >= 44 && height >= 44);
      }
      await button.click();
      assert(await button.isEnabled());
    }
    if (process.env.RSI_WEB_REPORT) await page.screenshot({path:join(process.env.RSI_WEB_REPORT,'picker-seats-'+locale+'.png')});
    const launcher = page.locator('[data-action=composer-actions]');
    const commands = page.locator('[data-trigger-kind=command]');
    await launcher.click();
    await commands.filter({hasText:'/clear'}).waitFor();
    assert.equal(await commands.filter({hasText:/\/(model|permission)/}).count(),0);
    await page.keyboard.press("Escape");
    await route.focus();
    await page.evaluate(() => window.__E2E__.controller.store.setState(s => ({...s,connected:false})));
    assert(await route.isDisabled() && await access.isDisabled());
    assert(await prompt.evaluate(el => document.activeElement === el));
    await page.evaluate(() => {
      const env = window.__E2E__;
      env.controller.store.setState(s => ({...s,connected:true}));
      env.controller.selectWorkspace(env.wsA,'blank');
    });
    assert.equal(await route.count(),0);
    assert.equal(await access.count(),0);
    assert(await model.isVisible());
    assert.equal(await permission.count(),1);
    assert(await page.evaluate(() => window.__E2E__.seats.every(({ctx}) => ctx.sessionId && !ctx.isActionValid())));
    await page.evaluate(async () => { await window.__E2E__.controller.selectSession("sess_a"); });
    await route.focus();
    await page.evaluate(() => window.__E2E__.slots.discardGeneration("selectors@1"));
    assert(await prompt.evaluate(el => document.activeElement === el));
    assert.equal(await prompt.inputValue(),'Draft');
    assert(await model.isVisible());
    await launcher.click();
    await commands.filter({hasText:'/model'}).click();
    await page.locator('.rsi-model-menu:popover-open').waitFor();
    assert(await page.evaluate(() => window.__E2E__.seats.every(({ctx}) => !ctx.isActionValid())));
  } finally { await page.close(); }
}

async function checkModelExtensions(context, origin, locale) {
  const page = await context.newPage();
  try {
    await page.setViewportSize({width:390, height:844});
    await page.goto(origin + '/workbench');
    await page.locator('textarea[name=prompt]').fill('Draft');
    await page.evaluate(() => {
      const {controller} = window.__E2E__;
      const configuredModels = ['lab','lab/vendor'].map(deployment => ({deployment, model:'chat:v1'}));
      controller.setup.cachedDescription = () => ({profile:{}});
      controller.setup.store.setState(s => ({...s, allowed:true, configuredModels, defaultModel:configuredModels[1]}));
      controller.store.setState(s => ({...s, sessionModelSelection:{model:configuredModels[1], reasoning_effort:null}, sessionModelUnavailableReason:null}));
    });
    const trigger = page.locator('[data-action="model-options"]');
    assert.equal(await trigger.textContent(), 'chat:v1');
    const base = await trigger.getAttribute('aria-label');
    await trigger.evaluate(button => {
      const {slots} = window.__E2E__.app;
      const label = 'conversation.input.model.label';
      const stop = slots.subscribe(label, () => button.popoverTargetElement.hidePopover());
      button.click();
      const release = slots.register({slot:label, pluginId:'retired', id:'old', order:0, render() {}});
      stop();
      release();
    });
    await trigger.click();
    const menu = page.locator('.rsi-model-menu:popover-open');
    const option = menu.getByRole('button',{name:'Format'});
    assert.equal(await menu.locator('[data-slot="conversation.input.model.label"]').count(), 0,
      'an install racing with close cannot allocate outlets on the next open');
    await page.evaluate(() => {
      const plugin = window.__E2E__.app.slots.forGeneration('format@1', 'format');
      window.__modelLabels = [];
      window.__removeLabel = plugin.register({
        id:'badge', slot:'conversation.input.model.label', order:1,
        render(host, ctx) {
          const {model, provider, selected, placement} = ctx.props;
          host.textContent = (selected ? '★ ' : '') + model.name;
          host.title = provider.id;
          window.__modelLabels.push({ctx, provider:provider.id, placement});
        },
      });
      window.__removeOption = plugin.register({
        id:'option', slot:'conversation.input.model.options', order:1,
        render(host, ctx) {
          const button = document.createElement('button');
          button.className = 'rsi-btn-ghost';
          button.textContent = 'Format';
          button.dataset.modelMenuPane = 'format';
          button.disabled = ctx.props.locked;
          button.onclick = () => ctx.props.openPane({key:'format', title:'Format settings'});
          window.__modelOption = ctx;
          host.append(button);
        },
      });
      window.__removePane = plugin.register({
        id:'pane', key:'format', slot:'conversation.input.model.pane', order:1,
        render(host, ctx) {
          const done = document.createElement('button');
          done.textContent = 'Done';
          done.onclick = ctx.props.dismiss;
          done.className = 'rsi-btn';
          host.append(done);
          window.__modelPane = ctx;
        },
      });
    });
    assert.equal(await trigger.textContent(), '★ chat:v1');
    assert.equal(await trigger.getAttribute('aria-label'), base);
    await menu.locator('[data-action="choose-model"]').click();
    const names = menu.locator('.rsi-model-candidate-title > span:first-child');
    assert.deepEqual(await names.allTextContents(), ['chat:v1','★ chat:v1']);
    await page.keyboard.press('Escape');
    if (process.env.RSI_WEB_REPORT) await page.screenshot({path:join(process.env.RSI_WEB_REPORT,`model-labels-${locale}.png`)});
    await option.press('Enter');
    const pane = menu.getByRole('group',{name:'Format settings'});
    assert(await pane.isVisible());
    assert(await pane.evaluate(el => el.contains(document.activeElement)));
    if (process.env.RSI_WEB_REPORT) await page.screenshot({path:join(process.env.RSI_WEB_REPORT,`model-pane-${locale}.png`)});
    await page.keyboard.press('Escape');
    assert(await option.evaluate(el => el === document.activeElement));
    assert.equal(await menu.locator('[data-slot="conversation.input.model.pane"]').count(), 0);
    await page.evaluate(() => window.__modelPane.props.dismiss());
    assert(await menu.isVisible());
    await option.click();
    await pane.getByRole('button',{name:'Done'}).click();
    assert(await trigger.evaluate(el => el === document.activeElement));
    assert(await page.evaluate(() => !window.__modelOption.isActionValid()));
    const retired = await page.evaluateHandle(() => window.__modelOption.props);
    await trigger.click();
    await retired.evaluate(actions => actions.openPane({key:'format', title:'Format settings'}));
    assert(!(await pane.isVisible()));
    await option.click();
    await page.evaluate(() => window.__removePane());
    assert(await option.evaluate(el => el === document.activeElement));
    await menu.locator('[data-action="choose-model"]').click();
    const restoredNames = await names.evaluateAll(rows => {
      const observer = new MutationObserver(() => {});
      for (const name of rows) observer.observe(name,{childList:true});
      window.__removeLabel();
      const added = observer.takeRecords().reduce((count, record) => count + record.addedNodes.length, 0);
      observer.disconnect();
      return added;
    });
    assert.equal(restoredNames, 2, 'one fallback for each deployment');
    assert.equal(await trigger.textContent(), 'chat:v1');
    assert.deepEqual(await names.allTextContents(), ['chat:v1','chat:v1']);
    assert(await names.evaluateAll(rows => rows.every(name => name.checkVisibility())),
      'removing the renderer leaves every model name visible');
    await page.keyboard.press('Escape');
    assert(await option.evaluate(el => !matchMedia('(pointer:coarse)').matches || el.offsetHeight >= 44),
      'the option has a touch target');
    assert(await page.evaluate(() => window.__modelLabels.every(({ctx}) => !ctx.isActionValid())));
    if (process.env.RSI_WEB_REPORT) await page.screenshot({path:join(process.env.RSI_WEB_REPORT,`model-options-${locale}.png`)});
    await page.evaluate(() => window.__E2E__.controller.store.setState(s => ({
      ...s, sessionModelSelection:null, sessionModelUnavailableReason:'offline',
    })));
    assert(await trigger.locator('.rsi-model-label > :first-child').isVisible(), 'the unavailable caption remains visible');
    await page.evaluate(() => window.__E2E__.controller.selectSession('sess_b'));
    assert(!(await menu.isVisible()));
    assert(await page.evaluate(() => !window.__modelOption.isActionValid()));
    await page.evaluate(() => window.__removeOption());
    await retired.dispose();
  } finally {
    await page.close();
  }
}

async function checkModelCatalogRefresh(page) {
  await page.evaluate(() => {
    const {controller} = window.__E2E__;
    const configuredModels = Array.from({length:18}, (_,i) => ({deployment:'lab-' + i, model:'aurora'}));
    controller.setup.cachedDescription = () => ({profile:{
      context_window_tokens:150000, image_tool_result:'image', tool_dialect:'json',
      reasoning_efforts:{default:'high', supported:['low','high']},
    }});
    controller.setup.store.setState(s => ({...s, allowed:true, configuredModels, defaultModel:configuredModels[12]}));
  });
  const prompt = page.locator('textarea[name=prompt]');
  await prompt.fill('unsent draft');
  await page.locator('[data-action=model-options]').click();
  const menu = page.locator('.rsi-model-menu:popover-open');
  await menu.locator('[data-action="choose-model"]').click();
  const search = menu.locator('[data-action=search-models]');
  await search.focus();
  const active = () => search.evaluate(input => {
    const option = document.getElementById(input.getAttribute('aria-activedescendant'));
    const {x,y,width,height} = option.getBoundingClientRect();
    return {
      deployment:option.dataset.deployment,
      hit:option.contains(document.elementFromPoint(x+width/2,y+height/2)),
      focused:document.activeElement === input,
    };
  });
  assert.deepEqual(await active(), {deployment:'lab-12',hit:true,focused:true});
  assert(await menu.evaluate(element => element.scrollHeight === element.clientHeight &&
    [...element.querySelectorAll('.rsi-model-candidate')].every(button => {
      const {top,bottom} = button.getBoundingClientRect();
      return [...button.children].every(child => {
        const rect = child.getBoundingClientRect();
        return rect.top >= top && rect.bottom <= bottom;
      });
    })));
  await search.press('ArrowDown');
  await page.evaluate(() => window.__E2E__.controller.setup.store.setState(s =>
    ({...s, configuredModels:[...s.configuredModels].reverse()})));
  assert.deepEqual(await active(), {deployment:'lab-13',hit:true,focused:true});
  await search.fill('no such model');
  await search.press('Enter');
  assert.equal(await prompt.inputValue(), 'unsent draft');
  await page.evaluate(() => window.__E2E__.controller.selectWorkspace(window.__E2E__.wsB, 'blank'));
  await menu.waitFor({state:'hidden'});
}

async function checkModelMenuPlacement(page, locale, mode) {
  await page.evaluate(() => {
    const {controller} = window.__E2E__;
    const configuredModels = Array.from({length:6}, (_,i) => ({deployment:'lab-' + i, model:'chat-' + i}));
    controller.setup.store.setState(s => ({...s, allowed:true, configuredModels, defaultModel:configuredModels[0]}));
  });
  const trigger = page.locator('[data-action="model-options"]');
  await trigger.press('Enter');
  const menu = page.locator('.rsi-model-menu:popover-open');
  await menu.waitFor();
  const openedAtRoot = (await menu.getAttribute('data-pane')) === 'root';
  if (openedAtRoot) await menu.locator('[data-action="choose-model"]').click();
  for (const [width, height] of [[390,844], [320,260], [320,384], [320,385], [320,390], [900,606], [390,844]]) {
    await page.setViewportSize({width,height});
    const edges = await menu.evaluate(async element => {
      await new Promise(resolve => requestAnimationFrame(() => requestAnimationFrame(resolve)));
      const bar = document.querySelector('.rsi-window-bar');
      const {left, top, right, bottom, width, height} = element.getBoundingClientRect();
      return {
        gap: [left, top - (bar?.getBoundingClientRect().bottom ?? 0), innerWidth - right, innerHeight - bottom],
        fits: element.scrollWidth === element.clientWidth,
        reachable: element.contains(document.elementFromPoint(left + width / 2, top + height / 2)),
      };
    });
    assert(edges.fits && edges.reachable && edges.gap.every(edge => edge >= 11.5),
      JSON.stringify({locale,mode,width,height,...edges}));
    if (height === 260) {
      if (process.env.RSI_WEB_REPORT) {
        await page.screenshot({path:join(process.env.RSI_WEB_REPORT,'model-menu-'+mode+'-'+locale+'.png')});
      }
      const search = menu.locator('[data-action="search-models"]');
      await search.press('ArrowUp');
      const target = await search.evaluate(input => {
        const option = document.getElementById(input.getAttribute('aria-activedescendant'));
        const {x,y,width,height} = option.getBoundingClientRect();
        return {
          typeSize: parseFloat(getComputedStyle(input).fontSize),
          search: input.getBoundingClientRect().height,
          height,
          reachable: [y+1,y+height-1].every(top => option.contains(document.elementFromPoint(x+width/2,top))),
        };
      });
      assert(target.reachable && target.height >= 34, JSON.stringify(target));
      if (mode === 'touch') {
        assert(target.typeSize >= 16 && target.search >= 44 && target.height >= 44, JSON.stringify(target));
      }
    }
  }
  if (openedAtRoot) await page.keyboard.press('Escape');
  await page.keyboard.press('Escape');
  await menu.waitFor({state:'hidden'});
  assert(await trigger.evaluate(element => document.activeElement === element));
}

async function checkCompactMacLayout(context, origin, locale) {
  const page = await context.newPage();
  try {
    await page.addInitScript(() => {
      window.__DesktopTest = true;
      Object.defineProperty(navigator, 'platform', {value:'MacIntel'});
    });
    await page.goto(origin + '/workbench');
    await page.waitForFunction(() => !!window.__E2E__);
    const toggle = page.locator('.rsi-topbar [data-action=toggle-navigation]');
    const start = page.locator('.rsi-topbar [data-action=new-session]');
    const drawer = page.locator('#rsi-navigation');
    assert.equal(await start.count(),1);
    assert.equal(await start.getAttribute('aria-label'),locale === 'en' ? 'New Session' : '新会话');
    assert.equal(await start.getAttribute('aria-keyshortcuts'),'Meta+N');
    const original = await start.elementHandle();
    await toggle.press('Tab');
    assert(await original.evaluate(el => el === document.activeElement));
    await toggle.click();
    assert(await original.evaluate(el => el.closest('#rsi-navigation') && el.clientWidth > 0));
    await page.evaluate(() => window.__E2E__.controller.selectWorkspace(window.__E2E__.wsA, 'blank'));
    await drawer.locator('[data-action=toggle-navigation]').click();
    assert(await toggle.isVisible());
    assert(await original.evaluate(el => el.closest('.rsi-topbar') && el.clientWidth >= 28));
    assert.equal(await page.locator('[data-action=new-session]').count(),1);
    await toggle.click();
    await drawer.locator('[data-action=new-session]').press('Enter');
    assert(await drawer.isHidden());
    await page.waitForFunction(() => window.__E2E__.controller.store.getSnapshot().activeSessionId);
    assert(await page.locator('textarea[name=prompt]').evaluate(el => el === document.activeElement));
    assert.equal(await page.evaluate(() => window.__E2E__.rpcLog.filter(r => r.path.includes('/session/create/')).length),1);
    assert(await original.evaluate(el => el.closest('.rsi-topbar') && el.clientWidth >= 28));
  } finally {
    await page.close();
  }
}

async function checkDesktopMenus(context, origin, locale, platform) {
  const page = await context.newPage();
  const en = locale === 'en';
  try {
    await page.addInitScript(platform => {
      window.__DesktopTest = true;
      Object.defineProperty(navigator, 'platform', {value:platform === 'linux' ? 'Linux x86_64' : 'Win32'});
      Object.defineProperty(navigator, 'userAgent', {value:platform === 'linux' ? 'Mozilla/5.0 (X11; Linux x86_64)' : 'Mozilla/5.0 (Windows NT 10.0; Win64; x64)'});
    },platform);
    await page.goto(origin + '/workbench');
    await page.waitForFunction(() => !!window.__E2E__);
    assert.equal(await page.locator('.rsi-window-bar').count(), 1, platform + ' Desktop offers application and editing commands');
    await checkModelMenuPlacement(page, locale, platform);
    const bar = page.getByRole('menubar');
    const application = bar.getByRole('menuitem',{name:en?'Application':'应用',exact:true});
    const edit = bar.getByRole('menuitem',{name:en?'Edit':'编辑',exact:true});
    const choose = async choice => {
      await page.evaluate(value => {window.__DesktopChoice = value;}, choice);
      await application.click();
    };
    await application.waitFor({timeout:3000});
    const toggle = page.locator('[data-action=toggle-navigation]:visible');
    assert.equal(await toggle.count(),1);
    const start = page.locator('.rsi-window-bar [data-action=new-session]');
    assert.equal(await start.count(),1);
    const newButton = await start.elementHandle();
    assert.equal(await start.getAttribute('aria-label'),en?'New Session':'新会话');
    assert.equal(await start.getAttribute('aria-keyshortcuts'),'Control+N');
    await toggle.focus();
    await page.keyboard.press('Tab');
    assert(await newButton.evaluate(el => document.activeElement === el));
    await page.setViewportSize({width:900,height:844});
    await page.waitForFunction(() => !window.__E2E__.app.dock.store.getSnapshot().isCompactViewport);
    assert(await newButton.evaluate(el => document.activeElement === el));
    const left = page.locator('.rsi-pane-left');
    const editor = page.locator('textarea[name=prompt]');
    await page.setViewportSize({width:768,height:844});
    await toggle.click();
    for (const width of [768, 767, 520]) {
      await page.setViewportSize({width,height:844});
      await left.waitFor();
      const available = await editor.evaluate(el => {
        const pane = el.closest('.rsi-pane-main').getBoundingClientRect();
        const r = el.getBoundingClientRect();
        return {width:pane.width,hit:document.elementFromPoint(r.x+r.width/2,r.y+r.height/2)===el};
      });
      assert.deepEqual(available,{width:width-280,hit:true},'The open sidebar leaves the editor usable at '+width);
      await editor.focus();
      assert(await editor.evaluate(el => el === document.activeElement));
    }
    await page.evaluate(() => {
      const {controller, wsA} = window.__E2E__;
      controller.selectWorkspace(wsA, 'blank');
    });
    const preset = page.locator('.rsi-preset-trigger');
    const presetName = en ? 'Default preset' : '默认预设';
    assert.equal(await preset.getAttribute('title'),presetName);
    assert((await preset.getAttribute('aria-label')).endsWith(presetName));
    assert(await preset.locator('span').isHidden());
    await preset.click();
    await page.locator('.rsi-preset-menu [data-preset="notes"]').waitFor();
    await page.keyboard.press('Escape');
    assert(await preset.evaluate(el => el === document.activeElement));
    const workspaces = await page.evaluate(() => {
      const {controller,wsA} = window.__E2E__;
      const {workspaces} = controller.store.getSnapshot();
      controller.store.setState(s => ({...s,workspaces:workspaces.map(w => w.id === wsA
        ? {...w,name:'a-long-workspace-name-'.repeat(10)} : w)}));
      return workspaces;
    });
    await page.setViewportSize({width:1023,height:844});
    assert(await preset.locator('span').evaluate(el => el.clientWidth > 0 && el.scrollWidth <= el.clientWidth),
      'a long workspace name leaves the default preset readable after widening the window');
    await page.evaluate(workspaces => window.__E2E__.controller.store.setState(s => ({...s,workspaces})), workspaces);
    await page.evaluate(() => window.__E2E__.controller.selectSession("sess_a"));
    await page.setViewportSize({width:519,height:844});
    await left.waitFor({state:'hidden'});
    await toggle.click();
    await page.locator('.rsi-drawer-scrim').waitFor();
    assert(await editor.evaluate(el => !!el.closest('[inert]')));
    await page.keyboard.press('Escape');
    await left.waitFor({state:'hidden'});
    assert(await toggle.evaluate(el => el === document.activeElement));
    await page.setViewportSize({width:1100,height:844});
    await left.waitFor();
    await toggle.click();
    await page.evaluate(() => window.__E2E__.app.dock.toggleRight());
    const divider = page.locator('.rsi-inspector-divider');
    await divider.press('End');
    assert.equal(await divider.getAttribute('aria-valuemax'),'700');
    assert.equal((await page.locator('.rsi-pane-right').boundingBox()).width,700);
    assert.equal((await page.locator('.rsi-pane-main:visible').boundingBox()).width,400);
    await toggle.click();
    assert.equal((await page.locator('.rsi-pane-right').boundingBox()).width,420);
    await divider.click();
    await toggle.click();
    assert.equal((await page.locator('.rsi-pane-right').boundingBox()).width,700);
    await toggle.click();
    await page.evaluate(() => window.__E2E__.app.dock.toggleRight());
    await page.setViewportSize({width:390,height:844});
    await start.focus();
    assert.equal(await page.locator('[data-slot="shell.leading"]').count(), 0,
      'the Desktop caption keeps navigation');
    await page.keyboard.press('Tab');
    assert(await application.evaluate(el => document.activeElement === el));
    await toggle.click();
    assert.equal(await toggle.count(),1);
    assert.equal(await start.count(),0);
    assert(await newButton.evaluate(el => el.closest('.rsi-pane-left') && el.clientWidth > 0));
    assert.equal(await toggle.getAttribute('aria-expanded'),'true');
    await toggle.click();
    assert.equal(await toggle.getAttribute('aria-expanded'),'false');
    assert(await newButton.evaluate(el => el.closest('.rsi-window-bar') && el.clientWidth >= 28));
    assert.equal(await page.locator('[data-action=new-session]').count(),1);
    await application.press('ArrowRight');
    assert(await edit.evaluate(el => el === document.activeElement));
    await edit.press('ArrowLeft');
    await page.keyboard.press('ArrowDown');
    const trigger = await application.boundingBox();
    assert.deepEqual(await page.evaluate(() => window.__DesktopMenuTest.operation),
      {kind:'menu',menu:'application',x:Math.round(trigger.x),y:Math.round(trigger.y+trigger.height),locale});
    assert.equal(await application.getAttribute('aria-expanded'),'false');
    assert(await application.evaluate(el => el === document.activeElement));
    const input = page.locator('textarea[name=prompt]');
    await input.fill('abc def');
    await input.evaluate(el => el.setSelectionRange(1,5));
    await edit.click();
    const editRect = await edit.boundingBox();
    const result = await page.evaluate(() => window.__DesktopMenuTest);
    assert.deepEqual(result, {operation:{kind:'menu',menu:'edit',x:Math.round(editRect.x),
      y:Math.round(editRect.y + editRect.height),locale}, editor:'prompt',selection:[1,5]});
    await input.evaluate(el => el.setSelectionRange(2,6));
    await application.focus();
    await page.keyboard.press('End');
    await page.keyboard.press('Enter');
    assert.deepEqual(await page.evaluate(() => [document.activeElement.name, ...window.__DesktopMenuTest.selection]),
      ['prompt',2,6]);
    await page.setViewportSize({width:1440,height:900});
    await choose("settings");
    const settings = page.locator('.rsi-modal[open]');
    await settings.waitFor({timeout:3000});
    const box = await settings.boundingBox();
    assert.deepEqual([box.y,box.height],[60,780]);
    assert.equal(await settings.evaluate(el=> getComputedStyle(el,'::backdrop').top),'40px');
    if (process.env.RSI_WEB_REPORT) await page.screenshot({path:join(process.env.RSI_WEB_REPORT,platform+'-settings-'+locale+'.png')});
    await page.setViewportSize({width:390,height:844});
    const narrow = await settings.boundingBox();
    assert.deepEqual([narrow.y,narrow.height],[40,804]);
    await page.keyboard.press('Tab');
    assert(await settings.evaluate(el => el.contains(document.activeElement)));
    if (process.env.RSI_WEB_REPORT) await page.screenshot({path:join(process.env.RSI_WEB_REPORT,platform+'-narrow-'+locale+'.png')});
    await settings.getByRole('tab',{name:en?'Agent presets':'Agent 预设',exact:true}).click();
    await settings.getByRole('button',{name:/How to use|如何使用/}).first().press('Enter');
    const guide = page.locator('.rsi-preset-guide[open]');
    assert.equal(await guide.evaluate(el => getComputedStyle(el,'::backdrop').top),'40px');
    await page.keyboard.press('Escape');
    await guide.waitFor({state:'hidden'});
    await page.keyboard.press('Escape');
    await page.locator('.rsi-modal[open]').waitFor({state:'hidden'});
    assert(await application.evaluate(el => el === document.activeElement));
    await choose("shortcuts");
    const shortcuts = page.locator('.rsi-shortcuts[open]');
    assert.equal(await shortcuts.evaluate(el => getComputedStyle(el,'::backdrop').top),'40px');
    await page.keyboard.press('Escape');
    await shortcuts.waitFor({state:'hidden'});
    await choose(null);
    assert.equal(await application.getAttribute('aria-expanded'),'false');
    assert.equal(await input.inputValue(),'abc def');
    await start.press('Enter');
    await page.waitForFunction(() => window.__E2E__.rpcLog.some(call => call.path.includes('/session/create/')),null,{timeout:3000});
  } finally {
    await page.close();
  }
}

async function checkHistoryDocuments(context, origin, locale) {
  const page = await context.newPage();
  try {
    await page.setViewportSize({width:1440,height:900});
    await page.goto(origin + "/workbench");
    await page.evaluate(() => {
      const {controller} = window.__E2E__;
      controller.store.setState(s => ({...s, entries:[
        {id:"user-1",turnId:"start",factSeq:1,role:"user",text:"Make a plan."},
        {id:"system-3",turnId:"start",factSeq:3,role:"system",text:"",notice:{kind:"compaction",summary_seq:2}},
        {id:"tool-4",turnId:"start",factSeq:4,role:"tool",text:"",toolName:"plan_write",
          toolResult:{value:{document:{title:"Test plan",body:"## Review\n\n- **Run tests**"}}}},
        {id:"a",turnId:"start",factSeq:5,role:"assistant",text:"Ready for review."},
      ]}));
    });
    const reads = () => page.evaluate(() => window.__E2E__.rpcLog.filter(call=>call.path.includes("/session/history/")).length);
    const document = page.locator(".rsi-history-document");
    await document.locator("strong").filter({hasText:"Run tests"}).waitFor();
    assert.equal(await reads(), 0);
    await page.locator('[data-notice="compaction"]').click();
    await document.getByRole("heading", {name:"Stored summary"}).waitFor();
    assert.equal(await reads(), 1);
    assert.equal(await page.locator('[data-close-document-tab]').count(), 2);
    await page.locator(".rsi-plan-card").click();
    await document.locator("strong").waitFor();
    assert.equal(await page.locator('[data-close-document-tab]').count(), 2);
    await page.locator('[data-close-document-tab="compaction-2"]').click();
    assert.equal(await reads(), 1);
    const session = id => page.evaluate(id=>window.__E2E__.controller.selectSession(id), id);
    await session("sess_b");
    assert.equal(await page.locator('[data-close-document-tab]').count(), 0);
    await session("sess_a");
    assert.equal(await page.locator('[data-close-document-tab="plan-4"]').count(), 1);
    await page.locator('[data-close-document-tab="plan-4"]').click();
    await page.locator('#rsi-inspector').waitFor({state:'hidden'});
    assert.equal(await page.locator('[data-close-document-tab]').count(), 0);
  } finally { await page.close(); }
}

async function checkRecordedEdits(context, origin, locale) {
  const page = await context.newPage();
  try {
    await page.setViewportSize({width:1440, height:900});
    await page.goto(origin + "/workbench");
    const calls = await page.evaluate(() => {
      const {controller, rpcLog, streams} = window.__E2E__;
      const entry = (seq, role, data) => ({id:"r"+seq,turnId:"t",factSeq:seq,role,text:"",...data});
      controller.store.setState(s => ({...s, viewMode:"chat", entries:[
        entry(1,"user",{text:"Publish the notes."}),
        entry(2,"tool",{toolName:"write",toolResult:{value:{path:"/repo/a/docs/notes.md", bytes_written:72}}}),
        entry(3,"tool",{toolName:"apply_patch",isError:true,toolResult:{is_error:true,value:{effects:[
          {kind:"update",path:"README.md"}, {kind:"delete",path:"draft.md"},
          {kind:"add",path:"output/one.md"}, {kind:"add",path:"output/two.md"},
        ]}}}),
        entry(4,"assistant",{text:"Summary in `notes.md`. See `README.md` and `other.md`."}),
      ]}));
      const stream = [...streams.values()].find(s=>s.path.endsWith("/session/surface-observe/8/stream"));
      stream.handlers.onItem({target:stream.req.target,source:'projections',body:{
        cursor:{kind:'durable',control_seq:12,fact_seq:4}, entries:[{producer:'rsi.todo.view',
          content:{kind:'value',value:[{content:"Publish the notes",status:"completed"},
          {content:"Check the changes",status:"in_progress"}]}}]}});
      return rpcLog.length;
    });
    const dock = page.locator('.rsi-todo-dock');
    await dock.locator('summary').filter({hasText:'Check the changes'}).waitFor();
    assert.equal(await dock.locator("li").count(), 0);
    await dock.locator("summary").press("Enter");
    await dock.locator("li[data-status=completed]").filter({hasText:"Publish the notes"}).waitFor();
    const edits = page.locator('.rsi-changed-files[data-turn-id=t]');
    await edits.waitFor();
    assert.equal(await edits.locator(".rsi-edited-file").count(),4);
    await edits.locator("summary").click();
    await edits.getByText("output/two.md").waitFor();
    assert.deepEqual(await page.locator(".rsi-md-file").evaluateAll(nodes=>nodes.map(node=>node.title)),["docs/notes.md","README.md"]);
    assert.equal(await page.evaluate(()=>window.__E2E__.rpcLog.length),calls);
    if (process.env.RSI_WEB_REPORT) await page.screenshot({path:join(process.env.RSI_WEB_REPORT,'changed-files-'+locale+'.png')});
    await page.evaluate(()=>window.__E2E__.controller.selectSession("sess_b"));
    await dock.waitFor({state:"hidden"});
    await edits.waitFor({state:"detached"});
  } finally { await page.close(); }
}

async function checkTrajectoryInspection(context, origin, locale) {
  const page = await context.newPage();
  try {
    await page.setViewportSize({width:1440,height:900});
    await page.goto(origin + "/workbench");
    await page.evaluate(() => {
      const {store} = window.__E2E__.controller;
      const older = Array.from({length:240},(_,i)=>({id:'u'+i,turnId:'prior'+i,role:"user",text:"Turn "+i}));
      store.setState(s=>({...s,viewMode:"chat",entries:[...older,
        {id:"human",role:"user",turnId:"t",factSeq:11,timestampMs:1,text:"Calculate the result."},
        {id:"call",role:"tool",turnId:"t",factSeq:14,timestampMs:128,text:"",intentSeq:12,effectId:"program",
          toolName:"run_code",toolResult:{value:{result:42},content:[{type:"text",text:"Returned 42"}]}},
        {id:"nested",role:"tool",turnId:"t",factSeq:15,timestampMs:135,text:"",effectId:"nested",
          toolName:"read",subcall:{parent_effect_id:"program",ordinal:1},toolResult:{value:{path:"example.txt"}}},
        {id:"answer",role:"assistant",turnId:"t",factSeq:16,timestampMs:358,text:"The answer is forty-two."},
      ]}));
    });
    const readCount = () => page.evaluate(()=>window.__E2E__.rpcLog.filter(call=>call.path.includes('/session/history/')).length);
    const answer = page.locator('[data-entry-id=answer]');
    await answer.locator('[data-action=inspect-trajectory]').click();
    const selected = answer.locator('.rsi-record-toggle');
    await selected.waitFor();
    assert.equal(await selected.getAttribute("aria-expanded"), "true");
    assert(await selected.evaluate(el=>document.activeElement===el));
    const table = page.getByRole("table", {name:locale==='en'?'Trajectory':'轨迹',exact:true});
    const call = table.locator('[data-entry-id=call]');
    const inspect = call.locator(".rsi-record-inspector > button");
    const action = name => page.locator('[data-trajectory='+name+']');
    const timeline = page.locator('.rsi-timeline canvas');
    await timeline.press('Home');
    await table.locator('[data-entry-id=u0]').waitFor();
    await timeline.press('End');
    await call.waitFor();
    assert.equal(await timeline.getAttribute('aria-valuenow'), '244');
    await action("duration").click();
    assert.match(await call.locator(".rsi-record-time").innerText(), /127/);
    await action("subcalls").click();
    assert.equal(await table.locator('[data-entry-id=nested]').count(),0);
    await action("subcalls").click();
    await action("calls").click();
    await call.locator(".rsi-tool-result[open]").waitFor();
    await action("calls").click();
    await action("turns").click();
    assert.equal(await call.count(),0);
    const search = page.locator('.rsi-trajectory-toolbar input');
    await search.fill("run_code");
    await call.waitFor();
    assert.equal(await readCount(),0);
    await inspect.click();
    const source = call.locator(".rsi-record-program pre");
    await source.waitFor();
    assert(await inspect.evaluate(el=>el.scrollWidth<=el.clientWidth && el.scrollHeight<=el.clientHeight));
    assert.equal(await source.textContent(),"const result: number = 42; result");
    await page.waitForFunction(()=>CSS.highlights.get("rsi-md-kw")?.size);
    assert.equal(await readCount(),1);
    if (process.env.RSI_WEB_REPORT) await page.screenshot({path:join(process.env.RSI_WEB_REPORT,"trajectory-code-"+locale+".png")});
    await call.locator(".rsi-record-program > button").click();
    const tree = call.locator(".rsi-json");
    await tree.locator('.rsi-json-key').filter({hasText:"nested"}).waitFor();
    assert.equal(await tree.locator('.rsi-json-key').count(),2);
    await tree.locator("summary").filter({hasText:"nested"}).click();
    const nested = tree.locator(".rsi-json-fields .rsi-json-fields").first();
    await nested.waitFor();
    assert.equal(await nested.locator(':scope > details').count(),24);
    await tree.getByRole("button",{name:locale==="en"?"Show more":"加载更多"}).click();
    assert.equal(await nested.locator(':scope > details').count(),48);
    await action("subcalls").click();
    await action("wrap").press("Enter");
    assert.equal(await tree.evaluate(el=>getComputedStyle(el).whiteSpace), "pre-wrap");
    await call.locator(".rsi-record-program > button").click();
    await source.waitFor();
    assert.equal(await readCount(),1);
    await inspect.click();
    assert.equal(await source.count(),0);
    await search.fill("");
    await action("turns").click();
    await timeline.press('Home');
    await timeline.press('Enter');
    assert.equal(await table.locator('[data-entry-id=u0] .rsi-record-toggle').getAttribute("aria-expanded"),"true");
  } finally { await page.close(); }
}

async function checkConversationKeys(browser, origin, locale, userAgent) {
  const page = await browser.newPage({locale,userAgent,viewport:{width:1100,height:820}});
  try {
    await page.addInitScript(() => { window.__DesktopTest = true; });
    await page.goto(origin + "/workbench");
    await page.waitForFunction(() => !!window.__E2E__);
    const input = page.locator("textarea[name=prompt]");
    const calls = () => page.evaluate(()=>window.__E2E__.rpcLog.filter(call=>call.path.includes("/session/cancel/")).map(call=>call.req));
    await page.evaluate(()=>{
      const controller = window.__E2E__.controller;
      controller.store.setState(state=>({...state,activeSessionRunning:true}));
    });
    await input.focus();
    await page.keyboard.down("Escape");
    await page.keyboard.down("Escape");
    await page.keyboard.up("Escape");
    await page.keyboard.press("Escape");
    assert.equal((await calls()).length,0,"a key repeat cannot act as a second press");
    await page.keyboard.press("x");
    await page.keyboard.press("Escape");
    await page.evaluate(()=>{
      window.__E2E__.controller.store.setState(state=>({...state,lastTerminalTurn:"next"}));
    });
    await page.keyboard.press("Escape");
    assert.equal((await calls()).length,0,"an earlier occurrence cannot stop a later Turn");
    await page.keyboard.press("Escape");
    const stops = await calls();
    assert.equal(stops.length,1);
    assert.deepEqual(stops[0].input.target,{kind:"session",id:{keep_inbox:true}});
    await input.press("Escape");
    await input.press("Control+/");
    const dialog = page.locator("dialog.rsi-shortcuts[open]");
    const command = dialog.locator('[data-shortcut="search-history"]');
    await command.click();
    await page.keyboard.down("Control");
    await page.keyboard.down("k");
    assert(await dialog.locator(".rsi-shortcut-recorder").isVisible());
    await page.keyboard.press("j");
    await page.keyboard.up("k");
    await page.keyboard.up("Control");
    await dialog.locator(".rsi-shortcut-recorder").waitFor({state:"hidden",timeout:3000});
    assert.deepEqual(await command.locator("kbd").allTextContents(),["Ctrl","J","K"]);
    assert.equal(await command.locator(".rsi-shortcut-sep").count(),1);
    await page.keyboard.press("Escape");
    await dialog.waitFor({state:"hidden"});
    await input.press("Escape");
    assert.equal((await calls()).length,1,"a dialog breaks the pending gesture");
    const search = page.locator('#rsi-navigation [data-action=search-history]');
    assert.equal(await search.getAttribute("aria-keyshortcuts"),null);
    assert.match(await search.getAttribute("title"),/Ctrl \+ J K/);
    await page.keyboard.down("Control");
    await page.keyboard.down("j");
    await page.keyboard.press("k");
    await page.keyboard.up("j");
    await page.keyboard.up("Control");
    assert(await page.evaluate(()=> document.activeElement.closest("#rsi-navigation") && document.activeElement.tagName==="INPUT"));
    await page.keyboard.press("Escape");
    const sizes = () => page.evaluate(()=>{
      const {content_font_size,code_font_size,terminal_font_size} = window.__E2E__.controller.preferences.store.getSnapshot().appearance;
      return [content_font_size,code_font_size,terminal_font_size];
    });
    await input.press("Control+=");
    assert.deepEqual(await sizes(),[15,12,14]);
    await input.press("Control+0");
    assert.deepEqual(await sizes(),[14,11,13]);
  } finally { await page.close(); }
}

async function checkSidebarWidth(browser,origin,locale,userAgent) {
  const page = await browser.newPage({locale, userAgent});
  try {
    await page.addInitScript(()=>{
      window.storageChanges = [];
      for (const action of ["setItem","removeItem","clear"]) {
        const perform = Storage.prototype[action];
        Storage.prototype[action] = function(...args) {
          if (this === localStorage) window.storageChanges.push([action,args[0]]);
          return perform.apply(this,args);
        };
      }
    });
    await page.setViewportSize({width:1440,height:900});
    await page.goto(origin+"/workbench");
    const divider = page.locator(".rsi-sidebar-divider");
    const width = () => page.locator("#rsi-navigation").evaluate(el=>el.offsetWidth);
    await divider.waitFor({timeout:3000});
    assert.equal(await width(),280);
    assert.equal(await divider.getAttribute("aria-valuenow"),"280");
    const saved = () => page.evaluate(()=>localStorage.getItem("rsi.sidebar.width"));
    const changes = () => page.evaluate(()=>window.storageChanges);
    assert.deepEqual(await changes(),[]);
    await divider.press("Home");
    assert.equal(await width(),264);
    assert.equal(await saved(),"264");
    await divider.press("ArrowRight");
    assert.equal(await width(),280);
    assert.equal(await saved(),null);
    const box = await divider.boundingBox();
    await page.mouse.move(box.x+4,box.y+100);
    await page.mouse.down();
    await page.mouse.move(box.x+172,box.y+100,{steps:5});
    assert.deepEqual(await changes(),[["setItem","rsi.sidebar.width"],["removeItem","rsi.sidebar.width"]]);
    await page.mouse.up();
    assert.equal(await width(),420);
    await page.setViewportSize({width:1100,height:844});
    await page.locator("[data-action=open-inspector]").click();
    const start = page.locator(".rsi-inspector-start");
    await start.waitFor({timeout:3000});
    const reads = () => page.evaluate(()=>window.__E2E__.rpcLog.filter(({path})=>
      ["/files/tree/1/read","/session/terminal/5/mutation","/session/terminal-shells/1/read"].some(route=>path.endsWith(route))).length);
    assert.equal(await reads(),0);
    await start.locator('[data-guide=more]').press("Enter");
    await page.locator('[data-menu-action=tasks]').waitFor({timeout:2000});
    await page.keyboard.press("Escape");
    assert(await start.locator('[data-guide=more]').evaluate(el=>el===document.activeElement));
    assert.equal(await width(),400);
    assert.equal(await divider.getAttribute("aria-valuemax"),"400");
    assert.equal(await page.locator(".rsi-pane-main:visible").evaluate(el=>el.offsetWidth),400);
    await page.locator("[data-action=close-inspector]").click();
    assert.equal(await width(),420);
    await page.setViewportSize({width:390,height:844});
    await divider.waitFor({state:"hidden",timeout:3000});
    await page.setViewportSize({width:1440,height:844});
    await divider.waitFor({timeout:3000});
    assert.equal(await width(),420);
    assert.equal(await saved(),"420");
    assert.deepEqual(await changes(),[["setItem","rsi.sidebar.width"],["removeItem","rsi.sidebar.width"],
      ["setItem","rsi.sidebar.width"]]);
    await page.reload();
    await divider.waitFor();
    assert.equal(await width(),420);
    assert.deepEqual(await changes(),[]);
    await divider.press("Home");
    await divider.press("ArrowRight");
    assert.equal(await saved(),null);
    await page.locator("[data-action=open-inspector]").click();
    await start.locator("[data-guide=files]").press("Enter");
    await page.locator('[data-dock-strip-tab=files][aria-selected=true]').waitFor({timeout:2000});
    assert.equal(await reads(),1);
    await page.locator("[data-dock-action=add-tab]").click();
    await start.locator("[data-guide=terminal]").click();
    await page.locator('[data-dock-strip-tab=terminal][aria-selected=true]').waitFor({timeout:2000});
    assert(await reads()>1);
  } finally { await page.close(); }
}

async function checkChildFollowUp(context, origin, locale, compact = false) {
  const page = await context.newPage();
  try {
    page.setDefaultTimeout(5000);
    if (!compact) await page.setViewportSize({width:1440,height:900});
    await page.goto(origin+"/workbench");
    const prompt = page.locator("textarea[name=prompt]");
    await prompt.fill("Keep the parent draft");
    await page.evaluate(() => {
      const env=window.__E2E__;
      env.childPaneProbe=env.continuations=true;
      env.controller.setup.store.setState(s => ({...s,configuredModels:[{deployment:"lab",model:"reasoner"}]}));
    });
    const panel=page.locator('[data-action="toggle-session-panel"]');
    if (await panel.getAttribute("aria-expanded")==="true") await panel.click();
    await panel.click();
    const activity=page.locator('[data-panel-section=activity]');
    await activity.locator('.rsi-open-subagent').first().click();
    const streamTargets = () => page.evaluate(() => [...window.__E2E__.streams.values()]
      .filter(s=>s.path.includes("/session/observe/")).map(s=>s.req.target).sort());
    const pane = page.locator('.rsi-child-chat');
    const editor = pane.locator('.rsi-child-composer');
    const input = editor.locator('textarea');
    const switchTo = async (scope,id) => {
      await scope.locator('.rsi-agent-switcher').click();
      const tree = scope.getByRole('tree');
      await tree.locator('[data-agent-id="' + id + '"]').press("Enter");
    };
    await input.fill("Review the changes");
    assert.deepEqual(await streamTargets(), ["sess_a","sess_child_1"]);
    await switchTo(pane,'second');
    await input.waitFor();
    assert.equal(await input.inputValue(), "");
    assert.deepEqual(await streamTargets(), ["second","sess_a"]);
    await switchTo(pane,'sess_child_1');
    await input.waitFor();
    assert.equal(await input.inputValue(), "Review the changes");
    await editor.locator('[aria-expanded=false]').click();
    await editor.getByRole('option').click();
    await input.press("Enter");
    const lastCall = name => page.evaluate(name=>window.__E2E__.rpcLog.findLast(c=>c.path.includes("/session/"+name+"/")).req, name);
    const submission = await lastCall("submit");
    assert.equal(submission.target, "sess_child_1");
    assert.deepEqual(submission.input.model, {deployment:"lab",model:"reasoner"});
    assert.deepEqual(submission.input.content, [{kind:"text",text:"Review the changes"}]);
    await page.evaluate(input => {
      const live = [...window.__E2E__.streams.values()].find(s=>s.path.includes("/session/observe/") && s.req.target==="sess_child_1");
      live.handlers.onItem({target:live.req.target,body:{kind:"fact",fact:{seq:3,body:{type:"input_message_claimed",
        turn_id:"current",source:{type:"human",message_id:input.message_id},content:input.content}}}});
    },submission.input);
    await pane.getByText("Review the changes",{exact:true}).waitFor();
    assert.equal(await input.inputValue(), "");
    const stop=editor.getByRole("button",{name:locale==="en"?"Stop":"停止",exact:true});
    if (process.env.RSI_WEB_REPORT) await page.screenshot({path:join(process.env.RSI_WEB_REPORT,
      `child-reply-${locale}-${compact?"touch":"wide"}.png`)});
    assert(await editor.evaluate(el => el.closest('.rsi-dock-body').getBoundingClientRect().bottom -
      el.getBoundingClientRect().bottom <= 16), 'side editor stays at the bottom of its pane');
    await stop.click();
    assert.deepEqual(await lastCall("cancel"),{target:"sess_child_1", input:{target:{kind:"turn",id:"current"},reason:"user"}});
    await pane.getByRole("button",{name:locale==="en"?"Quote in main chat":"引用到主对话"}).click();
    assert.equal(await prompt.inputValue(), "Keep the parent draft");
    assert.match(await page.locator('.rsi-quote-chip').textContent(),/Review \*\*complete\*\*/);
    if (!compact) await pane.locator('.rsi-agent-parent').click();
    await pane.waitFor({state:"detached"});
    assert.deepEqual(await streamTargets(), ["sess_a"]);
    if (!compact) {
      await activity.getByRole('button',{name:"Review",exact:true}).click();
      const heading = page.locator("#rsi-conversation-heading");
      await switchTo(heading,"second");
      await page.waitForFunction(() => window.__E2E__.controller.store.getSnapshot().activeSessionId === "second");
      await heading.locator(".rsi-agent-parent").click();
      assert.equal(await prompt.inputValue(), "Keep the parent draft");
    }
  } finally { await page.close(); }
}

async function checkFileIntake(context, origin, locale) {
  const page = await context.newPage();
  const release = Promise.withResolvers();
  const requests = [];
  try {
    await page.route('**/api/v2/media/publish-file', async route => {
      const name = decodeURIComponent(route.request().headers()['x-rsi-upload-name']);
      requests.push(name);
      if (name === 'wait.txt') await release.promise;
      if (name === 'retry.txt' && requests.filter(x => x === name).length === 1) return route.fulfill({status:503});
      if (name === 'refused.txt') return route.fulfill({status:413});
      await route.fulfill({json:{id:'a'.repeat(64),name,bytes:3}});
    });
    await page.goto(origin + '/workbench');
    await page.waitForFunction(() => !!window.__E2E__);
    const drop = (type,...names) => page.evaluate(([type,names]) => {
      const dataTransfer = new DataTransfer();
      for (const name of names) dataTransfer.items.add(new File(['abc'],name));
      return document.body.dispatchEvent(new DragEvent(type,{dataTransfer,bubbles:true,cancelable:true}));
    }, [type,names]);
    const overlay = page.locator('.rsi-drop-overlay');
    const report = process.env.RSI_WEB_REPORT;
    assert.equal(await drop('dragenter','wait.txt'),false);
    await overlay.waitFor();
    assert(await overlay.evaluate(el => el.offsetWidth >= innerWidth-24 && el.offsetHeight >= innerHeight-24));
    if (report) await page.screenshot({path:join(report,'file-overlay-'+locale+'.png')});
    await drop('dragleave','wait.txt');
    await overlay.waitFor({state:'hidden'});
    await page.evaluate(() => {
      const dialog = document.createElement('dialog');
      dialog.id = 'intake-modal';
      document.querySelector('.rsi-workbench').append(dialog);
      dialog.showModal();
    });
    assert.equal(await drop('drop','ignore.txt'),false);
    await page.locator('#intake-modal').evaluate(el => el.remove());
    await drop('dragover','wait.txt');
    assert.equal(await drop('drop','wait.txt','retry.txt','refused.txt'),false);
    await overlay.waitFor({state:'hidden'});
    const send = page.locator('[data-action=send-prompt]');
    const cards = page.locator('.rsi-file-card');
    const retry = page.locator('.rsi-upload-retry');
    await retry.waitFor();
    await cards.last().getByRole('alert').waitFor();
    assert.deepEqual(await cards.locator('bdi').allTextContents(),['wait.txt','retry.txt','refused.txt']);
    assert.equal(await cards.first().getByRole('progressbar').getAttribute('max'),'3');
    assert.equal(await retry.count(),1);
    assert.match(await cards.last().getAttribute('title'),/413/);
    assert.equal(await send.isEnabled(),false);
    if (report) await page.screenshot({path:join(report,'file-cards-'+locale+'.png')});
    await page.evaluate(() => {
      const env = window.__E2E__;
      env.slots.forGeneration("intake@1","intake").register({
        slot:"conversation.input.attachments",id:"intake",order:1,render(host,ctx) {
          env.intake = ctx.props;
          host.textContent = "Attachments " + ctx.props.attachments.length;
        },
      });
    });
    assert.deepEqual(await page.evaluate(() => {
      const {attachments,uploading} = window.__E2E__.intake;
      return [attachments,uploading];
    }), [[],1]);
    assert.equal(await cards.count(),2);
    await retry.waitFor();
    release.resolve();
    await page.waitForFunction(() => window.__E2E__.intake.attachments.length === 1);
    assert.deepEqual(await page.evaluate(() => window.__E2E__.intake.attachments),
      [{id:'a'.repeat(64),name:'wait.txt',bytes:3}]);
    await page.evaluate(() => window.__E2E__.slots.discardGeneration("intake@1"));
    await page.locator('.rsi-chip').first().waitFor();
    await cards.last().getByRole('button').click();
    assert.equal(await send.isEnabled(),false);
    await retry.press('Enter');
    await page.locator('.rsi-chip').nth(1).waitFor();
    assert.equal(await send.isEnabled(),true);
    assert.deepEqual(requests.sort(),['refused.txt','retry.txt','retry.txt','wait.txt']);
    assert.deepEqual(await cards.locator('bdi').allTextContents(),['wait.txt','retry.txt']);
    assert(await cards.last().locator('.rsi-chip-remove').evaluate(el => document.activeElement === el));
  } finally {
    release.resolve();
    await page.close();
  }
}

async function checkTeamBoard(context, origin, locale) {
  const page = await context.newPage();
  try {
    await page.setViewportSize({width:1960,height:880});
    await page.goto(origin + '/workbench');
    const panel = page.locator('[data-session-panel]');
    await panel.waitFor();
    await page.evaluate(() => {
      const {controller,streams} = window.__E2E__;
      controller.store.setState(s => ({...s, workspaces:s.workspaces.map(ws => ws.id === s.activeWorkspaceId
        ? {...ws,extraPaths:["/tmp/design","/tmp/screenshots"]} : ws)}));
      const stream = [...streams.values()].find(s => s.path.endsWith('/session/surface-observe/8/stream'));
      const tasks = [
        {id:2,revision:3,subject:"Review the layout",owner:stream.req.target,status:"in_progress"},
        {id:3,revision:1,subject:"Check typography",blocked:true,status:"pending"},
        {id:4,revision:9,subject:"Publish the guide",status:"pending"},
        {id:5,revision:4,subject:"Collect screenshots",status:"completed"},
      ];
      const value = {enabled:true,total:4,completed:1,tasks};
      stream.handlers.onItem({target:stream.req.target,source:"projections",body:{
        cursor:{kind:"durable",control_seq:87,fact_seq:40},
        entries:[{producer:"rsi.team.view",content:{kind:"value",value}}],
      }});
    });
    assert.equal(await panel.locator(".rsi-session-folder.child.last").textContent(),"screenshots");
    const rows = panel.locator(".rsi-shared-tasks li");
    await rows.first().waitFor();
    assert.deepEqual(await rows.locator("[data-activity-icon]").evaluateAll(nodes =>
      nodes.map(node => node.dataset.activityIcon)),["running","attention","waiting","done"]);
    const countReads = () => page.evaluate(() => window.__E2E__.rpcLog.filter(({path}) =>
      path.endsWith("/session/team-tasks/2/read")).length);
    assert.equal(await countReads(),0);
    const row = rows.first().locator(":scope > button");
    await row.hover();
    await page.locator("#rsi-team-hover").getByText("Read proposal 2/3").waitFor();
    if (process.env.RSI_WEB_REPORT) await page.screenshot({
      path:join(process.env.RSI_WEB_REPORT, `team-board-${locale}.png`),
    });
    await row.click();
    await rows.first().getByText("Read proposal 2/3").waitFor();
    assert.equal(await countReads(),1);
    await row.press("Enter");
    const next = rows.nth(1).locator(":scope > button");
    await next.focus();
    await page.locator("#rsi-team-hover").getByText("Read proposal 3/1").waitFor();
    await page.keyboard.press("Escape");
    await page.locator("#rsi-team-hover").waitFor({state:"hidden"});
    assert.equal(await countReads(),2);
  } finally {
    await page.close();
  }
}

async function checkPanelJobs(context, origin, locale) {
  const page = await context.newPage();
  try {
    await page.setViewportSize({width:2460,height:920});
    await page.goto(origin + '/workbench');
    const panel = page.locator('[data-session-panel]');
    await panel.waitFor();
    const command = 'printf "checking package configuration" && npm run test:integration';
    const emit = (status, finished_ms = null) => page.evaluate(({name,status,finished_ms}) => {
      const env = window.__E2E__;
      const stream = [...env.streams.values()].find(s => s.path.endsWith('/session/surface-observe/8/stream'));
      env.started ??= Date.now() - 63000;
      const job = {id:'build',origin:'run',name,description:'Validating the package',status,started_ms:env.started,
        finished_ms:finished_ms == null ? null : env.started + finished_ms,output_retained:true};
      stream.handlers.onItem({target:stream.req.target,source:'background_jobs',body:[job]});
    },{name:command,status,finished_ms});
    await emit('running');
    const region = page.locator('[data-section="background-jobs"]');
    await panel.locator('.rsi-job-heading').waitFor();
    const heading = region.locator('.rsi-job-heading');
    await heading.hover();
    const card = page.locator("#rsi-job-hover");
    await card.getByText("Validating the package").waitFor();
    assert.equal(await card.locator("strong").textContent(),command);
    await page.keyboard.press("Escape");
    await card.waitFor({state:"hidden"});
    const clock = region.locator('time');
    const elapsed = await clock.textContent();
    await page.waitForFunction(value => document.querySelector('.rsi-job-heading time').textContent !== value,elapsed);
    await heading.press('Enter');
    await page.evaluate(() => {
      const env = window.__E2E__;
      const stream = env.jobStream = [...env.streams.values()].find(s => s.path.includes('background-job-output'));
      stream.handlers.onItem({target:stream.req.target,body:{status:'running',
        stdout:{base64:btoa('\x1b[32mready\x1b[0m\n'),truncated:false},stderr:{base64:btoa('warnings: 0'),truncated:false}}});
    });
    assert.equal(await region.locator('pre').textContent(),'ready\nwarnings: 0');
    assert.equal(await region.locator('pre span').first().textContent(),'ready');
    if (process.env.RSI_WEB_REPORT) await panel.screenshot({path:join(process.env.RSI_WEB_REPORT,'jobs-'+locale+'.png')});
    const retained = await heading.elementHandle();
    const same = () => page.evaluate(() => {
      const env = window.__E2E__;
      const streams = [...env.streams.values()];
      const outputs = streams.filter(s => s.path.includes('background-job-output'));
      return outputs.length === 1 && outputs[0] === env.jobStream &&
        streams.filter(s => s.path.endsWith('/session/surface-observe/8/stream')).length === 1;
    });
    await page.locator('[data-action=open-session-jobs]').click();
    await page.locator('#rsi-inspector .rsi-job-output').waitFor();
    assert.equal(await region.count(),1);
    assert(await retained.evaluate(el => el.isConnected));
    assert(await same());
    await page.locator('#rsi-inspector [data-action=close-inspector]').click();
    await panel.locator('.rsi-job-output').waitFor();
    assert(await retained.evaluate(el => el.isConnected));
    assert(await same());
    await page.locator('[data-action=open-session-jobs]').click();
    await page.setViewportSize({width:1860,height:920});
    await panel.waitFor({state:'hidden'});
    assert(await same());
    await page.locator('#rsi-inspector [data-action=close-inspector]').click();
    await panel.locator('.rsi-job-heading').waitFor();
    assert.equal(await region.locator('.rsi-job-output').count(),0);
    assert.equal(await page.evaluate(() => [...window.__E2E__.streams.values()].filter(s => s.path.includes('background-job-output')).length),0);
    await emit('completed',70000);
    assert.equal(await clock.textContent(),locale === 'en' ? '1m10s' : '1 分 10 秒');
    await page.locator('[data-action=toggle-session-panel]').click();
    await region.waitFor({state:'detached'});
    assert.equal(await page.evaluate(() => [...window.__E2E__.streams.values()].filter(s => s.path.includes('background-job-output')).length),0);
    await page.locator('[data-action=toggle-session-panel]').click();
  } finally { await page.close(); }
}

async function checkSectionOrder(context, origin, locale) {
  const page = await context.newPage();
  try {
    await page.setViewportSize({width:1540,height:860});
    await page.addInitScript(() => {
      window.sectionWrites = [];
      for (const method of ["setItem","removeItem"]) {
        const original = Storage.prototype[method];
        Storage.prototype[method] = function(key,...args) {
          if (this === localStorage && key === 'rsi.sessionPanel.order') window.sectionWrites.push([method,...args]);
          return original.call(this,key,...args);
        };
      }
    });
    const panel = page.locator('[data-session-panel]');
    const order = () => panel.locator('[data-order-key]:visible').evaluateAll(els => els.map(el => el.dataset.panelSection));
    const writes = () => page.evaluate(() => window.sectionWrites);
    const load = async () => {
      await page.goto(origin + '/workbench');
      await panel.waitFor();
      await page.evaluate(zh => {
        window.mounts = [];
        const {slots} = window.__E2E__;
        const register = (id,order,title) => slots.forGeneration('panel-'+id+'@1','build').register({
          id, slot:'conversation.session.panel.section', title, order, render(host) {
            if (id === 'empty') return;
            host.textContent = id === 'tests' ? (zh?'12 项检查通过':'12 checks passed') : (zh?'准备就绪':'Ready');
            window.mounts.push(id);
          },
        });
        register('empty',1,'No content');
        register('tests',2,zh?'检查':'Tests');
        window.registerLast = () => register('release',3,zh?'发布':'Release');
      },locale === 'zh-CN');
      assert.equal(await panel.locator('.rsi-panel-grip:visible').count(),0);
      await page.evaluate(() => { window.registerLast(); });
    };
    await load();
    assert.deepEqual(await order(),['tests','release']);
    const grip = id => panel.locator('[data-panel-section='+id+'] .rsi-panel-grip');
    const tests = grip('tests');
    const release = grip('release');
    await tests.focus();
    await tests.press('ArrowUp');
    assert.deepEqual(await writes(),[]);
    const drag = async (from,to) => {
      const start = await from.boundingBox(), end = await to.boundingBox();
      await page.mouse.move(start.x+start.width/2,start.y+start.height/2);
      await page.mouse.down();
      await page.mouse.move(end.x+end.width/2,end.y+3,{steps:5});
      await panel.locator('[data-insert=before]').waitFor();
    };
    await drag(release,tests);
    await page.keyboard.press('Escape');
    await page.mouse.up();
    assert.deepEqual(await writes(),[]);
    assert.deepEqual(await order(),['tests','release']);
    await drag(release,tests);
    if (process.env.RSI_WEB_REPORT) await panel.screenshot({path:join(process.env.RSI_WEB_REPORT,'move-'+locale+'.png')});
    await page.mouse.up();
    assert.deepEqual(await order(),['release','tests']);
    assert.deepEqual(await page.evaluate(() => window.mounts),['tests','release']);
    assert.equal((await writes()).length,1);
    await load();
    assert.deepEqual(await order(),['release','tests']);
    assert.deepEqual(await writes(),[]);
    await release.press('ArrowDown');
    assert(await release.evaluate(el => document.activeElement === el));
    assert.deepEqual(await order(),['tests','release']);
    assert.deepEqual(await writes(),[['removeItem']]);
    await tests.click();
    await page.locator('[data-menu-action=down]').click();
    assert.deepEqual(await order(),['release','tests']);
    await release.press('ArrowDown');
    assert.deepEqual(await order(),['tests','release']);
    assert.deepEqual(await page.evaluate(() => window.mounts),['tests','release']);
    console.info("section order",await writes());
  } finally { await page.close(); }
}

async function checkDirectoryColumns(context, origin, locale) {
  const page = await context.newPage();
  try {
    const zh = locale === "zh-CN";
    await page.setViewportSize({width:1280,height:900});
    await page.goto(origin+"/workbench");
    await page.locator('[data-action=add-workspace]').first().click();
    const picker = page.locator("dialog.rsi-workspace-picker");
    await picker.locator("select").selectOption("ssh");
    assert.equal(await picker.locator('h2').textContent(),zh?'选择 SSH 目录':'Choose an SSH directory');
    await picker.locator('[name=sshTarget]').fill('build');
    const calls = () => page.evaluate(() => window.__E2E__.rpcLog.filter(r => r.path.includes("/directory-picker/") &&
      (r.path.includes('/list/') || r.path.includes('/create/'))).map(r=>r.req));
    await picker.locator(".rsi-dir-ssh-browse").click();
    const demo = picker.getByRole("button",{name:"demo",exact:true});
    await demo.waitFor();
    await picker.locator(".rsi-dir-show-hidden").click();
    await demo.click();
    await picker.locator('.rsi-directory-list').nth(1).waitFor();
    await picker.locator('.rsi-dir-crumb').nth(-2).click();
    assert.equal((await calls()).length,3);
    const folder = picker.getByRole('button',{name:zh?"新建文件夹":"New folder"});
    await folder.click();
    const nested = picker.locator('dialog[open]');
    await nested.getByRole('textbox').fill('uncertain');
    await nested.getByRole('textbox').press('Enter');
    await nested.getByRole('alert').waitFor();
    assert.match(await nested.getByRole('alert').innerText(),zh?/可能已创建/:/may have been created/);
    await page.keyboard.press('Escape');
    await nested.waitFor({state:"detached"});
    assert(await picker.isVisible());
    assert.deepEqual((await calls()).slice(3),[{location:{kind:'ssh',target:'build'},request:{parent:'/srv',name:'uncertain'}}]);
    await page.keyboard.press('Escape');
  } finally { await page.close(); }
}

async function checkMenuHover(context,origin) {
  const page = await context.newPage();
  try {
    await page.setViewportSize({width:1040,height:730});
    await page.goto(origin+'/workbench');
    await page.evaluate(async () => {
      const {createContextMenu} = await import('/document/assets/primitives/context-menu.js');
      const trigger = document.createElement('button');
      trigger.setAttribute('aria-label','Preview options');
      trigger.id = 'test-trigger';
      const menu = createContextMenu(document);
      trigger.onclick = () => menu.open(trigger, [
        {id:'download',label:'Download',onSelect() {}},
        {id:'choose',label:'Format',children:[
          {id:'a',label:'Unavailable',disabled:true,onSelect() {}},
          {id:'b',label:'Markdown',onSelect() {window.chosen = true;}},
        ]},
      ]);
      document.body.append(trigger);
      trigger.click();
    });
    const parent = page.locator('[data-menu-action=choose]');
    const sub = page.locator('.rsi-submenu');
    await parent.hover();
    await sub.waitFor();
    assert.equal(await parent.getAttribute('aria-expanded'),'true');
    await page.locator('[data-menu-action=b]').hover();
    await page.locator('[data-menu-action=b]').click();
    assert(await page.evaluate(() => window.chosen && document.activeElement.id === 'test-trigger'));
    await page.locator('#test-trigger').evaluate(el=>el.click());
    await parent.press('ArrowRight');
    assert(await page.locator('[data-menu-action=b]').evaluate(el=>el === document.activeElement));
    await page.keyboard.press('Tab');
    assert.equal(await page.locator('.rsi-context-menu:popover-open').count(),0);
  } finally { await page.close(); }
}

async function checkSavedApproval(page, locale, compact) {
  const scope = {tool_name:"bash", coordinates:{location:{kind:"local"},path:"/work/site"},
    request_sha256:"a92f4751".repeat(8),sandbox:"workspace-write"};
  const report = async name => {
    if (process.env.RSI_WEB_REPORT) await page.screenshot({path:join(process.env.RSI_WEB_REPORT,
      [name,locale,compact ? "touch" : "wide"].join("-")+".png")});
  };
  await page.evaluate(scope => {
    const env = window.__E2E__;
    const streams = [...env.streams.values()];
    const projections = streams.find(s => s.path.endsWith('/session/surface-observe/8/stream'));
    const src = streams.find(s => s.path.includes('/interactions/'));
    const rule = {allow:true,scope};
    env.controller.hostOwner.setState(true);
    const value = {sandbox:scope.sandbox,approval:"ask",rules:[rule]};
    projections.handlers.onItem({target:projections.req.target,source:'projections',body:{
      cursor:{kind:'durable',control_seq:3,fact_seq:5},entries:[
        {producer:'rsi.permission.view',content:{kind:'value',value}}]}});
    const request = {id:"proposed",subject:{session_id:src.req.target,turn_id:"turn",effect_id:"example"},
      action:"run tool bash",reason:"Required by the execution policy",
      review:{can_remember:true,cwd:scope.coordinates.path,arguments:{command:"npm test"},sandbox:scope.sandbox,
        request_sha256:"b".repeat(64)}};
    src.handlers.onItem({target:src.req.target,body:{approvals:[{request,deadline_ms:Date.now()+30000}],questions:[]}});
    env.choice = [];
    env.controller.answerApproval = async (approval, allow, remember) => {
      env.choice.push([approval.id,allow,remember]);
      env.controller.store.setState(s => ({...s,approvals:[]}));
      return true;
    };
    env.controller.executeSessionCommand = async (...args) => { env.choice.push(args); return true; };
  },scope);
  const remember = page.locator('[data-action=remember-tool]');
  await remember.check();
  const allow = page.locator('[data-action=approve-tool]');
  assert.equal(await allow.textContent(),locale === 'en' ? "Allow and save" : "允许并记住");
  await report("rule-action");
  await page.evaluate(()=>window.__E2E__.controller.hostOwner.setState(false));
  assert.equal(await remember.isVisible(),false);
  await page.evaluate(()=>window.__E2E__.controller.hostOwner.setState(true));
  assert(!await remember.isChecked());
  await remember.check();
  await allow.click();
  const trigger = page.locator('[data-action=permission-options]');
  await trigger.click();
  const auto = page.locator('[data-action=auto-review]');
  assert.equal(await auto.getAttribute("aria-checked"),"false");
  await report("rule-menu");
  await auto.click();
  const enable = page.locator('[data-action=confirm-auto-review]');
  await enable.waitFor();
  await report("rule-confirm");
  await enable.click();
  await trigger.click();
  const forget = page.locator('[data-action=forget-tool]');
  assert.match(await forget.textContent(), /bash/);
  assert.match(await forget.textContent(), /\/work\/site/);
  await page.keyboard.press('End');
  assert(await forget.evaluate(e => e === document.activeElement));
  await page.keyboard.press('Enter');
  const revision = {kind:"durable",control_seq:3};
  assert.deepEqual(await page.evaluate(()=>window.__E2E__.choice),[
    ["proposed",true,"bash"],
    ["rsi.permission.auto-review",true,revision],
    ["rsi.permission.remember",{action:"forget",scope},revision],
  ]);
}

async function checkTerminalReturn(page,locale,compact) {
  await page.evaluate(()=>window.__E2E__.agentShell = {epoch:1,returned:[], terminal:{
    id:"agent-build", size:{columns:80,rows:24}, phase:{state:"running"}, controller:"agent",
    controller_epoch:1, sandbox:"workspace-write",
  }});
  await chooseConversationAction(page,'button[data-dock-tab="terminal"]');
  const take = page.locator('[data-action=takeover-terminal]');
  const handBack = page.locator('[data-action=hand-back-terminal]');
  const confirm = page.locator('[data-action=confirm-hand-back]');
  const report = async name => {
    if (process.env.RSI_WEB_REPORT) await page.screenshot({path:join(process.env.RSI_WEB_REPORT,
      [name,locale,compact ? "touch" : "wide"].join("-")+".png")});
  };
  await take.waitFor();
  assert(!await handBack.isVisible());
  await take.click();
  await handBack.waitFor();
  assert.equal(await handBack.innerText(),locale === 'en' ? 'Return to agent' : '交还给智能体');
  await report("terminal-return");
  await handBack.click();
  await confirm.waitFor();
  assert(await page.locator("dialog[open] button[value=cancel]").evaluate(el=>el===document.activeElement));
  await report("terminal-confirm");
  await page.keyboard.press("Escape");
  await confirm.waitFor({state:"hidden"});
  assert(await handBack.evaluate(el=>el===document.activeElement));
  await handBack.press("Enter");
  await confirm.click();
  await take.waitFor();
  assert(!await handBack.isVisible());
  assert.deepEqual(await page.evaluate(()=>window.__E2E__.agentShell.returned),[2]);
}

async function checkScheduleDelivery(context, origin, locale) {
  const page = await context.newPage();
  try {
    await page.setViewportSize({width:1280,height:900});
    await page.goto(origin+"/workbench");
    await page.waitForFunction(()=>Boolean(window.__E2E__));
    const action = name => page.locator('[data-action="'+name+'"]:visible').first();
    const historyCalls = () => page.evaluate(()=>window.__E2E__.rpcLog.filter(c=>c.path.includes("/scheduled-task-history/")).length);
    const shot = async name => {
      if (process.env.RSI_WEB_REPORT) await page.screenshot({path:join(process.env.RSI_WEB_REPORT,"schedule-"+name+"-"+locale+".png")});
    };
    await action("open-schedules").click();
    await action("select-reminder").click();
    await action("edit-reminder").click();
    const editor = page.locator("dialog.rsi-schedule-editor[open]");
    const gap = editor.locator("[name=gap]");
    assert(await gap.isHidden());
    await editor.locator("[name=delivery]").selectOption("fresh");
    assert.equal(await gap.inputValue(),"60");
    await gap.fill("59");
    await action("save-reminder").click();
    assert(await gap.evaluate(el=>el.validity.rangeUnderflow));
    await gap.fill("120");
    await shot("edit");
    await page.setViewportSize({width:390,height:844});
    await shot("edit-phone");
    assert(await editor.evaluate(el=>el.scrollWidth <= el.clientWidth));
    await action("save-reminder").click();
    await editor.waitFor({state:"hidden"});
    const change = await page.evaluate(()=>window.__E2E__.rpcLog.find(c=>c.req?.input?.command==="rsi.schedule.change").req.input.arguments);
    assert.deepEqual(change,{action:"edit",expected:change.expected,new_session_interval_secs:120});
    await action("close-reminder").click();
    await action("filter-ended").click();
    await action("select-reminder").press("Enter");
    assert.equal(await historyCalls(),0);
    const history = page.locator(".rsi-delivery-history");
    await page.evaluate(()=>{window.__E2E__.rejectHistory=true;});
    await history.locator("summary").press("Enter");
    await history.getByText("History unavailable").waitFor();
    await action("retry-history").click();
    const results = history.locator("li button");
    await results.nth(1).waitFor();
    assert.match(await results.first().innerText(),locale==="en"?/Scheduled run/:/定时运行/);
    assert.match(await results.last().innerText(),locale==="en"?/Manual run/:/手动运行/);
    assert(await history.evaluate(el=>el.scrollWidth <= el.clientWidth));
    await history.locator("summary").press("Enter");
    await history.locator("summary").press("Enter");
    await results.first().waitFor();
    assert.equal(await historyCalls(),2);
    await shot("history-phone");
    await page.setViewportSize({width:1280,height:900});
    await shot("history");
    await action("clear-completed").click();
    const confirm = page.locator("dialog.rsi-risk-dialog");
    assert(await confirm.locator("[value=cancel]").evaluate(el=>el===document.activeElement));
    await page.keyboard.press("Escape");
    await confirm.waitFor({state:"hidden"});
    await page.evaluate(()=>{window.__E2E__.rejectClear=true;});
    await action("clear-completed").click();
    await action("confirm-clear-completed").click();
    await page.getByText(locale==="en"?/Couldn’t finish clearing/:/未能全部清除/).waitFor();
    await action("clear-completed").click();
    await action("confirm-clear-completed").click();
    await action("select-reminder").waitFor({state:"hidden"});
    await action("filter-paused").click();
    await page.getByText("Paused review").waitFor();
  } finally {
    await page.close();
  }
}
