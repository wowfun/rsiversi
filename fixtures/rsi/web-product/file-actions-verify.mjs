import assert from 'node:assert/strict';
import { access, mkdir, readFile, writeFile } from 'node:fs/promises';
import { join } from 'node:path';
import { png } from './png.mjs';
import { cleanupAll } from './cleanup.mjs';
import { closePaired, paired } from './paired-env.mjs';
import { startService, waitUntil } from './service.mjs';
import { recordTaskFailure } from './task-checks.mjs';
import { openSidebarSettings, checkPreviewThemes, chooseConversationAction, connectWithLocalLaunch, createWorkspaceSession,
  isSessionSettled, launchWorkbenchBrowser, writeBrowserResult, openWorkspaceSession, protocols, rsiApi, submitSessionPrompt, waitForWorkbench } from './workbench-browser.mjs';

const report = process.env.RSI_WEB_REPORT;
assert(report, 'Provide a fresh RSI_WEB_REPORT directory');
await mkdir(report);
let service, browser, page;
try {
  service = await startService({ binary: paired.binary, assets: paired.assets, report, localWeb: true, foregroundHost: true });
  const folder = 'Documents';
  const filename = '笔记 1.txt';
  const original = folder + '/' + filename;
  const renamed = folder + '/Notes 2.txt';
  const created = folder + '/New notes.txt';
  const htmlName = 'ملخص التقرير الفصلي مع عنوان طويل.html';
  const html = `<!doctype html><html><head><style>h1{color:rgb(11, 93, 83)}</style><link rel="stylesheet" href="./style.css?v=2"></head>
    <body><h1>Review complete</h1><style>p{font-weight:600}</style><p>Text with an <a href="#link">inline link</a>.</p>
    <img alt="diagram" src="data:image/svg+xml,%3Csvg xmlns='http://www.w3.org/2000/svg' width='12' height='12'%3E%3Ccircle fill='teal' cx='6' cy='6' r='6'/%3E%3C/svg%3E">
    <script src="code.js"></script><script>window.inlineScript = window.fixtureScript</script><iframe></iframe></body></html>`;
  await mkdir(join(service.workspace, folder));
  const skill = join(service.workspace,".agents","skills","audit-notes");
  await mkdir(skill,{recursive:true});
  await writeFile(join(skill,"SKILL.md"),"---\nname: audit-notes\ndescription: Review the local notes\n---\nReport missing citations.\n");
  await writeFile(join(service.workspace, original), 'Recorded notes.');
  await writeFile(join(service.workspace, htmlName), html);
  const script = "window.fixtureScript = 'external';";
  await writeFile(join(service.workspace,"code.js"),script);
  await writeFile(join(service.workspace,"style.css"),"p{color:rgb(21, 78, 133)}");
  await writeFile(join(service.workspace,"sample image.png"),png(123,45,[32,120,145,255]));
  await writeFile(join(service.workspace,folder,"Pictures.md"),
    "# Local diagrams\n\n![Sample](../sample%20image.png?view=1)\n\n![Missing](missing.png)\n\n![External](https://example.invalid/x.png)");
  for (const dir of [".private","ignored","dist"]) {
    await mkdir(join(service.workspace,dir));
    await writeFile(join(service.workspace,dir,"Pictures.md"),"Hidden by a different rule.");
  }
  await writeFile(join(service.workspace,".gitignore"),"ignored/\n");
  const large = 'x'.repeat(130 * 1024);
  for (const name of ['A','B','C']) await writeFile(join(service.workspace, name + '.txt'), name + large);
  await writeFile(join(service.workspace,'empty.txt'), '');
  browser = await launchWorkbenchBrowser();
  page = await browser.newPage({ locale: 'en-US', hasTouch:true, viewport: {width: 1440, height: 900} });
  page.setDefaultTimeout(20_000);
  await page.addInitScript(()=>{
    window.searchWrites = [];
    for (const key of ["setItem","removeItem"]) {
      const op = Storage.prototype[key];
      Storage.prototype[key] = function(...args) {
        if (args[0].startsWith("rsi.files.search.")) window.searchWrites.push(key);
        return op.apply(this,args);
      };
    }
  });
  let skillReads = 0, documentReads = 0, byteReads = 0, appReads = 0, capabilityReads = 0;
  page.on('websocket', socket => socket.on('framesent', ({payload}) => {
    if (typeof payload === 'string' && payload.startsWith('01:') && payload.includes('/session/resource/1/read\n')) skillReads++;
    if (typeof payload === 'string' && payload.startsWith('01:') && payload.includes('/files/read-lines/1/read\n')) documentReads++;
    if (typeof payload === 'string' && payload.startsWith('01:') && payload.includes('/files/read-bytes/1/read\n')) byteReads++;
    if (typeof payload === 'string' && payload.startsWith('01:') && payload.includes('/directory/open-targets/2/read\n')) appReads++;
    if (typeof payload === 'string' && payload.startsWith('01:') && payload.includes('/directory-picker/settings-document/1/read\n')) capabilityReads++;
  }));
  await connectWithLocalLaunch(page, service.launchUrl);
  const capability = await rsiApi(page, protocols.picker, 'directory-picker', 'settings-document', 1, 'read', null);
  assert.equal(capability.status, 200);
  const settingsDocument = capability.body;
  assert.equal(typeof settingsDocument, 'boolean');
  for (let visit = 0; visit < 2; visit++) {
    await openSidebarSettings(page);
    const button = page.getByRole('button', {name:'Open configuration file', exact:true});
    await button.waitFor({state:settingsDocument ? 'visible' : 'hidden'});
    await page.locator('[data-action="close-settings"]').click();
  }
  assert.equal(appReads, 0, "Settings must not discover applications");
  assert.equal(capabilityReads, 1, "reopening Settings must reuse the document capability");
  const emptyWorkbench = {settingsDocument, appReads, capabilityReads};
  const { sessionId, workspace } = await createWorkspaceSession(page, service.workspace);
  await submitSessionPrompt(page, sessionId, 'Inspect the local notes.');
  await waitUntil(() => isSessionSettled(page, sessionId), 'published session');
  await page.reload();
  await waitForWorkbench(page);
  await openWorkspaceSession(page, workspace, sessionId);
  const prompt = page.locator('[data-composer-input]');
  assert.equal(skillReads,0);
  await prompt.fill("/audi");
  const suggestion = page.locator('[data-trigger-kind=skill]').filter({hasText:"audit-notes"});
  await suggestion.waitFor();
  await prompt.press("t");
  await suggestion.click();
  assert.equal(await prompt.evaluate(field => field.value),"/audit-notes ");
  assert.equal(skillReads,1);
  await prompt.fill("Check $audit");
  assert.equal(await suggestion.count(),0);
  await prompt.fill("Check @audit");
  await suggestion.click();
  assert.equal(await prompt.evaluate(field => field.value),"Check $audit-notes ");
  assert.equal(skillReads,2);
  await prompt.locator('[data-skill-pill="audit-notes"][contenteditable="false"]').waitFor();
  const listing = page.getByRole('listbox', {name:'Workspace paths'});
  const child = listing.getByRole('option', {name:'@' + original, exact:true});
  const open = page.getByRole('button', {name:'Open folder ' + folder + '/', exact:true});
  await prompt.fill('@');
  await open.waitFor();
  assert.equal(await child.count(), 0, 'root listing exposed a descendant');
  await open.tap();
  await child.waitFor();
  assert.equal(await prompt.evaluate(field => field.value), '@Documents/');
  const trail = page.getByRole('navigation', {name:'Folder navigation'});
  await trail.getByRole('button', {name:'Workspace',exact:true}).tap();
  await open.waitFor();
  assert.equal(await prompt.evaluate(field => field.value), '@');
  await prompt.fill('Read  later');
  await prompt.evaluate(el => el.setSelectionRange(5, 5));
  await page.keyboard.insertText('@"Doc');
  await listing.getByRole('option', {name:'@Documents/', selected:true, exact:true}).waitFor();
  await prompt.press('Tab');
  await child.waitFor();
  await prompt.press("ArrowDown");
  assert.equal(await child.getAttribute("aria-selected"), "true");
  await page.locator('.rsi-composer').screenshot({path:join(report,'path-completion.png')});
  await prompt.press('Enter');
  assert.equal(await prompt.evaluate(field => field.value), 'Read @"' + original + '" later');
  assert(await prompt.evaluate(el => document.activeElement === el && el.selection().end === el.value.length - 6));
  assert(await listing.isHidden());
  await prompt.fill('');
  assert.equal(appReads, 0, "opening and editing a local conversation must not probe desktop applications");
  await chooseConversationAction(page, '[data-dock-tab="files"]');
  await waitUntil(() => appReads > 0, "local application menu discovery");
  const nav = page.locator('#rsi-file-navigator');
  const search = nav.getByRole("searchbox");
  const filters = nav.getByRole("button",{name:"Search settings",exact:true});
  const panel = nav.getByRole("dialog",{name:"Search settings"});
  const result = dir=>nav.getByRole("button",{name:dir+"/Pictures.md",exact:true});
  await search.fill("pctres");
  await result("Documents").waitFor();
  assert.deepEqual(await result("Documents").locator("mark").allTextContents(),["P","ct","res"]);
  for (const dir of [".private","ignored","dist"]) assert.equal(await result(dir).count(),0);
  await filters.click();
  await panel.waitFor();
  assert.deepEqual(await page.evaluate(()=>window.searchWrites),[]);
  await panel.getByRole("checkbox",{name:"Include hidden entries"}).check();
  await result(".private").waitFor();
  await panel.getByRole("checkbox",{name:"Use workspace ignore files"}).uncheck();
  await result("ignored").waitFor();
  await panel.getByRole("checkbox",{name:"dist",exact:true}).uncheck();
  await result("dist").waitFor();
  const field = panel.getByRole("textbox");
  await field.fill("../invalid");
  await field.press("Enter");
  assert.match(await panel.getByRole("alert").innerText(),/relative/);
  await field.fill("Documents/Pictures.md");
  await field.press("Enter");
  await result("ignored").waitFor();
  assert.equal(await result("Documents").count(),0);
  await panel.screenshot({path:join(report,"search-settings.png")});
  await field.press("Escape");
  await panel.waitFor({state:"hidden"});
  assert(await filters.evaluate(el=>document.activeElement===el));
  assert.equal(await search.inputValue(),"pctres");
  await filters.click();
  await panel.getByRole("button",{name:"Remove exclusion Documents/Pictures.md"}).click();
  await result("Documents").waitFor();
  await panel.getByRole("button",{name:"Restore search defaults"}).click();
  await result("Documents").waitFor();
  assert.equal(await result("dist").count(),0);
  const searchWrites = await page.evaluate(()=>window.searchWrites);
  assert.deepEqual(searchWrites,[...Array(5).fill("setItem"),"removeItem"]);
  await panel.getByRole("button",{name:"Close search settings"}).click();
  await search.fill("");
  const dormantFrames = await page.locator('.rsi-file-viewer iframe').count();
  await page.evaluate(() => {
    window.previewMessages = 0;
    addEventListener('message', event => {
      if (event.source === document.querySelector('.rsi-file-viewer iframe')?.contentWindow) {
        window.previewMessages++;
      }
    });
  });
  const toolbar = [];
  for (const name of ['New file', 'New folder']) {
    const action = nav.getByRole('button', {name, exact:true});
    await action.waitFor();
    const {width, height, y} = await action.boundingBox();
    assert(width >= 44 && height >= 44);
    toolbar.push({name, width, height, y});
  }
  assert.equal(toolbar[1].height, toolbar[0].height, 'folder creation must fit a single line');
  assert.equal(toolbar[1].y, toolbar[0].y);
  const directory = nav.getByRole('button', {name:folder, exact:true});
  async function menu(name, action) {
    if (name !== folder && await directory.getAttribute('aria-expanded') !== 'true') await directory.click();
    await nav.getByRole('button', {name:'File actions: ' + name, exact:true}).click();
    await page.locator('[data-menu-action="' + action + '"]').click();
  }
  const form = nav.locator('form');
  const [download] = await Promise.all([page.waitForEvent('download'), menu(filename, 'download')]);
  assert.equal(download.suggestedFilename(), filename);
  assert.deepEqual(await readFile(await download.path()), await readFile(join(service.workspace, original)));
  await download.delete();
  await menu(filename, 'rename');
  assert.equal(await form.getByRole('textbox').inputValue(), original);
  await form.getByRole('textbox').fill(renamed);
  await form.getByRole('textbox').press('Enter');
  await waitUntil(() => readFile(join(service.workspace, renamed), 'utf8').then(text => text === 'Recorded notes.', () => false), 'renamed file on disk');
  await assert.rejects(access(join(service.workspace, original)), {code:'ENOENT'});
  await nav.getByRole('button', {name:'Notes 2.txt', exact:true}).click();
  const inlineViewer = page.locator('.rsi-dock-host:not([hidden]) .rsi-file-viewer .rsi-inline-preview');
  const htmlViewer = page.frameLocator('.rsi-file-viewer iframe');
  await inlineViewer.getByText('Recorded notes.', {exact:true}).waitFor();
  const beforeTheme = documentReads;
  const colors = await checkPreviewThemes(page, report, settingsDocument);
  assert.equal(documentReads,beforeTheme);
  await writeFile(join(service.workspace, renamed), 'Updated notes.');
  await inlineViewer.getByText('Updated notes.', {exact:true}).waitFor();
  await page.getByRole('button', {name:'Close file preview', exact:true}).click();
  await menu(folder, 'new-file');
  assert.equal(await form.getByRole('textbox').inputValue(), folder + '/');
  await form.getByRole('textbox').fill(created);
  await form.getByRole('textbox').press('Enter');
  await waitUntil(() => access(join(service.workspace, created)).then(() => true, () => false), 'created nested file');
  await menu('New notes.txt', 'delete');
  const confirm = form.locator('[data-confirm-delete]');
  assert.equal(await confirm.getAttribute('data-confirm-delete'), created);
  await page.screenshot({path: join(report,'nested-file-action.png')});
  await confirm.click();
  await waitUntil(() => access(join(service.workspace, created)).then(() => false, err => err.code === 'ENOENT'), 'removed created file');
  assert.equal(await readFile(join(service.workspace, renamed), 'utf8'), 'Updated notes.');
  const filesTab = page.locator('[data-dock-strip-tab=files]');
  const reads = documentReads;
  async function show(name, first) {
    if (!await nav.isVisible()) await filesTab.click();
    await nav.getByRole('button', {name,exact:true}).click();
    await waitUntil(() => inlineViewer.locator('pre').evaluate(
      (el, expected) => el.textContent.charAt(0) === expected, first,
    ), 'rendered ' + name);
  }
  for (const name of ['A','B','A','C','A','B']) await show(name + '.txt', name);
  const largeReads = documentReads - reads;
  assert.equal(largeReads,3, 'each live document owns one watched read');
  const activeNav = page.locator('.rsi-dock-host:not([hidden]) .rsi-file-navigator');
  const navigatorToggle = page.getByRole("button", {name:"File navigator",exact:true});
  const firstResize = await navigatorToggle.evaluate(toggle => {
    toggle.click();
    const divider = toggle.closest(".rsi-dock-host").querySelector(".rsi-file-divider");
    const initial = divider.getAttribute("aria-valuenow");
    divider.dispatchEvent(new KeyboardEvent("keydown", {key:"ArrowRight",bubbles:true,cancelable:true}));
    return [initial,divider.getAttribute("aria-valuenow")];
  });
  assert.deepEqual(firstResize,["260","244"],"the first key works before ResizeObserver delivery");
  await page.locator('.rsi-file-divider:visible').press('Home');
  assert(await activeNav.evaluate(nav => {
    const [search, settings, file, folder] = [...nav.querySelectorAll('.rsi-file-nav-header :is(input,button)')]
      .map(control => control.getBoundingClientRect());
    return search.top === settings.top && file.top >= search.bottom && file.top === folder.top &&
      nav.scrollWidth === nav.clientWidth;
  }), 'a narrow touch navigator keeps search and settings above both creation buttons');
  const transfer = await activeNav.getByRole('button', {name:'B.txt',exact:true}).evaluate(el => {
    const dataTransfer = new DataTransfer();
    el.dispatchEvent(new DragEvent("dragstart", {bubbles:true,dataTransfer}));
    const exported = dataTransfer.getData("DownloadURL");
    const token = dataTransfer.getData("application/x-rsi-workspace-file");
    el.dispatchEvent(new DragEvent("dragend", {bubbles:true,dataTransfer}));
    return {temporary:exported.includes(":B.txt:blob:"),opaque:!!token && !token.includes("B.txt")};
  });
  assert.deepEqual(transfer,{temporary:true,opaque:true});
  await navigatorToggle.click();
  await writeFile(join(service.workspace,"A.txt"),"A changed while hidden");
  await page.locator('.rsi-inline-preview[data-preview-name="A.txt"]').waitFor({state:"detached"});
  assert.equal(documentReads - reads, 3, "a hidden change and a drag start no reads");
  await page.locator('[data-dock-strip-tab^="document:file-"]').filter({hasText:"A.txt"}).click();
  await inlineViewer.getByText("A changed while hidden",{exact:true}).waitFor();
  assert.equal(documentReads - reads, 4);
  await show('empty.txt', '');
  await show('B.txt', 'B');
  assert.equal(await page.evaluate(() => window.previewMessages), 0);
  const beforeClose = documentReads;
  await page.getByRole('button', {name:'Close file preview', exact:true}).click();
  await writeFile(join(service.workspace, 'B.txt'), 'Reopened.');
  await show('B.txt', 'R');
  assert.equal(await inlineViewer.locator('pre').textContent(), 'Reopened.');
  assert.equal(documentReads - beforeClose,1);
  await page.getByRole('button', {name:'Close file preview', exact:true}).click();
  assert.equal(dormantFrames,0);
  await page.setViewportSize({width:390,height:844});
  await nav.waitFor();
  assert.equal(documentReads - beforeClose,1);
  if (await directory.getAttribute("aria-expanded") !== "true") await directory.click();
  await nav.getByRole("button",{name:"Pictures.md",exact:true}).click();
  const embedded = inlineViewer.getByRole("img",{name:"Sample"});
  assert.equal(await embedded.evaluate(async image=>{await image.decode();return image.naturalWidth;}),123);
  await inlineViewer.getByText("Missing",{exact:true}).waitFor();
  await inlineViewer.getByText("External",{exact:true}).waitFor();
  assert.equal(await inlineViewer.locator(".md-body img").count(),1);
  await page.screenshot({path:join(report,"markdown-image.png")});
  await page.getByRole('button', {name:'Close file preview', exact:true}).click();
  const beforeHtml = byteReads;
  await nav.getByRole('button', {name:htmlName, exact:true}).click();
  const viewer = htmlViewer;
  const htmlChild = viewer.frameLocator('iframe.html-sandbox-host');
  const title = htmlChild.getByRole('heading',{name:'Review complete'});
  await title.waitFor();
  assert.equal(await viewer.getByRole('button', {name:'Static safe'}).getAttribute('aria-pressed'),'true');
  assert.equal(await title.evaluate(el => getComputedStyle(el).color),'rgb(11, 93, 83)');
  assert.equal(await htmlChild.locator('script, iframe, [href]').count(),0);
  assert.equal(await title.evaluate(() => window.origin === 'null' && !window.fixtureScript),true);
  assert.equal(await htmlChild.getByRole('img',{name:'diagram'}).evaluate(img => img.decode().then(() => img.naturalWidth)),12);
  const modeSizes = await viewer.locator('.preview-bar button').evaluateAll(buttons =>
    buttons.map(el => Math.min(el.offsetWidth, el.offsetHeight)));
  assert.equal(modeSizes.length,3);
  assert.ok(Math.min(...modeSizes) >= 44,JSON.stringify(modeSizes));
  const bounds = await page.locator('.rsi-file-preview > header button:visible').evaluateAll(buttons =>
    buttons.map(el => {
      const {x,y,width,height}=el.getBoundingClientRect();
      return {x,y,width,height};
    }));
  assert.ok(bounds.length >= 3 && bounds.every(b => b.width >= 44 && b.height >= 44 &&
    b.x + b.width <= 390 && b.y === bounds[0].y),JSON.stringify(bounds));
  const heading = await page.locator('.rsi-file-preview > header:visible > strong').evaluate(el => {
    const name = el.querySelector("bdi").firstChild;
    const suffix = document.createRange();
    suffix.setStart(name,name.data.lastIndexOf("."));
    suffix.setEnd(name,name.length);
    const extension = suffix.getBoundingClientRect();
    const bounds = el.getBoundingClientRect();
    return {
      text:el.textContent, title:el.title, truncated:el.scrollWidth > el.clientWidth,
      overflow:getComputedStyle(el).textOverflow,
      visible:extension.left >= bounds.left && extension.right <= bounds.right + 1,
    };
  });
  assert.deepEqual(heading,{text:htmlName,title:htmlName,truncated:true,overflow:"ellipsis",visible:true});
  const staticReads = byteReads - beforeHtml;
  assert.equal(staticReads, 0, 'Static Safe opened linked files');
  await page.screenshot({path:join(report,'html-static.png')});
  await viewer.getByRole('button',{name:'Preview', exact:true}).click();
  const preview = await title.evaluate(node => {
    const shadow = node.getRootNode();
    return {
      styles:[...shadow.querySelectorAll("style")].map(style => style.previousElementSibling?.tagName ?? null),
      foreground:getComputedStyle(node).color,
      weight:getComputedStyle(shadow.querySelector("p")).fontWeight,
      stylesheet:getComputedStyle(shadow.querySelector("p")).color,
      href:shadow.querySelector("a").getAttribute("href"),
      isolated:window.origin === "null" && window.inlineScript === "external" && !window.__TAURI_INTERNALS__,
    };
  });
  assert.deepEqual(preview,{styles:["META","STYLE","H1"], foreground:"rgb(11, 93, 83)", weight:"600", stylesheet:"rgb(21, 78, 133)", href:"#link", isolated:true});
  await page.screenshot({path:join(report,'html-preview.png')});
  await viewer.getByRole('button',{name:'Source'}).click();
  assert.equal(await viewer.locator('pre').textContent(),html);
  await viewer.getByRole("combobox",{name:"Source"}).selectOption("code.js");
  assert.equal(await viewer.locator("pre").textContent(),script);
  assert(await viewer.locator("pre").evaluate(()=>!window.fixtureScript));
  await viewer.getByRole('button',{name:'Static safe'}).click();
  await title.waitFor();
  assert.equal(await htmlChild.locator('script, iframe, [href]').count(),0);
  const linkedReads = byteReads - beforeHtml;
  assert.equal(linkedReads, 2, 'Preview and Source should share two linked files');
  const previous = await page.locator('.rsi-file-viewer iframe').elementHandle();
  await page.getByRole('button', {name:'Close file preview', exact:true}).click();
  assert.equal(await previous.evaluate(el => el.isConnected),false);
  assert.equal(appReads, 1, "the menu and file controls must share one application catalog");
  await writeBrowserResult(join(report, 'result.json'), browser, {
    ok:true, emptyWorkbench, appReads, toolbar, original, renamed, created, downloaded:true, watchedPreview:true, pathCompletion:true,skillReads,
    colors,transfer,cache:{dormantFrames,largeReads,empty:true,reopenReads:1,hiddenRefreshReads:1},
    preview,searchWrites,relativeImage:true,staticReads,linkedReads,linkedScriptSource:true,staticHtml:{bounds,modeSizes,style:true,dataImage:true,source:true,frameReset:true},sha256:await paired.sha256(),
  });
} catch (error) {
  if (page) await recordTaskFailure(page, report, {error:String(error), errors:[]});
  throw error;
} finally {
  await cleanupAll(() => browser?.close(), () => service?.close(), closePaired);
}
