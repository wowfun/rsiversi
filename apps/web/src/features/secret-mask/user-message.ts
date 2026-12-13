import { t } from "../../kernel/i18n.ts";
import { icon } from "../../primitives/icon.ts";
import { CredentialScanner } from "./credential-scanner.ts";
import { formatTables } from "./format-tables.ts";

type BindToggle = (button: HTMLButtonElement, action: () => void) => void;
const listen: BindToggle = (button, action) => button.addEventListener("click", action);

export function createUserText() {
  let scanner: CredentialScanner | undefined;

  function render(container: HTMLElement, text: string, bind: BindToggle | null = listen) {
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
      const range = doc.createElement("span");
      range.className = "rsi-secret-node";
      const value = doc.createElement("span");
      value.className = "rsi-masked-value";
      value.textContent = masked;
      range.append(value);
      container.append(range);
      if (!bind) continue;
      const toggle = doc.createElement("button");
      toggle.type = "button";
      toggle.className = "rsi-mask-toggle";
      const show = (revealed: boolean) => {
        toggle.setAttribute("aria-pressed", String(revealed));
        toggle.setAttribute("aria-label", t(revealed ? "secret.hide" : "secret.reveal"));
        toggle.replaceChildren(icon(doc, revealed ? "eye-off" : "eye"));
      };
      show(false);
      bind(toggle, () => {
        const revealed = toggle.getAttribute("aria-pressed") !== "true";
        value.textContent = revealed ? text.slice(start, end) : masked;
        show(revealed);
      });
      range.append(toggle);
    }
  }

  function prefix(text: string, limit: number) {
    if (!text) return { prefix: "", continued: false };
    scanner ??= new CredentialScanner(formatTables());
    const match = scanner.match(text, 0);
    if (!match) {
      return { prefix: text.slice(0, limit), continued: text.length > limit };
    }
    return { prefix: text.slice(0, Math.min(limit, match.start)), continued: true };
  }

  return {render, prefix};
}
