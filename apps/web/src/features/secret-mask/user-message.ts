import { t } from "../../kernel/i18n.ts";
import { icon } from "../../primitives/icon.ts";
import { CredentialScanner } from "./credential-scanner.ts";
import { formatTables } from "./format-tables.ts";

export function createUserMessageRenderer() {
  let scanner: CredentialScanner | undefined;
  return (container: HTMLElement, text: string) => {
    scanner ??= new CredentialScanner(formatTables());
    const doc = container.ownerDocument;
    let offset = 0;
    for (let match; (match = scanner.match(text, offset)); offset = match.end) {
      container.append(text.slice(offset, match.start));
      const raw = text.slice(match.start, match.end);
      const masked = match.masked;
      const value = doc.createElement("span");
      value.className = "rsi-masked-value";
      const toggle = doc.createElement("button");
      toggle.type = "button";
      toggle.className = "rsi-mask-toggle";
      const show = (revealed: boolean) => {
        value.textContent = revealed ? raw : masked;
        toggle.setAttribute("aria-pressed", String(revealed));
        toggle.setAttribute("aria-label", t(revealed ? "secret.hide" : "secret.reveal"));
        toggle.replaceChildren(icon(doc, revealed ? "eye-off" : "eye"));
      };
      show(false);
      toggle.addEventListener("click", () => show(toggle.getAttribute("aria-pressed") !== "true"));
      container.append(value, toggle);
    }
    container.append(text.slice(offset));
  };
}
