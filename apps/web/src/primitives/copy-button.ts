import { t } from "../kernel/i18n.ts";
import { icon } from "./icon.ts";

export type CopyText = (text: string) => Promise<void>;

export function copyButton(doc: Document, kind: "message" | "code" | "source" | "path", read: () => string, write: CopyText) {
  const button = doc.createElement("button");
  button.type = "button";
  const code = kind === "code";
  button.className = code ? "rsi-btn-ghost rsi-copy-code"
    : kind === "source" ? "rsi-copy-source"
    : kind === "path" ? "rsi-btn-ghost" : "rsi-message-action rsi-copy-message";
  if (kind === "path") button.dataset.action = "copy-path";
  if (kind === "message") button.dataset.messageAction = "copy";
  function show(result?: "copied" | "failed") {
    const label = result === "copied" ? t("message.copied") : result === "failed" ? t("message.copyFailed")
      : kind === "path" ? t("nav.hover.copyPath", {path:read()})
      : t(code ? "message.copyCode" : kind === "source" ? "files.copyText" : "message.copy");
    if (code) button.textContent = label;
    else {
      button.title = label;
      button.setAttribute("aria-label", label);
      button.replaceChildren(icon(doc, result === "copied" ? "check" : result === "failed" ? "alert" : "copy"));
    }
  }
  show();
  bindCopyFeedback(button, read, write, show);
  return button;
}

export function bindCopyFeedback(button: HTMLButtonElement, read: () => string | undefined,
    write: CopyText, show: (result?: "copied" | "failed") => void) {
  let pending: { text: string } | undefined;
  let reset: ReturnType<typeof setTimeout> | undefined;
  function restore() {
    reset = undefined;
    show();
  }
  button.addEventListener("click", async () => {
    const text = read();
    if (text === undefined || pending?.text === text) return;
    if (reset !== undefined) {
      clearTimeout(reset);
      restore();
    }
    const request = pending = { text };
    let result: "copied" | "failed";
    try {
      await write(text);
      result = "copied";
    } catch {
      result = "failed";
    }
    if (request !== pending) return;
    pending = undefined;
    if (!button.isConnected) return;
    show(result);
    reset = setTimeout(restore, 1000);
  });
  return () => {
    pending = undefined;
    if (reset !== undefined) clearTimeout(reset);
  };
}
