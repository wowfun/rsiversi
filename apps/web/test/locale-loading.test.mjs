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
  const {createStore} = await import("../src/kernel/store.ts");
  const {syncWorkbenchLocale} = await import("../src/plugins/workbench-view.ts");
  assert.equal(deviceLocale, "zh-CN");
  assert.equal(root.lang, "zh-CN", "importing the shell must leave the launcher language alone");
  setLocale("en");
  assert.equal(root.lang, "en");
  assert.equal(requests, 0);

  offline = true;
  const store = createStore({lastError:"Connection lost"});
  const preferences = {store:createStore({locale:"zh-CN"})};
  const controller = {store, preferences};
  await syncWorkbenchLocale(controller);
  assert.equal(store.getSnapshot().lastError, "Connection lost");
  assert.equal(store.getSnapshot().languageUnavailable, true);
  assert.equal(localeStore.getSnapshot(), "en");
  syncWorkbenchLocale(controller);
  assert.equal(store.version, 1, "resynchronizing the same preference reports the failure only once");
  preferences.store.setState({locale:"en"});
  syncWorkbenchLocale(controller);
  assert.equal(store.getSnapshot().languageUnavailable, false);
  assert.equal(store.getSnapshot().lastError, "Connection lost");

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
