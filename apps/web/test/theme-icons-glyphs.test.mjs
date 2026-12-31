import assert from "node:assert/strict";
import test from "node:test";
import { readdirSync, readFileSync, statSync } from "node:fs";
import { join, resolve } from "node:path";
import {
  CODE_FILE_TYPES,
  classifyFileType,
  createFileTypeIcon,
  fileExtension,
  isCodeFileType,
  isLinkCodeExtension,
} from "../src/primitives/file-type-icon.ts";
import { CODE_FILE_ARTWORK, CODE_FILE_ICON_ID_TOKEN } from "../src/primitives/code-file-icon-artwork.ts";
import {
  SITE_GLYPH_PATHS,
  createSiteGlyph,
  resolveSiteGlyphKey,
  resolveSiteGlyphPath,
} from "../src/primitives/site-glyph.ts";
import { connectorArtwork, pluginArtwork, pluginsEmpty } from "../src/plugins/plugin-artwork.ts";
import { icon } from "../src/primitives/icon.ts";
import { bindInputModality } from "../src/primitives/input-modality.ts";

class MiniSvgElement {
  constructor(tag) {
    this.tagName = tag;
    this.attrs = new Map();
    this.children = [];
    this.innerHTML = "";
  }
  setAttribute(k, v) { this.attrs.set(k, String(v)); }
  getAttribute(k) { return this.attrs.get(k) ?? null; }
  append(...nodes) { this.children.push(...nodes); }
  cloneNode(deep) {
    const copy = new MiniSvgElement(this.tagName);
    copy.attrs = new Map(this.attrs);
    if (deep) copy.children = this.children.map(child => child.cloneNode(true));
    return copy;
  }
}

function makeMiniDoc() {
  const listeners = new Map();
  const root = { dataset: {} };
  return {
    documentElement: root,
    defaultView: {
      addEventListener(type, fn, opts) {
        const list = listeners.get(type) ?? [];
        list.push(fn);
        listeners.set(type, list);
        opts?.signal?.addEventListener("abort", () => {
          const cur = listeners.get(type);
          if (cur) listeners.set(type, cur.filter(item => item !== fn));
        });
      },
      dispatch(type, event = {}) {
        for (const fn of listeners.get(type) ?? []) fn(event);
      },
    },
    createElementNS(_ns, tag) {
      return new MiniSvgElement(tag);
    },
  };
}

test("FileTypeIcon covers all 48 CodeFileTypes, 11 traditional types, Flutter context, and Object.prototype safety", async () => {
  assert.equal(CODE_FILE_TYPES.length, 48);
  assert.equal(Object.keys(CODE_FILE_ARTWORK).length, 48);
  assert.equal(CODE_FILE_ICON_ID_TOKEN, "__RSI_CODE_ICON_INSTANCE__");

  const doc = makeMiniDoc();
  const initial = createFileTypeIcon(doc, { path: "source.ts" });
  assert.equal(initial.getAttribute("viewBox"), "0 0 28 28");
  assert.ok(initial.children.length > 0);
  await new Promise(setImmediate);
  assert.equal(initial.getAttribute("viewBox"), "0 0 20 20");
  assert.equal(initial.innerHTML.replaceAll(/rsi-code-icon-\d+/g, CODE_FILE_ICON_ID_TOKEN), CODE_FILE_ARTWORK.typescript);
  const ids = new Set();
  for (const type of CODE_FILE_TYPES) {
    assert.equal(isCodeFileType(type), true);
    assert.ok(CODE_FILE_ARTWORK[type].length > 20, `artwork missing for ${type}`);
    const el = createFileTypeIcon(doc, { kind: type, size: 16 });
    assert.equal(el.getAttribute("data-file-type"), type);
    assert.equal(el.getAttribute("aria-hidden"), "true");
    assert.ok(el.innerHTML.length > 20);
    assert.equal(el.getAttribute("viewBox"), "0 0 20 20");
    assert.equal(el.innerHTML.includes(CODE_FILE_ICON_ID_TOKEN), false);
    const match = /rsi-code-icon-\d+/.exec(el.innerHTML);
    if (match) {
      assert.equal(ids.has(match[0]), false, "instance IDs must be unique across icons");
      ids.add(match[0]);
    }
  }

  // Context-sensitive Flutter detection vs plain Dart
  assert.equal(classifyFileType("lib/main.dart"), "dart");
  assert.equal(classifyFileType("lib/main.dart", { files: { "pubspec.yaml": "name: app\nflutter:\n  uses-material-design: true" } }), "flutter");
  assert.equal(classifyFileType("Dockerfile.prod"), "docker");
  assert.equal(classifyFileType("app.component.ts"), "angular");
  assert.equal(classifyFileType("README"), "markdown");
  assert.equal(classifyFileType("report.xlsx"), "excel");
  assert.equal(classifyFileType("deck.pptx"), "ppt");
  assert.equal(classifyFileType("manual.pdf"), "pdf");
  assert.equal(classifyFileType("photo.webp"), "image");
  assert.equal(classifyFileType("clip.mp4"), "video");
  assert.equal(classifyFileType("notes.docx"), "word");
  assert.equal(classifyFileType("index.html"), "html");
  assert.equal(classifyFileType("styles.scss"), "code");
  assert.equal(fileExtension("a/b/file.Tar.Gz"), "Gz");
  assert.equal(fileExtension("dir.ext\\file"), "");
  assert.equal(fileExtension("dir.ext\\file.RS"), "RS");
  assert.equal(classifyFileType("dir.ext\\file.RS"), "rust");
  assert.equal(fileExtension("dir.ext/"), "");
  assert.equal(isLinkCodeExtension("RS"), true);
  assert.equal(isLinkCodeExtension("pdf"), false);

  // Prototype pollution / Object.prototype keys must fall back cleanly to "other"
  assert.equal(classifyFileType("constructor"), "other");
  assert.equal(classifyFileType("__proto__"), "other");
  assert.equal(classifyFileType("foo.toString"), "other");
  assert.equal(classifyFileType("valueOf.constructor"), "other");

  for (const kind of ["code", "excel", "folder", "html", "image", "markdown", "other", "pdf", "ppt", "video", "word"]) {
    const el = createFileTypeIcon(doc, { kind, size: 20 });
    assert.equal(el.getAttribute("data-file-type"), kind);
    assert.ok(el.getAttribute("class").includes(`rsi-file-type-${kind}`));
  }
});

test("SiteGlyph covers 34 external marks with longest-suffix matching and protocol filtering", () => {
  assert.equal(Object.keys(SITE_GLYPH_PATHS).length, 34);
  assert.equal(resolveSiteGlyphKey("https://weixin.qq.com/docs"), "wechat");
  assert.equal(resolveSiteGlyphKey("https://news.qq.com/a"), "qq");
  assert.equal(resolveSiteGlyphKey("https://gist.github.com/user/1"), "github");
  assert.equal(resolveSiteGlyphKey("https://youtu.be/dQw4w9WgXcQ"), "youtube");
  assert.equal(resolveSiteGlyphKey("https://developer.mozilla.org/en-US/"), "mdnwebdocs");
  assert.equal(resolveSiteGlyphKey("https://example.invalid/path"), undefined);
  assert.equal(resolveSiteGlyphKey("javascript:alert(1)"), undefined);
  assert.equal(resolveSiteGlyphKey("mailto:user@github.com"), undefined);
  assert.equal(resolveSiteGlyphKey("not a url"), undefined);
  assert.ok(resolveSiteGlyphPath("https://github.com/a/b")?.length > 10);

  const doc = makeMiniDoc();
  const glyph = createSiteGlyph(doc, { href: "https://github.com/org/repo", size: 14 });
  assert.ok(glyph);
  assert.equal(glyph.getAttribute("data-site-glyph"), "github");
  assert.equal(glyph.getAttribute("viewBox"), "-2 -2 28 28");
  assert.equal(glyph.getAttribute("aria-hidden"), "true");
  assert.equal(glyph.children.length, 1);
  assert.equal(createSiteGlyph(doc, { href: "https://unknown.example" }), undefined);
});

test("only repeated glyphs keep a template and each rendering is independent", () => {
  const doc = makeMiniDoc();
  const create = doc.createElementNS;
  const roots = [];
  doc.createElementNS = (ns, tag) => {
    const node = create(ns, tag);
    if (tag === "svg") roots.push(node);
    return node;
  };
  const first = icon(doc, "folder");
  assert.equal(first, roots[0]);
  first.children[0].setAttribute("fill", "red");
  const second = icon(doc, "folder");
  second.setAttribute("class", "changed");
  const third = icon(doc, "folder");
  assert.equal(roots.length, 2);
  assert.equal(third.getAttribute("class"), "rsi-icon");
  assert.notEqual(third.children[0].getAttribute("fill"), "red");
  assert.notEqual(third.children[0], second.children[0]);
  assert.equal(icon(doc, "folder", "medium"), roots[2]);
});

test("Inline dual-weight icons render without external sprite fetches", () => {
  const doc = makeMiniDoc();
  const regular = icon(doc, "settings", "regular");
  const medium = icon(doc, "settings", "medium");
  assert.equal(regular.getAttribute("data-icon"), "settings");
  assert.equal(regular.getAttribute("data-weight"), "regular");
  assert.equal(medium.getAttribute("data-weight"), "medium");
  assert.notEqual(regular.getAttribute("stroke-width"), medium.getAttribute("stroke-width"));
  assert.ok(regular.children.length > 0);
  assert.equal(regular.children.some(c => c.tagName === "use"), false);

  for (const name of ["models", "presets", "remote", "globe", "alert"]) {
    const glyph = icon(doc, name);
    assert.equal(glyph.getAttribute("data-icon"), name);
    assert.equal(glyph.getAttribute("viewBox"), "0 0 16 16");
    assert.equal(glyph.getAttribute("aria-hidden"), "true");
    assert.ok(glyph.children.every(path => path.getAttribute("vector-effect") === "non-scaling-stroke"));
  }

  for (const name of [
    "chevron-down", "chevron-right", "trash", "drag-dots", "edit-outline", "add",
    "new-chat", "triangle-right", "folder", "guide-terminal", "guide-files",
    "guide-browser", "guide-more", ...Object.values(pluginArtwork),
    ...Object.values(connectorArtwork), pluginsEmpty,
  ]) {
    const svg = icon(doc, name);
    assert.equal(svg.getAttribute("data-icon"), typeof name === "string" ? name : name.name);
    assert.equal(svg.getAttribute("aria-hidden"), "true");
    assert.ok(svg.children.length > 0, `icon ${name} must render inline artwork`);
    assert.equal(svg.children.some(c => c.tagName === "use"), false);
  }

  for (const name of ["chevron-up", "chevron-down", "chevron-right", "add", "refresh-sm", "search", "close", "sidebar", "split", "new-chat",
    "shield", "shield-check", "shield-write", "shield-auto", "shield-alert", "shield-off"]) {
    const glyph = icon(doc, name);
    assert.equal(glyph.getAttribute("stroke-width"), "1", name);
    assert.equal(icon(doc, name, "medium").getAttribute("stroke-width"), "1.3", name);
    assert.equal(glyph.getAttribute("stroke-linecap") ?? "butt", "butt", name);
    assert(glyph.children.every(path => path.getAttribute("vector-effect") === "non-scaling-stroke"), name);
  }

  // Per-render gradient ID substitution keeps two copies of a gradient artwork unique.
  const firstArt = icon(doc, pluginArtwork.subagent);
  const secondArt = icon(doc, pluginArtwork.subagent);
  const collectIds = node => [
    ...(node.getAttribute?.("id") ? [node.getAttribute("id")] : []),
    ...node.children.flatMap(collectIds),
  ];
  const ids1 = collectIds(firstArt);
  const ids2 = collectIds(secondArt);
  assert.ok(ids1.length > 0, "gradient artwork must emit defs gradient ids");
  for (const id of ids1) assert.equal(ids2.includes(id), false, `duplicate gradient id across renders: ${id}`);
});

test("pointer suppression follows focus until keyboard navigation, including on the same control", () => {
  const doc = makeMiniDoc();
  const win = doc.defaultView;
  class Control {
    marked = false;
    hasAttribute(name) { return name === "contenteditable" && this.editable; }
    toggleAttribute(name, present) {
      assert.equal(name, "data-rsi-pointer-focus");
      this.marked = present;
    }
    removeAttribute(name) { this.toggleAttribute(name, false); }
  }
  win.Element = Control;
  const a = new Control(), b = new Control();
  const focus = target => {
    if (doc.activeElement) win.dispatch("blur", {target:doc.activeElement});
    doc.activeElement = target;
    win.dispatch("focus", {target, composedPath:() => [target]});
  };
  const key = (key, isComposing = false) =>
    win.dispatch("keydown", {key, isComposing, composedPath:() => [doc.activeElement]});
  const state = () => [a.marked, b.marked];
  const stop = bindInputModality(doc);
  const editor = new Control();
  editor.editable = true;
  focus(editor);
  win.dispatch("pointerdown");
  assert.equal(editor.marked, false);
  key("Tab");
  focus(a);
  assert.deepEqual(state(), [false, false]);
  win.dispatch("pointerdown");
  assert.deepEqual(state(), [true, false]);
  focus(b);
  for (const name of ["Shift", "a", "Enter", "Escape"]) key(name);
  focus(b);
  assert.deepEqual(state(), [false, true]);
  focus(a);
  assert.deepEqual(state(), [false, false]);
  win.dispatch("pointerdown");
  key("Escape");
  doc.activeElement = undefined; // Removing a menu can skip blur.
  focus(b);
  focus(a);
  assert.deepEqual(state(), [false, false]);
  for (const name of ["Tab", "Home", "End", "ArrowUp", "PageUp", "PageDown"]) {
    win.dispatch("pointerdown");
    key(name);
    assert.deepEqual(state(), [false, false]);
  }
  win.dispatch("pointerdown");
  key("a");
  key("ArrowDown", true);
  focus(b);
  assert.deepEqual(state(), [false, true]);
  key("Meta");
  win.dispatch("blur", {target:win});
  focus(a);
  assert.deepEqual(state(), [true, false]);
  stop();
  key("Tab");
  focus(b);
  assert.deepEqual(state(), [false, false]);
  assert.equal(doc.documentElement.dataset.inputModality, undefined);
});

test("i18n dictionaries keep identical en and zh-CN key sets and resolve every literal t() call site", () => {
  const src = readFileSync(resolve(import.meta.dirname, "../src/kernel/i18n.ts"), "utf8");
  const zhSrc = readFileSync(resolve(import.meta.dirname, "../src/kernel/i18n-zh.ts"), "utf8");
  const enStart = src.indexOf("  en: {");
  const enEnd = src.indexOf("\n  },", enStart);
  const extractKeys = block => new Set([...block.matchAll(/^\s{2,4}"([^"]+)":/gm)].map(m => m[1]));
  const enKeys = extractKeys(src.slice(enStart, enEnd));
  const zhKeys = extractKeys(zhSrc);
  for (const k of enKeys) assert.ok(zhKeys.has(k), `missing zh-CN key: ${k}`);
  for (const k of zhKeys) assert.ok(enKeys.has(k), `missing en key: ${k}`);

  // Walk every source file under apps/web/src and assert every literal t("...") key exists.
  const srcRoot = resolve(import.meta.dirname, "../src");
  const walk = dir => readdirSync(dir).flatMap(entry => {
    const full = join(dir, entry);
    return statSync(full).isDirectory() ? walk(full) : full.endsWith(".ts") ? [full] : [];
  });
  for (const file of walk(srcRoot)) {
    const content = readFileSync(file, "utf8");
    for (const match of content.matchAll(/\bt\(\s*"([a-zA-Z0-9_.-]+)"\s*[,)]/g)) {
      const key = match[1];
      assert.ok(enKeys.has(key), `missing en i18n key "${key}" referenced in ${file}`);
      assert.ok(zhKeys.has(key), `missing zh-CN i18n key "${key}" referenced in ${file}`);
    }
  }
});

test("focus styles avoid a document-wide focus rule on every modality switch and use defined tokens", () => {
  const css = readFileSync(resolve(import.meta.dirname, "../src/workbench.css"), "utf8");
  assert.equal(css.includes("data-input-modality"), false);
  assert.match(css, /\.rsi-composer-input:is\(:focus,\s*:focus-visible\)\s*\{\s*outline:\s*none;\s*\}/);
  assert.match(css, /\.rsi-child-composer textarea:is\(:focus,\s*:focus-visible\)\s*\{\s*outline:\s*none;\s*\}/);
  // Undefined custom properties that caused broken styles must never reappear.
  assert.equal(/var\(--rsi-elevation-subtle\b/.test(css), false);
  assert.equal(/var\(--rsi-text-secondary\b/.test(css), false);
  assert.equal(/var\(--rsi-elevation-menu\b/.test(css), false);
  assert.match(css, /--rsi-active-bg:\s*light-dark\(/);
});
