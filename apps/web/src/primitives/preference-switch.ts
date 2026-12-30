import { t } from "../kernel/i18n.ts";

export function preferenceSwitch(host: HTMLElement, key: string, name?: string, description?: string | HTMLElement) {
  const doc = host.ownerDocument;
  const label = doc.createElement("label");
  label.className = "rsi-field rsi-preference-switch";
  const text = doc.createElement("span");
  text.className = "rsi-field-text";
  text.textContent = t(key);
  const input = doc.createElement("input");
  input.type = "checkbox";
  input.setAttribute("role", "switch");
  input.setAttribute("aria-label", text.textContent);
  if (name) input.name = name;
  if (description) {
    const hint = typeof description === "string" ? doc.createElement("small") : description;
    hint.id = "rsi-" + key.replaceAll(".", "-") + "-hint";
    if (typeof description === "string") hint.textContent = t(description);
    text.append(hint);
    input.setAttribute("aria-describedby", hint.id);
  }
  label.append(text, input);
  host.append(label);
  return input;
}
