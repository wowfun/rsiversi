import { t } from "../../kernel/i18n.ts";
import { icon } from "../../primitives/icon.ts";
import { CredentialScanner } from "./credential-scanner.ts";
import { formatTables } from "./format-tables.ts";

type BindToggle = (button: HTMLButtonElement, action: () => void) => void;
const listen: BindToggle = (button, action) => button.addEventListener("click", () => {
  if (button.checkVisibility()) action();
});

export function createUserText() {
  let scanner: CredentialScanner | undefined;
  let visible: Map<HTMLButtonElement, (reveal: boolean) => void> | undefined;

  function conceal(root?: Node, remember = false) {
    if (!visible?.size) return;
    let restore: ((reveal: boolean) => void)[] | undefined;
    for (const [button, show] of visible) {
      if (root && !root.contains(button)) continue;
      if (remember) (restore ??= []).push(show);
      show(false);
    }
    if (restore) return () => { for (const show of restore) show(true); };
  }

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
      range.append(value);
      container.append(range);
      if (!bind) { value.textContent = masked; continue; }
      const toggle = doc.createElement("button");
      toggle.type = "button";
      toggle.className = "rsi-mask-toggle";
      const show = (revealed: boolean) => {
        if (revealed) (visible ??= new Map()).set(toggle, show);
        else visible?.delete(toggle);
        value.textContent = revealed ? text.slice(start, end) : masked;
        toggle.setAttribute("aria-pressed", String(revealed));
        toggle.setAttribute("aria-label", t(revealed ? "secret.hide" : "secret.reveal"));
        toggle.replaceChildren(icon(doc, revealed ? "eye-off" : "eye"));
      };
      show(false);
      bind(toggle, () => show(!visible?.has(toggle)));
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

  return {render, prefix, conceal};
}
