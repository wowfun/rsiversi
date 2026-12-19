import { t } from "../kernel/i18n.ts";

type ObjectValue = Record<string, unknown> | readonly unknown[];

/** Enumerate only opened branches. Do not copy object fields or large arrays. */
export function* jsonFields(value: ObjectValue): Generator<[string, unknown]> {
  if (Array.isArray(value)) {
    for (let i = 0; i < value.length; i++) yield [String(i), value[i]];
  } else {
    const object = value as Record<string, unknown>;
    for (const key in object) if (Object.hasOwn(object, key)) yield [key, object[key]];
  }
}

export function jsonTree(doc: Document, value: unknown): HTMLElement {
  const root = doc.createElement("div");
  root.className = "rsi-json";
  function render(parent: HTMLElement, data: unknown, key?: string) {
    const nested = data !== null && typeof data === "object";
    const row = doc.createElement(nested ? "details" : "div");
    const line = nested ? doc.createElement("summary") : row;
    parent.append(row);
    if (line !== row) row.append(line);
    if (key !== undefined) {
      const label = doc.createElement("span");
      label.className = "rsi-json-key";
      label.textContent = JSON.stringify(key);
      line.append(label, ": ");
    }
    if (!nested) {
      const text = doc.createElement("span");
      text.className = "rsi-json-" + typeof data;
      line.append(text);
      if (typeof data !== "string" || data.length <= 256) {
        text.textContent = JSON.stringify(data);
        return;
      }
      text.textContent = JSON.stringify(data.slice(0, 256)) + "… ";
      const expand = doc.createElement("button");
      expand.type = "button";
      expand.textContent = t("json.full");
      expand.onclick = () => {
        text.textContent = JSON.stringify(data);
        text.tabIndex = -1;
        text.focus({preventScroll:true});
        expand.remove();
      };
      line.append(expand);
      return;
    }
    line.append(Array.isArray(data) ? "[" + data.length + "]" : "{…}");
    const details = row as HTMLDetailsElement;
    details.ontoggle = () => {
      if (!details.open) {
        details.replaceChildren(line);
        return;
      }
      if (details.childElementCount > 1) return;
      const fields = jsonFields(data as ObjectValue);
      const children = doc.createElement("div");
      children.className = "rsi-json-fields";
      const more = doc.createElement("button");
      more.type = "button";
      more.textContent = t("json.more");
      details.append(children);
      let next = fields.next();
      function page() {
        const start = children.childElementCount;
        for (let i = 0; i < 24 && !next.done; i++) {
          const [key, datum] = next.value;
          render(children, datum, key);
          next = fields.next();
        }
        if (!next.done) details.append(more);
        else more.remove();
        if (start) {
          const first = children.children[start] as HTMLElement;
          first.tabIndex = -1;
          first.focus();
        }
      }
      more.onclick = page;
      page();
    };
    if (parent === root) details.open = true;
  }
  render(root, value);
  return root;
}
