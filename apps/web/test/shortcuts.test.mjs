import test from "node:test";
import assert from "node:assert/strict";
import {
  ShortcutRegistry,
  bindingIssue,
  isWebBindingAllowed,
  keyLabelsFor,
} from "../src/kernel/shortcuts.ts";

test("6-profile defaults resolve web:linux unassigned except Mod+Slash while desktop and web:windows/macos bind defaults", () => {
  const desktopAndWinMac = {
    "desktop:macos": "Mod+KeyN",
    "desktop:windows": "Mod+KeyN",
    "desktop:linux": "Mod+KeyN",
    "web:macos": "Mod+Alt+KeyN",
    "web:windows": "Mod+Alt+KeyN",
  };
  const allProfiles = {
    "desktop:macos": "Mod+Slash",
    "desktop:windows": "Mod+Slash",
    "desktop:linux": "Mod+Slash",
    "web:macos": "Mod+Slash",
    "web:windows": "Mod+Slash",
    "web:linux": "Mod+Slash",
  };
  const matrix = [
    ["desktop", "macos", "Mod+KeyN", false],
    ["desktop", "windows", "Mod+KeyN", true],
    ["desktop", "linux", "Mod+KeyN", false],
    ["web", "macos", "Mod+Alt+KeyN", false],
    ["web", "windows", "Mod+Alt+KeyN", true],
    ["web", "linux", "", false],
  ];
  for (const [runtime, platform, expectedNew, expectPlus] of matrix) {
    const reg = new ShortcutRegistry({ runtime, platform });
    assert.equal(reg.usesPlusSeparator, expectPlus, `${runtime}:${platform} plus separator`);
    reg.register({ id: "keyboard-shortcuts", label: () => "Open", defaults: allProfiles });
    reg.register({ id: "new-session", label: () => "New", defaults: desktopAndWinMac });
    const rows = Object.fromEntries([...reg.bindings()].map(r => [r.id, r.binding]));
    assert.equal(rows["keyboard-shortcuts"], "Mod+Slash", `${runtime}:${platform} shortcuts.open`);
    assert.equal(rows["new-session"], expectedNew, `${runtime}:${platform} new-session`);
  }
});

test("isWebBindingAllowed and bindingIssue enforce platform rules", () => {
  assert.equal(isWebBindingAllowed("Mod+Slash", "linux"), true);
  assert.equal(isWebBindingAllowed("Mod+Shift+Comma", "linux"), true);
  assert.equal(isWebBindingAllowed("Mod+Shift+Period", "linux"), true);
  assert.equal(isWebBindingAllowed("Mod+Alt+KeyN", "linux"), false);
  assert.equal(isWebBindingAllowed("Mod+Comma", "linux"), false);

  assert.equal(isWebBindingAllowed("Mod+Alt+KeyN", "windows"), true);
  assert.equal(isWebBindingAllowed("Mod+Shift+KeyF", "windows"), true);
  assert.equal(isWebBindingAllowed("Mod+Comma", "windows"), true);
  assert.equal(isWebBindingAllowed("Mod+Alt+Shift+KeyZ", "windows"), true);
  assert.equal(isWebBindingAllowed("Mod+KeyN", "windows"), false);

  assert.equal(isWebBindingAllowed("Mod+Alt+KeyN", "macos"), true);
  assert.equal(isWebBindingAllowed("Control+Backquote", "macos"), true);

  assert.equal(bindingIssue("KeyA", "web", "linux"), "modifier-required");
  assert.equal(bindingIssue("Shift+KeyA", "web", "linux"), "modifier-required");
  assert.equal(bindingIssue("Mod+KeyC", "web", "linux"), "reserved");
  assert.equal(bindingIssue("Mod+Alt+KeyN", "web", "linux"), "unsupported-browser");
  assert.equal(bindingIssue("Mod+Shift+Comma", "web", "linux"), null);
  assert.equal(bindingIssue("Mod+Alt+KeyN", "web", "windows"), null);
  assert.equal(bindingIssue("Mod+KeyN", "desktop", "linux"), null);
  assert.equal(bindingIssue("Mod+KeyY", "desktop", "linux"), "reserved");
  assert.equal(bindingIssue("Mod+KeyA", "desktop", "linux"), "reserved");
  assert.equal(bindingIssue("Mod+Alt+KeyY", "desktop", "linux"), null);
  assert.equal(bindingIssue("Mod+Shift+KeyA", "desktop", "linux"), null);
  assert.equal(bindingIssue("Mod+Alt+KeyY", "web", "linux"), "unsupported-browser");
  assert.equal(bindingIssue("Mod+BogusKey", "desktop", "linux"), "unsupported-key");
});

test("keyLabelsFor formats platform-native glyphs", () => {
  assert.deepEqual(keyLabelsFor("Mod+Slash", "linux"), ["Ctrl", "/"]);
  assert.deepEqual(keyLabelsFor("Mod+Alt+KeyK", "windows"), ["Ctrl", "Alt", "K"]);
  assert.deepEqual(keyLabelsFor("Mod+Alt+KeyK", "macos"), ["⌥", "⌘", "K"]);
  assert.deepEqual(keyLabelsFor("Mod+Shift+Comma", "macos"), ["⇧", "⌘", ","]);
});
