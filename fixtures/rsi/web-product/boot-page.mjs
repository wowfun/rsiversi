import assert from "node:assert/strict";
import {join} from "node:path";
import {waitForWorkbench} from "./workbench-browser.mjs";

export async function verifyBootPage(context, origin, browser) {
  const page = await context.newPage();
  page.setDefaultTimeout(10000);
  const report = process.env.RSI_WEB_REPORT;
  try {
    await page.setViewportSize({width:390, height:844});
    await page.emulateMedia({reducedMotion:"reduce"});
    const retry = page.locator("#retry-boot");
    const alert = page.locator("#error");
    await page.addInitScript(() => {
      window.lifecycle = [];
      window.__RSI_DESKTOP_INVOKE__ = async payload => {
        const {operation} = JSON.parse(payload);
        if (operation.kind === "hello" || operation.kind === "close") window.lifecycle.push(operation);
        if (operation.kind === "hello") return {reopen:false, desktop:{version:"fixture",package:null}};
      };
    });
    async function expectClose(attempt) {
      await page.evaluate(detail => window.dispatchEvent(new CustomEvent("rsi-native-close", {detail})), attempt);
      await page.waitForFunction(() => window.lifecycle.some(({kind}) => kind === "close"));
      assert.deepEqual(await page.evaluate(() => window.lifecycle),
        [{kind:"hello"}, {kind:"close",attempt,ready:true}]);
    }

    for (const asset of ["css", "js"]) {
      const url = "**/assets/workbench." + asset;
      await page.route(url, route => route.fulfill({status:503, body:"unavailable"}));
      if (asset === "css") await page.goto(origin, {waitUntil:"commit"});
      else await retry.click();
      await retry.waitFor();
      assert.match(await alert.textContent(),/workbench files|工作台文件/);
      assert(await retry.evaluate(el => el === document.activeElement));
      assert.equal(await page.locator("#login-panel, #receipt").count(), 0, "authenticated boot never mounts sign-in controls");
      assert.equal(await page.locator("#root > *").count(),0);
      await expectClose(asset === "css" ? 1 : 2);
      await page.unroute(url);
    }
    await retry.click();
    await waitForWorkbench(page);
    await expectClose(3);

    await page.addInitScript(() => {
      const observer = new MutationObserver(() => {
        const el = document.getElementById("rsi-authenticated-bootstrap");
        if (!el?.textContent) return;
        observer.disconnect();
        const payload = JSON.parse(el.textContent);
        payload.boot_manifest = {revision:"c".repeat(64), reload_required:false, modules:[
          {id:"fixture.notes",entry_url:"/assets/boot-failure.js",abi:"rsi-esm-v1",
            module_digest:"e".repeat(64),style_urls:[]},
        ]};
        el.textContent = JSON.stringify(payload);
      });
      document.addEventListener("readystatechange", () => {
        window.firstProgress = document.getElementById("boot-progress");
      }, {once:true});
      observer.observe(document, {childList:true,subtree:true});
    });
    await page.route("**/assets/boot-failure.js", route => route.fulfill({
      contentType:"text/javascript",
      body:'export async function activate() { await new Promise(done => window.failActivation = done); throw new Error("private startup detail"); }',
    }));
    await page.reload({waitUntil:"commit"});
    await page.waitForFunction(() => Boolean(window.failActivation));
    const progress = page.getByRole("progressbar");
    assert.equal(await progress.getAttribute("aria-valuemax"),"1");
    assert.equal(await progress.getAttribute("aria-valuenow"),"0");
    assert.match(await page.locator("#status").textContent(),/fixture\.notes/);
    assert(await progress.evaluate(el => el === window.firstProgress));
    assert.equal(await progress.evaluate(el => getComputedStyle(el).animationName),"none");
    if (report) await page.screenshot({path:join(report,browser+"-boot-progress.png")});
    await page.evaluate(() => window.failActivation());
    await retry.waitFor();
    assert(await retry.evaluate(el => el === document.activeElement));
    assert.match(await alert.textContent(),/fixture\.notes/);
    assert.doesNotMatch(await alert.textContent(),/private startup detail/);
    assert.equal(await page.locator("#root > *").count(),0);
    assert.equal(await page.locator("#login-panel, #receipt").count(), 0);
    assert(await progress.isHidden());
    await expectClose(4);
    if (report) await page.screenshot({path:join(report,browser+"-boot-failed.png")});
  } finally { await page.close(); }
}
