export type ShortcutDialog = "settings" | "shortcuts";
export type ShortcutPlatform = "macos" | "windows" | "linux";
export type ShortcutRuntime = "desktop" | "web";
export type ShortcutProfile = `${ShortcutRuntime}:${ShortcutPlatform}`;
export type ShortcutGroup = "application" | "input" | "menus" | "approval";
export type ShortcutIssue = "reserved" | "unsupported-browser" | "modifier-required" | "unsupported-key";
export type ShortcutChangeResult =
  | "saved"
  | "changed"
  | "conflict"
  | "unavailable"
  | "invalid"
  | ShortcutIssue;

export interface ShortcutSpec {
  id: string;
  label: () => string;
  alias?: () => string;
  combo?: string;
  defaults?: Readonly<Partial<Record<ShortcutProfile, string>>>;
  group?: ShortcutGroup;
  order?: number;
  fixed?: "exact" | "also-shifted";
  fixedKeys?: readonly string[];
  allowInInput?: boolean;
  available?: (event: KeyboardEvent) => boolean;
  dialogs?: readonly ShortcutDialog[];
  target?: EventTarget;
  button?: HTMLButtonElement;
  handler?: (event: KeyboardEvent, dialog?: ShortcutDialog) => void;
}

const FILE = "rsi-shortcuts.json";
const LEGACY_PREFIX = "rsi.shortcut.";
const MAX_FILE_BYTES = 65536;
const KEY_NAMES: Record<string, string> = {
  Slash: "/", Backslash: "\\", Backquote: "`", Minus: "-", Equal: "=", BracketLeft: "[", BracketRight: "]",
  Comma: ",", Period: ".", Semicolon: ";", Quote: "'", Enter: "Enter", Escape: "Esc", Space: "Space",
  Tab: "Tab", Backspace: "Backspace", Delete: "Delete", ArrowUp: "↑", ArrowDown: "↓", ArrowLeft: "←", ArrowRight: "→",
};
const SUPPORTED_CODE = /^(?:Key[A-Z]|Digit[0-9]|F(?:[1-9]|1\d|2[0-4]))$/;
const RESERVED_SINGLE_KEYS = new Set([
  "Escape", "Tab", "Space", "Backspace", "Delete", "ArrowUp", "ArrowDown", "ArrowLeft", "ArrowRight",
]);
const RESERVED_PRIMARY_KEYS = new Set(["KeyC", "KeyV", "KeyX", "KeyZ", "KeyY", "KeyQ", "KeyH"]);

interface ParsedBinding {
  mod: boolean;
  ctrl: boolean;
  alt: boolean;
  shift: boolean;
  meta: boolean;
  code: string;
}

function parseBindingString(binding: string, platform: ShortcutPlatform): ParsedBinding | null {
  if (!binding) return null;
  const parts = binding.split("+");
  const code = parts.pop();
  if (!code || (!SUPPORTED_CODE.test(code) && !Object.hasOwn(KEY_NAMES, code))) return null;
  let mod = false;
  let ctrl = false;
  let alt = false;
  let shift = false;
  let meta = false;
  for (const part of parts) {
    if (part === "Mod") {
      mod = true;
      if (platform === "macos") meta = true;
      else ctrl = true;
    } else if (part === "Control" || part === "Ctrl") {
      ctrl = true;
    } else if (part === "Alt") {
      alt = true;
    } else if (part === "Shift") {
      shift = true;
    } else if (part === "Meta") {
      meta = true;
    } else {
      return null;
    }
  }
  return { mod, ctrl, alt, shift, meta, code };
}

function recordable(binding: string): boolean {
  const parts = /^(Mod\+)?(Control\+)?(Alt\+)?(Shift\+)?(Meta\+)?([A-Za-z][A-Za-z0-9]{0,31})$/.exec(binding);
  if (!parts) return false;
  const code = parts[6]!;
  if (/^(?:Tab|Escape|Unidentified|(?:Alt|Shift|Control|Meta)(?:Left|Right))$/.test(code)) return false;
  if (!SUPPORTED_CODE.test(code) && !Object.hasOwn(KEY_NAMES, code)) return false;
  return Boolean(parts[1] || parts[2] || parts[3] || parts[5] || /^F(?:[1-9]|1\d|2[0-4])$/.test(code));
}

export function isWebBindingAllowed(binding: string, platform: ShortcutPlatform): boolean {
  const parsed = parseBindingString(binding, platform);
  if (!parsed) return false;
  const modifierCount = Number(parsed.ctrl) + Number(parsed.alt) + Number(parsed.shift) + Number(parsed.meta);
  const primary = platform === "macos" ? parsed.meta : parsed.ctrl;
  if (platform === "windows" || platform === "macos") {
    if (modifierCount >= 3) return true;
    if (modifierCount === 1
      && (((parsed.code === "Comma" || parsed.code === "Backslash") && primary)
        || (parsed.code === "Backquote" && parsed.ctrl))) {
      return true;
    }
    if (modifierCount === 2 && primary && (parsed.alt || parsed.shift)) return true;
  }
  if (modifierCount === 1 && primary && parsed.code === "Slash") return true;
  if (modifierCount === 2 && primary && parsed.shift && (parsed.code === "Comma" || parsed.code === "Period")) {
    return true;
  }
  return false;
}

export function bindingIssue(binding: string, runtime: ShortcutRuntime, platform: ShortcutPlatform): ShortcutIssue | null {
  const parsed = parseBindingString(binding, platform);
  if (!parsed) return "unsupported-key";
  if (runtime === "desktop" && (platform === "windows" || platform === "macos")) return null;
  const modifierCount = Number(parsed.ctrl) + Number(parsed.alt) + Number(parsed.shift) + Number(parsed.meta);
  const onlyShift = modifierCount === 1 && parsed.shift;
  if (modifierCount === 0 || onlyShift) return "modifier-required";
  if ((platform === "windows" || platform === "macos") && modifierCount >= 3) return null;
  if (runtime === "web" && (platform === "windows" || platform === "macos") && isWebBindingAllowed(binding, platform)) {
    return null;
  }
  const primary = platform === "macos" ? parsed.meta : parsed.ctrl;
  if (RESERVED_SINGLE_KEYS.has(parsed.code)
    || (parsed.code === "Enter" && !parsed.alt)
    || (primary && modifierCount === 1 && RESERVED_PRIMARY_KEYS.has(parsed.code))
    || (primary && modifierCount === 1 && parsed.code === "KeyA")
    || (platform !== "macos" && (parsed.meta || (parsed.alt && (parsed.code === "F4" || parsed.code === "F2"))))
    || (platform === "macos" && parsed.ctrl && parsed.meta)
    || (platform === "macos" && parsed.alt && !primary)) {
    return "reserved";
  }
  if (runtime === "web" && !isWebBindingAllowed(binding, platform)) return "unsupported-browser";
  return null;
}

export function detectPlatform(): ShortcutPlatform {
  if (typeof navigator === "undefined") return "linux";
  const source = `${navigator.platform ?? ""} ${navigator.userAgent ?? ""}`;
  if (/Mac|iPhone|iPad|iPod/i.test(source)) return "macos";
  if (/Win/i.test(source)) return "windows";
  return "linux";
}

type Item = ShortcutSpec & {
  combo: string;
  group: ShortcutGroup;
  shiftedCombo?: string;
  binding: string;
  code: string | null;
  mod: boolean;
  ctrl: boolean;
  alt: boolean;
  shift: boolean;
  meta: boolean;
};

export type ShortcutCommand = Readonly<
  Pick<Item, "id" | "label" | "alias" | "combo" | "binding" | "fixed" | "fixedKeys" | "group" | "order">
>;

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
  const file = await dir.getFileHandle(FILE, { create: true });
  const writer = await file.createWritable();
  await writer.write(body);
  await writer.close();
}

function readLegacy(items: Iterable<Item>): [Item, string][] {
  const entries: [Item, string][] = [];
  try {
    if (typeof localStorage === "undefined" || !localStorage.length) return entries;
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

export function keyLabelsFor(binding: string, platform: ShortcutPlatform): string[] {
  if (!binding) return [];
  const parsed = parseBindingString(binding, platform);
  if (!parsed) {
    const apple = platform === "macos";
    return binding.split("+").map(key =>
      key === "Mod" ? (apple ? "⌘" : "Ctrl") : KEY_NAMES[key] ?? key.replace(/^(?:Key|Digit)/, ""),
    );
  }
  const symbols = platform === "macos"
    ? { ctrl: "⌃", alt: "⌥", shift: "⇧", meta: "⌘" }
    : { ctrl: "Ctrl", alt: "Alt", shift: "Shift", meta: "Meta" };
  const keys: string[] = [];
  if (parsed.ctrl) keys.push(symbols.ctrl);
  if (parsed.alt) keys.push(symbols.alt);
  if (parsed.shift) keys.push(symbols.shift);
  if (parsed.meta) keys.push(symbols.meta);
  keys.push(KEY_NAMES[parsed.code] ?? parsed.code.replace(/^(?:Key|Digit)/, ""));
  return keys;
}

function ariaShortcutFor(binding: string, platform: ShortcutPlatform): string | null {
  const parsed = parseBindingString(binding, platform);
  if (!parsed) return null;
  const parts: string[] = [];
  if (parsed.ctrl) parts.push("Control");
  if (parsed.alt) parts.push("Alt");
  if (parsed.shift) parts.push("Shift");
  if (parsed.meta) parts.push("Meta");
  const key = parsed.code === "Space" ? "Space" : parsed.code === "Escape" ? "Escape"
    : parsed.code.startsWith("Arrow") ? parsed.code
    : (KEY_NAMES[parsed.code] ?? parsed.code.replace(/^(?:Key|Digit)/, ""));
  parts.push(key);
  return parts.join("+");
}

function bind(item: Item, binding: string, platform: ShortcutPlatform) {
  if (binding === item.binding) return;
  item.binding = binding;
  const parsed = parseBindingString(binding, platform);
  item.code = parsed?.code ?? null;
  item.mod = parsed?.mod ?? false;
  item.ctrl = parsed?.ctrl ?? false;
  item.alt = parsed?.alt ?? false;
  item.shift = parsed?.shift ?? false;
  item.meta = parsed?.meta ?? false;
  if (item.button) {
    const hint = item.button.querySelector("kbd");
    if (binding) {
      const keys = keyLabelsFor(binding, platform);
      const label = keys.join(platform === "windows" ? " + " : " ");
      if (hint) hint.textContent = label;
      else item.button.title = label;
      const aria = ariaShortcutFor(binding, platform);
      if (aria) item.button.setAttribute("aria-keyshortcuts", aria);
      else item.button.removeAttribute("aria-keyshortcuts");
    } else {
      if (hint) hint.textContent = "";
      else item.button.removeAttribute("title");
      item.button.removeAttribute("aria-keyshortcuts");
    }
  }
}

export class ShortcutRegistry {
  readonly #items = new Map<string, Item>();
  readonly #platform: ShortcutPlatform;
  readonly #runtime: ShortcutRuntime;
  #dir?: FileSystemDirectoryHandle;
  #channel?: BroadcastChannel;
  #overrides: Overrides = Object.create(null);
  #ready = false;
  onBindingsChanged?: () => void;

  constructor(options?: { runtime?: ShortcutRuntime; platform?: ShortcutPlatform }) {
    this.#runtime = options?.runtime ?? "web";
    this.#platform = options?.platform ?? detectPlatform();
  }

  get platform(): ShortcutPlatform { return this.#platform; }
  get runtime(): ShortcutRuntime { return this.#runtime; }
  get profile(): ShortcutProfile { return `${this.#runtime}:${this.#platform}`; }
  get usesPlusSeparator(): boolean { return this.#platform === "windows"; }

  register(spec: ShortcutSpec): () => void {
    const combo = spec.defaults ? (spec.defaults[this.profile] ?? "") : (spec.combo ?? "");
    const item: Item = {
      ...spec,
      combo,
      group: spec.group ?? "application",
      binding: "",
      code: null,
      mod: false,
      ctrl: false,
      alt: false,
      shift: false,
      meta: false,
    };
    if (spec.fixed === "also-shifted" && combo) item.shiftedCombo = combo.replace(/[^+]+$/, "Shift+$&");
    this.#items.set(spec.id, item);
    if (spec.id in this.#overrides || (spec.fixed && this.#ready)) this.#apply(this.#overrides);
    else bind(item, this.#effective(item, this.#overrides), this.#platform);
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

  keyLabels(binding: string): string[] { return keyLabelsFor(binding, this.#platform); }

  recorded(event: KeyboardEvent): string | null {
    if (event.getModifierState("AltGraph")) return null;
    const code = event.code;
    if (!code || /^(?:Alt|Shift|Control|Meta)(?:Left|Right)$/.test(code)) return null;
    const apple = this.#platform === "macos";
    const parts: string[] = [];
    if (apple ? event.metaKey : event.ctrlKey) parts.push("Mod");
    if (apple && event.ctrlKey) parts.push("Control");
    if (event.altKey) parts.push("Alt");
    if (event.shiftKey) parts.push("Shift");
    if (!apple && event.metaKey) parts.push("Meta");
    parts.push(code);
    return parts.join("+");
  }

  issueFor(binding: string): ShortcutIssue | null {
    return bindingIssue(binding, this.#runtime, this.#platform);
  }

  conflictsFor(id: string, binding: string): ShortcutCommand[] {
    if (!binding) return [];
    const target = parseBindingString(binding, this.#platform);
    if (!target) return [];
    const matches: ShortcutCommand[] = [];
    for (const row of this.#items.values()) {
      if (row.id === id) continue;
      const claimed = row.fixed ? row.combo : (this.#overrides[row.id] ?? row.combo);
      const claimedParsed = claimed ? parseBindingString(claimed, this.#platform) : null;
      const shiftedParsed = row.shiftedCombo ? parseBindingString(row.shiftedCombo, this.#platform) : null;
      const eq = (other: ParsedBinding | null) => other !== null
        && other.code === target.code && other.ctrl === target.ctrl
        && other.alt === target.alt && other.shift === target.shift && other.meta === target.meta;
      if (eq(claimedParsed) || eq(shiftedParsed)) matches.push(row);
    }
    return matches;
  }

  #effective(item: Item, values: Overrides): string {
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
    for (const item of this.#items.values()) bind(item, this.#effective(item, values), this.#platform);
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
      signal.addEventListener("abort", () => { this.#channel = undefined; channel.close(); }, { once: true });
    }
    window.addEventListener("pageshow", event => { if (event.persisted) void refresh(); }, { signal });
    void refresh(true);
  }

  get overrides(): Readonly<Overrides> { return this.#overrides; }

  async #edit(edit: (values: Overrides) => Overrides | ShortcutChangeResult): Promise<ShortcutChangeResult> {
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

  async change(id: string, expected: string, binding: string): Promise<ShortcutChangeResult> {
    const item = this.#items.get(id);
    if (!item || item.fixed) return "invalid";
    if (binding !== "") {
      const issue = this.issueFor(binding);
      if (issue) return issue;
      if (!recordable(binding)) return "invalid";
    }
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

  restoreDefaults(expected: Readonly<Overrides>): Promise<ShortcutChangeResult> {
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
    const code = event.code || (/^[a-z]$/i.test(event.key) ? "Key" + event.key.toUpperCase()
      : event.key === "/" ? "Slash" : event.key);

    for (const spec of this.#items.values()) {
      if (!spec.handler || !spec.code) continue;
      if (!this.#ready && !spec.fixed) continue;
      if (spec.target && spec.target !== target) continue;
      if (inEditable && !spec.allowInInput && !spec.target) continue;
      if (
        spec.ctrl === event.ctrlKey &&
        spec.meta === event.metaKey &&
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
