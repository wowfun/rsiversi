import { t } from "../../kernel/i18n.ts";
import { icon } from "../../primitives/icon.ts";
import { CredentialScanner } from "./credential-scanner.ts";
import { formatTables } from "./format-tables.ts";

export type RenderRun = (host: HTMLElement, kind: "text" | "secret", text: string, offset: number, source:string) => ((visible: boolean) => void) | undefined;
type BindToggle = (button: HTMLButtonElement, action: () => void) => void;
const listen: BindToggle = (button, action) => button.addEventListener("click", () => {
  if (button.checkVisibility()) action();
});

export function createUserText() {
  let scanner: CredentialScanner | undefined;
  let visible: Map<HTMLButtonElement, (reveal: boolean) => void> | undefined;

  let choices: WeakMap<object, Set<number>> | undefined;

  function conceal(root?: Node) {
    if (!root) {
      scanner = undefined;
      choices = undefined;
    }
    if (!visible?.size) return;
    for (const [button, show] of visible) {
      if (!root || root.contains(button)) show(false);
    }
  }

  // Chat splits leading quotes into blocks. Trajectory renders the same text
  // in one block. Only user-selected mask positions cross that boundary.
  function message(entry:object, paint:(part:(el:HTMLElement, text:string)=>void)=>void, run?:RenderRun) {
    let controls: {button:HTMLButtonElement; toggle:()=>void}[] | undefined;
    const bind:BindToggle = (button, toggle) => {
      const index = (controls ??= []).push({button, toggle}) - 1;
      listen(button, () => {
        toggle();
        let selected = choices?.get(entry);
        if (visible?.has(button)) {
          if (!selected) (choices ??= new WeakMap()).set(entry, selected = new Set());
          selected.add(index);
        } else {
          selected?.delete(index);
          if (!selected?.size) choices?.delete(entry);
        }
      });
    };
    paint((el,text) => render(el,text,bind,run));
    if (!controls) return;
    return () => {
      const selected = choices?.get(entry);
      if (!selected) return;
      for (const index of selected) {
        const control = controls![index];
        if (control && !visible?.has(control.button)) control.toggle();
      }
    };
  }

  function render(container: HTMLElement, text: string, bind: BindToggle | null = listen, run?: RenderRun) {
    const doc = container.ownerDocument;
    let offset = 0;
    while (offset < text.length) {
      scanner ??= new CredentialScanner(formatTables());
      const match = scanner.match(text, offset);
      const stop = match?.start ?? text.length;
      if (offset < stop) {
        const plain = text.slice(offset, stop);
        if (run) run(container, "text", plain, offset, text);
        else container.append(plain);
      }
      if (!match) break;
      const {start, end, masked} = match;
      offset = end;
      const range = doc.createElement("span");
      range.className = "rsi-secret-node";
      const value = doc.createElement("span");
      value.className = "rsi-masked-value";
      range.append(value);
      container.append(range);
      const decorate = run?.(value, "secret", masked, start, text);
      if (!decorate) value.textContent = masked;
      if (!bind) continue;
      const toggle = doc.createElement("button");
      toggle.type = "button";
      toggle.className = "rsi-mask-toggle";
      const show = (revealed: boolean) => {
        if (revealed) {
          (visible ??= new Map()).set(toggle, show);
          decorate?.(false);
          value.textContent = text.slice(start, end);
        } else if (visible?.delete(toggle)) {
          if (decorate) decorate(true);
          else value.textContent = masked;
        }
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

  return {render, prefix, conceal, message, forget:(entry:object) => choices?.delete(entry)};
}
