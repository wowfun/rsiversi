import assert from "node:assert/strict";
import { mkdir, writeFile } from "node:fs/promises";
import { join } from "node:path";
import { zipSync, strToU8 } from "fflate";
import { chromium, firefox } from "playwright";
import { liveFixture } from "./live-fixture.mjs";
import { cleanupAll } from "./cleanup.mjs";
import { closePaired, paired } from "./paired-env.mjs";
import { startService, waitUntil } from "./service.mjs";
import { browserNames } from "./task-checks.mjs";
import { openSidebarSettings, connectWithLocalLaunch, isSessionSettled, launchBrowserOptions, openWorkspaceSession, protocols, readSessionHistory, registerWorkspace, rsiApi, submitSessionPrompt, waitForWorkbench } from "./workbench-browser.mjs";

const report = process.env.RSI_WEB_REPORT;
assert(report, "Provide a fresh RSI_WEB_REPORT directory");
const live = process.argv.includes("--live");
const marker = "Linden-" + Math.random().toString(36).slice(2, 10);
const priorAnswer = "The current branch. Its tracking label is " + marker + ".";
const at = "2025-04-06T07:08:09.123456Z";
const row = id => ({ id, inserted_at: at, updated_at: at });
function message(id, parent_id, role, content, status = "FINISHED") {
  return { id, parent_id, role, status, inserted_at: at,
    fragments: [{ type: role === "USER" ? "REQUEST" : "RESPONSE", content }] };
}
const turns = 160;
const maskedPrompt = "Archive question 1 with an example token ";
const syntheticCredential = "ghp_" + "x".repeat(36);
function archive() {
  const items = {
    "manifest.json": { export_format_version: 3 },
    "user.json": { email: "PRIVATE_PROFILE" },
    "chat_session_index.json": ["a", "b", "c"].map(row),
    "chat_sessions/a.json": { ...row("a"), title: "Broken", messages: [message(1, 1, "USER", "cycle")] },
    "chat_sessions/b.json": { ...row("b"), title: "Archive notes", current_message_id: 6, messages: [
      message(1, null, "USER", "Which branch was kept?"), message(2, 1, "ASSISTANT", priorAnswer),
      message(3, 2, "USER", "Withdrawn"), message(4, 3, "ASSISTANT", "PRIVATE_FILTER", "CONTENT_FILTER"),
      message(5, 4, "USER", "Second question"), message(6, 5, "ASSISTANT", "PRIVATE_UNFINISHED", "WIP"),
      message(7, 1, "ASSISTANT", "PRIVATE_BRANCH"),
    ] },
    "chat_sessions/c.json": { ...row("c"), title: "Long conversation", messages: Array.from({ length: turns }, (_, i) => [
      message(i * 2 + 1, i * 2 || null, "USER", i === 0 ? maskedPrompt + syntheticCredential : "Archive question " + (i + 1)),
      message(i * 2 + 2, i * 2 + 1, "ASSISTANT", i + 1 === turns ? "长回答".repeat(20000) : "Archive response " + (i + 1)),
    ]).flat() },
  };
  const zip = zipSync(Object.fromEntries(Object.entries(items).map(([k, v]) => [k, strToU8(JSON.stringify(v))])));
  return { name: "deepseek-export.zip", mimeType: "application/zip", buffer: Buffer.from(zip) };
}

async function check(name, engine) {
  const directory = join(report, name);
  const browser = await engine.launch(launchBrowserOptions());
  let service, fixture;
  try {
    if (live) {
      fixture = await liveFixture({ localWeb: true, foregroundHost: true });
      service = fixture.service;
      await mkdir(directory);
    } else {
      await mkdir(directory);
      service = await startService({ binary: paired.binary, assets: paired.assets, report: directory,
        localWeb: true, foregroundHost: true });
    }
    const page = await browser.newPage({ locale: "en-US", viewport: { width: 1440, height: 900 } });
    page.setDefaultTimeout(15000);
    let workers = 0;
    const errors = [];
    let credentialLogged = false;
    page.on("console", message => { if (message.text().includes(syntheticCredential)) credentialLogged = true; });
    page.on("pageerror", error => errors.push(error.name));
    page.on("worker", worker => { if (worker.url().endsWith("/assets/chat-import.js")) workers++; });
    await connectWithLocalLaunch(page, service.launchUrl);
    const workspace = await registerWorkspace(page, service.workspace);
    const limits = await rsiApi(page, protocols.session, "session", "chat-import-limits", 1, "read", null);
    assert.equal(limits.status, 200);
    assert.equal(limits.body.max_conversation_bytes, 16 * 1024 ** 2);
    await page.reload();
    await waitForWorkbench(page);
    await openSidebarSettings(page);
    const importer = page.locator(".rsi-chat-import");
    const open = importer.locator('[data-action="open-chat-import"]');
    const dialog = importer.getByRole("dialog", { name: "Import DeepSeek chats" });
    const choose = importer.locator('[data-action="choose-chat-archive"]');
    const submit = importer.locator('[data-action="import-chat"]');
    const status = importer.getByRole("status");
    const select = importer.getByRole("combobox");
    const file = importer.locator('input[type="file"]');
    const source = archive();
    await open.click();
    await dialog.waitFor();
    assert(await choose.evaluate(el => el === document.activeElement));
    assert(await submit.isDisabled());
    await page.keyboard.press("Escape");
    await dialog.waitFor({state:"hidden"});
    assert(await open.evaluate(el => el === document.activeElement));
    await open.click();
    assert.equal(workers, 0);
    await choose.evaluate((target, {name, mimeType, bytes}) => {
      const dataTransfer = new DataTransfer();
      dataTransfer.items.add(new File([new Uint8Array(bytes)], name, { type: mimeType }));
      target.dispatchEvent(new DragEvent("drop", { bubbles:true, cancelable:true, dataTransfer }));
    }, {name:source.name, mimeType:source.mimeType, bytes:[...source.buffer]});
    assert.equal(await choose.locator("bdi").innerText(), source.name);
    await select.selectOption(workspace.id);
    await file.setInputFiles({ ...source, name: "wrong.txt", mimeType: "text/plain" });
    await status.filter({ hasText: /valid DeepSeek ZIP/ }).waitFor();
    assert.equal(await choose.locator("bdi").innerText(), source.name);
    await file.setInputFiles(source);
    for (const width of [1440, 390]) {
      await page.setViewportSize({ width, height: width === 390 ? 844 : 900 });
      await submit.scrollIntoViewIfNeeded();
      assert(await dialog.evaluate(el => el.scrollWidth <= el.clientWidth + 1 &&
        el.matches(":modal") && el.getBoundingClientRect().bottom <= innerHeight));
      assert.equal(await importer.locator("#rsi-import-path").innerText(), workspace.coordinates.path);
      for (const control of [choose, select, submit]) {
        const { height } = await control.boundingBox();
        assert(height >= 44, control + " height " + height + " at " + width);
      }
      await page.screenshot({ path: join(directory, "selection-" + width + ".png") });
    }
    assert.equal(workers, 0);
    await page.setViewportSize({ width: 1440, height: 900 });
    const saved = [];
    const sizes = [];
    const route = "**/session/import-chat/1/mutation";
    let release;
    const pause = new Promise(resolve => { release = resolve; });
    await page.route(route, async call => {
      const request = call.request();
      const body = request.postDataJSON();
      assert.equal(request.headers()["content-type"], "application/json");
      assert.equal(body.workspace_id, workspace.id);
      assert.doesNotMatch(request.postData(), /PRIVATE_|Withdrawn/);
      sizes.push(request.postDataBuffer().byteLength);
      if (sizes.length === 1) await pause;
      await call.continue();
    });
    page.on("response", async response => {
      if (response.url().endsWith("/session/import-chat/1/mutation") && response.ok()) {
        const record = await response.json();
        if (record.enrolled) saved.push(record.session_id);
      }
    });
    await submit.press("Enter");
    await waitUntil(() => sizes.length === 1, "first import dispatched");
    await importer.getByRole("button", { name: "Stop", exact: true }).press("Enter");
    await status.filter({ hasText: /Finishing/ }).waitFor();
    release();
    await status.filter({ hasText: /Stopped. Saved 1/ }).waitFor();
    assert.equal(sizes.length, 1);
    await dialog.getByRole("button", { name: "Close" }).click();
    await open.click();
    assert(await submit.isDisabled());
    await select.selectOption(workspace.id);
    await file.setInputFiles(source);
    await submit.press("Space");
    await status.filter({ hasText: /Saved 2 · Skipped 1/ }).waitFor();
    await waitUntil(() => saved.length === 3, "three separate enrollments");
    assert.equal(new Set(saved).size, 3);
    assert.equal(sizes.length, 3);
    assert.equal(workers, 2);
    assert.equal(await importer.getByRole("combobox").count(), 0);
    assert(sizes[2] > 128 * 1024);
    await page.screenshot({ path: join(directory, "result.png") });
    await page.unroute(route);
    let uncertain = 0;
    await page.route(route, async call => {
      uncertain++;
      await call.abort("failed");
    });
    await page.keyboard.press("Escape");
    await open.click();
    await select.selectOption(workspace.id);
    await file.setInputFiles(source);
    await submit.click();
    await status.filter({ hasText: /unconfirmed/ }).waitFor();
    assert.equal(uncertain, 1);
    const previews = [];
    const pageLimits = [];
    page.on("websocket", socket => socket.on("framesent", ({payload}) => {
      if (typeof payload !== "string" || !payload.startsWith("01:")) return;
      const separator = payload.indexOf("\n");
      const route = payload.slice(0, separator);
      if (route.endsWith("/session/turn-outline/1/read")) previews.push(JSON.parse(payload.slice(separator + 1)).input);
      if (route.endsWith("/session/conversation-history/16/read")) {
        const {target, input} = JSON.parse(payload.slice(separator + 1));
        if (target === saved[2]) pageLimits.push(input.limit);
      }
    }));
    await service.restart();
    await connectWithLocalLaunch(page, service.launchUrl);
    const history = async target => {
      const response = await rsiApi(page, protocols.session, "session", "conversation-history", 16, "read",
        { target, input: { before: null, limit: 32, include_inherited: false } });
      assert.equal(response.status, 200);
      return response.body.body.entries;
    };
    const short = await history(saved[0]);
    assert.deepEqual(short.map(e => e.imported), ["question", "answer", "question", "unfinished"]);
    assert.equal(short[1].text, priorAnswer);
    assert.equal((await history(saved[2])).at(-1).text.length, 60000);
    await page.setViewportSize({width:1800, height:900});
    await openWorkspaceSession(page, workspace, saved[2]);
    const rail = page.locator(`[data-turn-rail][data-turn-count="${turns}"]`);
    const current = rail.locator('[aria-current="true"]');
    await current.waitFor();
    assert.deepEqual(previews, []);
    assert.deepEqual(pageLimits, [32]);
    assert(await rail.getByRole("button").count() <= 51);
    await current.focus();
    await page.keyboard.press("Home");
    const tooltip = page.getByRole("tooltip").filter({hasText:"Archive response 1"});
    await tooltip.waitFor();
    const label = await tooltip.locator(".rsi-turn-rail-prompt").innerText();
    assert(label.startsWith(maskedPrompt.trim()) && !label.includes("ghp_"), "mask before the visible prompt limit");
    assert.deepEqual(previews, [1]);
    await page.screenshot({ path: join(directory, "turn-outline.png") });
    await page.keyboard.press("Enter");
    await waitUntil(() => page.locator(".rsi-entry-user").filter({hasText:maskedPrompt.trim()}).evaluateAll(items =>
      items.some(el => el.getBoundingClientRect().top >= 0 && el.getBoundingClientRect().bottom < innerHeight)), "first archived turn visible");
    assert.deepEqual(pageLimits, [32, turns - 32]);
    assert.deepEqual(previews, [1]);
    await page.keyboard.press("Escape");
    await tooltip.waitFor({state:"hidden"});
    await page.setViewportSize({width:1440, height:900});
    await openWorkspaceSession(page, workspace, saved[0]);
    await page.getByText("The original reply did not finish.", { exact: true }).waitFor();
    assert.equal(await page.locator(".rsi-imported-source").count(), 2);
    await page.screenshot({ path: join(directory, "history.png") });
    assert.deepEqual(errors, []);
    assert(!credentialLogged, "credential must not be logged");
    assert.equal(service.provider.requests.length, 0);
    let continuation;
    if (live) {
      await submitSessionPrompt(page, saved[0],
        "Return only the tracking label in the earlier assistant reply about the branch. Do not use tools.");
      await waitUntil(() => isSessionSettled(page, saved[0]), "continued imported Session", 180_000);
      const answer = (await history(saved[0])).findLast(e => !e.imported && e.role === "assistant");
      assert(answer?.text.includes(marker), "continuation must quote the archived label");
      const { facts } = await readSessionHistory(page, saved[0]);
      const settlements = facts.filter(f => (f.body ?? f).type === "model_attempt_settled");
      assert(settlements.length);
      assert.equal(service.provider.requests.length, 0);
      continuation = { model: fixture.model, recalled: true, settlements: settlements.length, mockRequests: 0 };
    }
    await writeFile(join(directory, "result.json"), JSON.stringify({
      ok: true, browser: browser.version(), sha256: await paired.sha256(), sizes, workers,
      uncertain, maxBytes: limits.body.max_conversation_bytes,
      outline: {turns, previews, pageLimits, masked:true, credentialLogged},
      afterRestart: short.map(e => e.imported), enrolled: saved.length, modelRequestsDuringImport: 0, continuation,
    }, null, 2));
  } finally {
    await cleanupAll(() => browser.close(), () => fixture ? fixture.close() : service?.close());
  }
}

if (!live) await mkdir(report);
try {
  for (const [name, engine] of [["chromium", chromium], ["firefox", firefox]]) {
    if (live ? name === "chromium" : browserNames(process.env.RSI_WEB_BROWSER).includes(name)) await check(name, engine);
  }
} finally {
  await closePaired();
}
