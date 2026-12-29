import DOMPurify from "dompurify";
import "../src/code-font.css";
import "./preview.css";
import {linkedHtmlReference} from "../src/features/files/html-link.ts";
import {createLocalPreviewRenderer} from "./local-preview.js";

function packedHtml(text, assets, scripted) {
  const scripts = scripted ? "'unsafe-inline'" : "'none'";
  const policy = `default-src 'none'; script-src ${scripts}; style-src 'unsafe-inline'; img-src data:; font-src data:; frame-src 'none'; base-uri 'none'; form-action 'none'`;
  const header = '<!doctype html><meta charset="utf-8"><meta http-equiv="Content-Security-Policy" content="' + policy + '">';
  const excluded = ["noscript","base","meta","iframe","frame","object","embed",
    "set","animate","animateMotion","animateTransform","template"];
  if (!scripted) {
    try {
      return header + DOMPurify.sanitize(text, {
        WHOLE_DOCUMENT:true, FORBID_TAGS:excluded, FORBID_ATTR:["href","xlink:href"],
      });
    } finally {
      // Removed attributes refer back to their elements and the entire parsed document.
      DOMPurify.removed.length = 0;
    }
  }
  // Use an inert tree until all URLs have been resolved against the finite asset map.
  const template = document.createElement("template");
  template.innerHTML = text;
  const fragment = template.content;
  for (const el of fragment.querySelectorAll(excluded.join(","))) el.remove();
  for (const el of fragment.querySelectorAll("link,script[src]")) {
    const script = el.localName === "script";
    const reference = linkedHtmlReference(el);
    const asset = reference && assets?.get(reference);
    if (script && asset?.kind === "script") {
      el.removeAttribute("src");
      el.textContent = asset.data.replace(/<\/script/gi,"<\\/script");
    } else if (!script && asset?.kind === "stylesheet") {
      const sheet = document.createElement("style");
      sheet.textContent = asset.data.replace(/<\/style/gi,"<\\/style");
      if (el.media) sheet.media = el.media;
      el.replaceWith(sheet);
    } else el.remove();
  }
  for (const anchor of fragment.querySelectorAll('[href]:not([href^="#"])')) anchor.removeAttribute("href");
  return header + template.innerHTML;
}

if (window !== window.top) {
  const renderer = createLocalPreviewRenderer(document.body, {packedHtml});
  window.addEventListener("message", function receive(event) {
    if (event.source !== parent) return;
    const data = event.data ?? {};
    if (data.type === "reset") {
      if (data.checkFocus) parent.postMessage({type:"rsi.preview.reset",focused:document.hasFocus()}, location.origin);
      renderer.reset();
      return;
    }
    if (data.type === "line") return renderer.revealLine(data.line);
    const style = document.documentElement.style;
    if (data.theme === "light" || data.theme === "dark") style.colorScheme = data.theme;
    if (data.codeFont !== undefined) {
      style.setProperty("--rsi-code-font",data.codeFont);
      style.setProperty("--rsi-code-font-size",data.codeSize);
    }
    if (data.type !== "theme") {
      const focused = document.activeElement !== document.body && document.hasFocus();
      renderer.render(data);
      if (focused) document.querySelector('.preview-bar button[aria-pressed="true"]')?.focus({preventScroll:true,focusVisible:true});
    }
  });
  parent.postMessage("rsi.preview.ready", location.origin);
}
