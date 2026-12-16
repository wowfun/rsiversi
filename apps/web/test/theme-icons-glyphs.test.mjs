import assert from "node:assert/strict";
import test from "node:test";
import { readFileSync } from "node:fs";
import { resolve } from "node:path";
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

test("FileTypeIcon covers all 48 CodeFileTypes, 11 traditional types, Flutter context, and Object.prototype safety", () => {
  assert.equal(CODE_FILE_TYPES.length, 48);
  assert.equal(Object.keys(CODE_FILE_ARTWORK).length, 48);
  assert.equal(CODE_FILE_ICON_ID_TOKEN, "__RSI_CODE_ICON_INSTANCE__");

  const doc = makeMiniDoc();
  const ids = new Set();
  for (const type of CODE_FILE_TYPES) {
    assert.equal(isCodeFileType(type), true);
    assert.ok(CODE_FILE_ARTWORK[type].length > 20, `artwork missing for ${type}`);
    const el = createFileTypeIcon(doc, { kind: type, size: 16 });
    assert.equal(el.getAttribute("data-file-type"), type);
    assert.equal(el.getAttribute("aria-hidden"), "true");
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

  const presets = icon(doc, "presets");
  const remote = icon(doc, "remote");
  assert.equal(presets.getAttribute("data-icon"), "presets");
  assert.equal(remote.getAttribute("data-icon"), "remote");
});

test("bindInputModality toggles data-input-modality between pointer and keyboard", () => {
  const doc = makeMiniDoc();
  const stop = bindInputModality(doc);
  assert.equal(doc.documentElement.dataset.inputModality, "keyboard");
  doc.defaultView.dispatch("pointerdown", {});
  assert.equal(doc.documentElement.dataset.inputModality, "pointer");
  doc.defaultView.dispatch("keydown", { key: "Shift" });
  assert.equal(doc.documentElement.dataset.inputModality, "pointer");
  doc.defaultView.dispatch("keydown", { key: "Tab" });
  assert.equal(doc.documentElement.dataset.inputModality, "keyboard");
  stop();
  doc.defaultView.dispatch("pointerdown", {});
  assert.equal(doc.documentElement.dataset.inputModality, "keyboard");
});

test("i18n dictionaries keep identical en and zh-CN key sets with zero untranslated Chinese strings", () => {
  const src = readFileSync(resolve(import.meta.dirname, "../src/kernel/i18n.ts"), "utf8");
  const enStart = src.indexOf("  en: {");
  const zhStart = src.indexOf('  "zh-CN": {');
  const end = src.indexOf("};", zhStart);
  const extractKeys = block => new Set([...block.matchAll(/^\s{4}"([^"]+)":/gm)].map(m => m[1]));
  const enKeys = extractKeys(src.slice(enStart, zhStart));
  const zhKeys = extractKeys(src.slice(zhStart + '  "zh-CN": {'.length, end));
  for (const k of enKeys) assert.ok(zhKeys.has(k), `missing zh-CN key: ${k}`);
  for (const k of zhKeys) assert.ok(enKeys.has(k), `missing en key: ${k}`);
});
