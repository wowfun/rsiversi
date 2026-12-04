export interface ShortcutSpec {
  id: string;
  label: () => string;
  combo: string;
  allowInInput?: boolean;
  target?: EventTarget;
  handler: (event: KeyboardEvent) => void;
}

const PREFIX = "rsi.shortcut.";
const KEY_NAMES: Record<string,string> = {
  Slash:"/", Backslash:"\\", Backquote:"`", Minus:"-", Equal:"=", BracketLeft:"[", BracketRight:"]",
  Comma:",", Period:".", Semicolon:";", Quote:"'",
};
function recordable(binding: string): boolean {
  const parts = /^(Mod\+)?(Alt\+)?(Shift\+)?([A-Za-z][A-Za-z0-9]{0,31})$/.exec(binding);
  if (!parts) return false;
  const code = parts[4]!;
  if (/^(?:Tab|Escape|Unidentified|(?:Alt|Shift|Control|Meta)(?:Left|Right))$/.test(code)) return false;
  return Boolean(parts[1] || parts[2] || /^F(?:[1-9]|1\d|2[0-4])$/.test(code));
}
type Item = ShortcutSpec & {binding: string; code: string | null; mod: boolean; alt: boolean; shift: boolean};

function bind(item: Item, value: string | null) {
  const candidate = item.combo === "Escape" ? item.combo : value ?? item.combo;
  if (candidate === item.binding) return;
  item.binding = candidate === "" || candidate === item.combo || recordable(candidate) ? candidate : item.combo;
  const parts = item.binding.split("+");
  item.code = parts.pop() || null;
  item.mod = parts.includes("Mod");
  item.alt = parts.includes("Alt");
  item.shift = parts.includes("Shift");
}

export class ShortcutRegistry {
  readonly #items = new Map<string, Item>();
  readonly #apple = typeof navigator !== "undefined" && /Mac|iPhone|iPad|iPod/i.test(navigator.platform);
  onBindingsChanged?: () => void;

  register(spec: ShortcutSpec): () => void {
    const item: Item = { ...spec, binding: "", code: null, mod:false, alt:false, shift:false };
    let override = null;
    try {
      if (spec.combo !== "Escape") override = localStorage.getItem(PREFIX + spec.id);
    } catch { /* A restricted document uses the registered defaults. */ }
    bind(item, override);
    this.#items.set(spec.id, item);
    return () => {
      if (this.#items.get(spec.id) === item) {
        this.#items.delete(spec.id);
      }
    };
  }

  *bindings() {
    for (const item of this.#items.values()) {
      const keys = item.binding ? item.binding.split("+").map(key =>
        key === "Mod" ? (this.#apple ? "⌘" : "Ctrl") : KEY_NAMES[key] ?? key.replace(/^(?:Key|Digit)/,""),
      ) : [];
      yield {id: item.id, label: item.label(), keys, binding:item.binding, defaultBinding:item.combo};
    }
  }

  recorded(event: KeyboardEvent): string | null {
    if ((this.#apple ? event.ctrlKey : event.metaKey) || event.getModifierState("AltGraph")) return null;
    const combo = (this.#apple ? event.metaKey : event.ctrlKey) ? "Mod+" : "";
    const binding = combo + (event.altKey ? "Alt+" : "") + (event.shiftKey ? "Shift+" : "") + event.code;
    return recordable(binding) ? binding : null;
  }

  storageChanged = (event: StorageEvent) => {
    if (event.storageArea !== localStorage) return;
    if (event.key === null) {
      for (const item of this.#items.values()) bind(item, localStorage.getItem(PREFIX + item.id));
    } else if (event.key.startsWith(PREFIX)) {
      const item = this.#items.get(event.key.slice(PREFIX.length));
      if (!item) return;
      bind(item, localStorage.getItem(event.key));
    } else return;
    this.onBindingsChanged?.();
  };

  async change(id: string, expected: string, binding: string) {
    const item = this.#items.get(id);
    if (!item || item.combo === "Escape" || (binding !== "" && !recordable(binding))) return "invalid";
    try {
      return await navigator.locks.request(PREFIX, () => {
        for (const row of this.#items.values()) {
          if (row.combo !== "Escape") bind(row, localStorage.getItem(PREFIX + row.id));
        }
        if (item.binding !== expected) return "changed";
        if (binding === item.binding) return "saved";
        if (binding) {
          for (const row of this.#items.values()) {
            if (row !== item && row.binding === binding) return "conflict";
          }
        }
        if (binding === item.combo) localStorage.removeItem(PREFIX + id);
        else localStorage.setItem(PREFIX + id, binding);
        bind(item, binding);
        return "saved";
      });
    } catch {
      return "unavailable";
    }
  }

  handleKeyDown = (event: KeyboardEvent): boolean => {
    const target = event.target as HTMLElement | null;
    const inEditable = Boolean(
      target &&
        (target.tagName === "INPUT" ||
          target.tagName === "TEXTAREA" ||
          target.tagName === "SELECT" ||
          target.isContentEditable),
    );
    if (this.#apple ? event.ctrlKey : event.metaKey) return false;
    const modPressed = this.#apple ? event.metaKey : event.ctrlKey;
    const code = event.code || (/^[a-z]$/i.test(event.key) ? "Key" + event.key.toUpperCase()
      : event.key === "/" ? "Slash" : event.key);

    for (const spec of this.#items.values()) {
      if (spec.target && spec.target !== target) continue;
      if (inEditable && !spec.allowInInput && !spec.target) continue;
      if (
        spec.mod === modPressed &&
        spec.shift === event.shiftKey &&
        spec.alt === event.altKey &&
        spec.code === code
      ) {
        event.preventDefault();
        spec.handler(event);
        return true;
      }
    }
    return false;
  };
}
