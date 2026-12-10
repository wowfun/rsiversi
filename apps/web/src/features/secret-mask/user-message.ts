import { t } from "../../kernel/i18n.ts";
import { icon } from "../../primitives/icon.ts";
import { CredentialScanner } from "./credential-scanner.ts";
import { formatTables } from "./format-tables.ts";

export function createUserMessageRenderer() {
  let scanner: CredentialScanner | undefined;
  return (container: HTMLElement, text: string) => {
    const doc = container.ownerDocument;
    let offset = 0;
    while (offset < text.length) {
      scanner ??= new CredentialScanner(formatTables());
      const match = scanner.match(text, offset);
      if (!match) {
        container.append(text.slice(offset));
        break;
      }
      const {start, end, masked} = match;
      if (offset < start) container.append(text.slice(offset, start));
      offset = end;
      const value = doc.createElement("span");
      value.className = "rsi-masked-value";
      const toggle = doc.createElement("button");
      toggle.type = "button";
      toggle.className = "rsi-mask-toggle";
      const show = (revealed: boolean) => {
        value.textContent = revealed ? text.slice(start, end) : masked;
        toggle.setAttribute("aria-pressed", String(revealed));
        toggle.setAttribute("aria-label", t(revealed ? "secret.hide" : "secret.reveal"));
        toggle.replaceChildren(icon(doc, revealed ? "eye-off" : "eye"));
      };
      show(false);
      toggle.addEventListener("click", () => show(toggle.getAttribute("aria-pressed") !== "true"));
      container.append(value, toggle);
    }
  };
}

export function createUserMessagePrefixReader() {
  let scanner: CredentialScanner | undefined;
  return (text: string, limit: number): { prefix: string; continued: boolean } => {
    if (!text) return { prefix: "", continued: false };
    scanner ??= new CredentialScanner(formatTables());
    const match = scanner.match(text, 0);
    if (!match) {
      return { prefix: text.slice(0, limit), continued: text.length > limit };
    }
    const end = Math.min(limit, match.start);
    return { prefix: text.slice(0, end), continued: true };
  };
}
