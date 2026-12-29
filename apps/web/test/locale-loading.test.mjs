import assert from "node:assert/strict";
import { registerHooks } from "node:module";
import test from "node:test";

test("an explicit English profile on a Chinese device never requests the other dictionary", async ctx => {
  Object.defineProperty(globalThis, "navigator", {value:{languages:["zh-CN"]}, configurable:true});
  globalThis.__RSI_RELEASE_BUNDLE__ = true;
  const root = {lang:"zh-CN"};
  globalThis.document = {documentElement:root};
  let requests = 0;
  let offline = false;
  const hook = registerHooks({
    resolve(specifier, context, next) {
      if (specifier === "./i18n-zh.ts") {
        requests++;
        if (offline) throw new Error("dictionary unavailable");
      }
      return next(specifier, context);
    },
  });
  ctx.after(() => hook.deregister());

  const {deviceLocale, setLocale, localeStore, t} = await import("../src/kernel/i18n.ts");
  assert.equal(deviceLocale, "zh-CN");
  assert.equal(root.lang, "zh-CN", "importing the shell must leave the launcher language alone");
  setLocale("en");
  assert.equal(root.lang, "en");
  assert.equal(requests, 0);

  offline = true;
  let failures = 0;
  await setLocale("zh-CN", () => failures++);
  assert.equal(failures, 1);
  assert.equal(localeStore.getSnapshot(), "en");
  setLocale("en");

  offline = false;
  const pending = setLocale("zh-CN");
  setLocale("en");
  await pending;
  assert.equal(root.lang, "en", "the late dictionary cannot change the active choice");
  assert.equal(t("settings.language"), "Language");
  setLocale("zh-CN");
  assert.equal(root.lang, "zh-CN");
  assert.equal(t("settings.language"), "语言");
  assert.equal(requests, 2);
});
