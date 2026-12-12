import { t } from "../../kernel/i18n.ts";
import { icon } from "../../primitives/icon.ts";

export type CopyText = (text: string) => Promise<void>;

export function copyButton(doc: Document, kind: "message" | "code", read: () => string, write: CopyText) {
  const button = doc.createElement("button");
  button.type = "button";
  const code = kind === "code";
  button.className = code ? "rsi-btn-ghost rsi-copy-code" : "rsi-message-action rsi-copy-message";
  if (!code) button.dataset.messageAction = "copy";
  function show(result?: "copied" | "failed") {
    const label = result === "copied" ? t("message.copied") : result === "failed" ? t("message.copyFailed")
      : t(code ? "message.copyCode" : "message.copy");
    if (code) button.textContent = label;
    else {
      button.title = label;
      button.setAttribute("aria-label", label);
      button.replaceChildren(icon(doc, result === "copied" ? "check" : result === "failed" ? "alert" : "copy"));
    }
  }
  show();
  let pending: { text: string } | undefined;
  let reset: ReturnType<typeof setTimeout> | undefined;
  function restore() {
    reset = undefined;
    show();
  }
  button.addEventListener("click", async () => {
    const text = read();
    if (pending?.text === text) return;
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
  return button;
}
