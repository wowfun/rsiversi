type ShortcutDialog = "settings" | "shortcuts";

export interface ShortcutSpec {
  id: string;
  label: () => string;
  alias?: () => string;
  combo: string;
  fixed?: "exact" | "also-shifted";
  allowInInput?: boolean;
  available?: (event: KeyboardEvent) => boolean;
  dialogs?: readonly ShortcutDialog[];
  target?: EventTarget;
  button?: HTMLButtonElement;
  handler: (event: KeyboardEvent, dialog?: ShortcutDialog) => void;
}

const FILE = "rsi-shortcuts.json";
const LEGACY_PREFIX = "rsi.shortcut.";
const MAX_FILE_BYTES = 65536;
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
type Item = ShortcutSpec & {shiftedCombo?: string; binding: string; code: string | null; mod: boolean; alt: boolean; shift: boolean};
export type ShortcutCommand = Readonly<Pick<Item, "id" | "label" | "alias" | "combo" | "binding" | "fixed">>;

type Overrides = Record<string, string>;

async function readOverrides(dir: FileSystemDirectoryHandle): Promise<Overrides | undefined> {
  let handle;
  try {
    handle = await dir.getFileHandle(FILE);
  } catch (error) {
    if (error instanceof DOMException && error.name === "NotFoundError") return;
    throw error;
  }
  const file = await handle.getFile();
  if (!file.size) return; // The first writer created the entry but never committed.
  if (file.size > MAX_FILE_BYTES) throw Error("Shortcut file too large");
  const values: unknown = JSON.parse(await file.text());
  if (!values || typeof values !== "object" || Array.isArray(values)) throw Error("Invalid shortcut map");
  for (const value of Object.values(values)) {
    if (typeof value !== "string" || (value && !recordable(value))) throw Error("Invalid shortcut binding");
  }
  return Object.setPrototypeOf(values, null) as Overrides;
}

async function writeOverrides(dir: FileSystemDirectoryHandle, values: Overrides) {
  const body = new Blob([JSON.stringify(values)]);
  if (body.size > MAX_FILE_BYTES) throw Error("Shortcut file too large");
  const file = await dir.getFileHandle(FILE, {create:true});
  const writer = await file.createWritable();
  await writer.write(body);
  await writer.close();
}

function readLegacy(items: Iterable<Item>): [Item, string][] {
  const entries: [Item, string][] = [];
  try {
    if (!localStorage.length) return entries;
    for (const item of items) {
      if (item.fixed) continue;
      const value = localStorage.getItem(LEGACY_PREFIX + item.id);
      if (value !== null) entries.push([item, value]);
    }
  } catch (error) {
    if (error instanceof DOMException && error.name === "SecurityError") return [];
    throw error;
  }
  return entries;
}

function keyLabels(binding: string, apple: boolean) {
  return binding ? binding.split("+").map(key =>
    key === "Mod" ? (apple ? "⌘" : "Ctrl") : KEY_NAMES[key] ?? key.replace(/^(?:Key|Digit)/, ""),
  ) : [];
}

function bind(item: Item, binding: string, apple: boolean) {
  if (binding === item.binding) return;
  item.binding = binding;
  const parts = item.binding.split("+");
  item.code = parts.pop() || null;
  item.mod = parts.includes("Mod");
  item.alt = parts.includes("Alt");
  item.shift = parts.includes("Shift");
  if (item.button) {
    const hint = item.button.querySelector("kbd");
    if (binding) {
      const keys = keyLabels(binding, apple);
      const label = keys.join(" + ");
      if (hint) hint.textContent = label;
      else item.button.title = label;
      if (item.mod) keys[0] = apple ? "Meta" : "Control";
      item.button.setAttribute("aria-keyshortcuts", keys.join("+"));
    } else {
      if (hint) hint.textContent = "";
      else item.button.removeAttribute("title");
      item.button.removeAttribute("aria-keyshortcuts");
    }
  }
}

export class ShortcutRegistry {
  readonly #items = new Map<string, Item>();
  readonly #apple = typeof navigator !== "undefined" && /Mac|iPhone|iPad|iPod/i.test(navigator.platform);
  #dir?: FileSystemDirectoryHandle;
  #channel?: BroadcastChannel;
  #overrides: Overrides = Object.create(null);
  #ready = false;
  onBindingsChanged?: () => void;

  register(spec: ShortcutSpec): () => void {
    const item: Item = { ...spec, binding: "", code: null, mod:false, alt:false, shift:false };
    if (spec.fixed === "also-shifted") item.shiftedCombo = spec.combo.replace(/[^+]+$/, "Shift+$&");
    this.#items.set(spec.id, item);
    if (spec.id in this.#overrides || (spec.fixed && this.#ready)) this.#apply(this.#overrides);
    else bind(item, this.#effective(item, this.#overrides), this.#apple);
    return () => {
      if (this.#items.get(spec.id) === item) {
        this.#items.delete(spec.id);
        if (spec.id in this.#overrides || (spec.fixed && this.#ready)) this.#apply(this.#overrides);
      }
    };
  }

  bindings(): Iterable<ShortcutCommand> {
    return this.#items.values();
  }

  keyLabels(binding: string) { return keyLabels(binding, this.#apple); }

  recorded(event: KeyboardEvent): string | null {
    if ((this.#apple ? event.ctrlKey : event.metaKey) || event.getModifierState("AltGraph")) return null;
    const combo = (this.#apple ? event.metaKey : event.ctrlKey) ? "Mod+" : "";
    const binding = combo + (event.altKey ? "Alt+" : "") + (event.shiftKey ? "Shift+" : "") + event.code;
    return recordable(binding) ? binding : null;
  }

  #effective(item: Item, values: Overrides) {
    if (item.fixed) return item.combo;
    if (item.id in values) {
      const binding = values[item.id]!;
      if (binding) {
        for (const row of this.#items.values()) {
          if (row.fixed && (row.combo === binding || row.shiftedCombo === binding)) return "";
        }
      }
      return binding;
    }
    if (item.combo) {
      for (const id in values) {
        if (values[id] !== item.combo) continue;
        const owner = this.#items.get(id);
        if (owner && !owner.fixed) return "";
      }
    }
    return item.combo;
  }

  #apply(values: Overrides) {
    this.#overrides = values;
    for (const item of this.#items.values()) bind(item, this.#effective(item, values), this.#apple);
  }

  // Called under the origin lock. The committed file wins even when it is {}.
  async #snapshot() {
    const dir = this.#dir ?? await navigator.storage.getDirectory();
    let values = await readOverrides(dir);
    if (!this.#dir) {
      const old = readLegacy(this.#items.values());
      if (!values && old.length) {
        const legacy: Overrides = Object.create(null);
        for (const [item, value] of old) {
          if (value !== item.combo && (!value || recordable(value))) legacy[item.id] = value;
        }
        const claimed = new Set<string>();
        for (const id of Object.keys(legacy)) {
          const binding = legacy[id]!;
          if (claimed.has(binding)) legacy[id] = "";
          else if (binding) claimed.add(binding);
        }
        try {
          await writeOverrides(dir, legacy);
        } catch (error) {
          this.#apply(legacy);
          throw error;
        }
        values = legacy;
      }
      this.#dir = dir;
      for (const [item] of old) localStorage.removeItem(LEGACY_PREFIX + item.id);
    }
    return values ?? Object.create(null) as Overrides;
  }

  connect(signal: AbortSignal) {
    const refresh = async (opening = false) => {
      try {
        if (opening && !readLegacy(this.#items.values()).length) {
          const previous = this.#overrides;
          const dir = await navigator.storage.getDirectory();
          const values = await readOverrides(dir);
          // A local edit or peer refresh may have published while the file was open.
          if (signal.aborted || previous !== this.#overrides) return;
          this.#dir = dir;
          if (!values) return;
          this.#apply(values);
        } else {
          await navigator.locks.request(FILE, async () => this.#apply(await this.#snapshot()));
        }
        this.onBindingsChanged?.();
      } catch { /* Keep the last usable bindings if storage is unavailable. */ }
      finally { this.#ready = true; }
    };
    if (typeof BroadcastChannel !== "undefined") {
      const channel = new BroadcastChannel(FILE);
      this.#channel = channel;
      channel.onmessage = () => void refresh();
      signal.addEventListener("abort", () => { this.#channel = undefined; channel.close(); }, {once:true});
    }
    window.addEventListener("pageshow", event => { if (event.persisted) void refresh(); }, {signal});
    void refresh(true);
  }

  get overrides(): Readonly<Overrides> { return this.#overrides; }

  async #edit(edit: (values: Overrides) => Overrides | "saved" | "changed" | "conflict") {
    try {
      return await navigator.locks.request(FILE, async () => {
        const values = await this.#snapshot();
        const result = edit(values);
        if (typeof result === "string") {
          this.#apply(values);
          return result;
        }
        await writeOverrides(this.#dir!, result);
        this.#apply(result);
        this.#channel?.postMessage(null);
        return "saved" as const;
      });
    } catch {
      return "unavailable" as const;
    }
  }

  async change(id: string, expected: string, binding: string) {
    const item = this.#items.get(id);
    if (!item || item.fixed || (binding !== "" && !recordable(binding))) return "invalid";
    return this.#edit(values => {
      const current = this.#effective(item, values);
      if (current !== expected) return "changed";
      if (binding === current) return "saved";
      if (binding) {
        for (const row of this.#items.values()) {
          const claimed = row.fixed ? row.combo : (values[row.id] ?? row.combo);
          if (row !== item && (claimed === binding || row.shiftedCombo === binding)) return "conflict";
        }
      }
      if (binding === item.combo) delete values[id];
      else values[id] = binding;
      return values;
    });
  }

  restoreDefaults(expected: Readonly<Overrides>) {
    return this.#edit(values => {
      const keys = Object.keys(values);
      if (keys.length !== Object.keys(expected).length || keys.some(id => values[id] !== expected[id])) return "changed";
      return keys.length ? Object.create(null) as Overrides : "saved";
    });
  }

  handleKeyDown = (event: KeyboardEvent, dialog?: ShortcutDialog): boolean => {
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
      if (!this.#ready && !spec.fixed) continue;
      if (spec.target && spec.target !== target) continue;
      if (inEditable && !spec.allowInInput && !spec.target) continue;
      if (
        spec.mod === modPressed &&
        (spec.shift === event.shiftKey || spec.fixed === "also-shifted") &&
        spec.alt === event.altKey &&
        spec.code === code &&
        (!dialog || spec.dialogs?.includes(dialog)) && (!spec.available || spec.available(event))
      ) {
        event.preventDefault();
        spec.handler(event, dialog);
        return true;
      }
    }
    return false;
  };
}
