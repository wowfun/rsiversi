export type ShortcutDialog = "settings" | "shortcuts";
export type ShortcutPlatform = "macos" | "windows" | "linux";
export type ShortcutRuntime = "desktop" | "web";
export type ShortcutProfile = `${ShortcutRuntime}:${ShortcutPlatform}`;
export type ShortcutGroup = "application" | "input" | "menus" | "approval";
export type ShortcutIssue = "reserved" | "unsupported-browser" | "modifier-required" | "unsupported-key";
export type ShortcutChangeResult =
  | "saved"
  | "changed"
  | ShortcutCommand[] // Conflicting owners from the snapshot read under the edit lock.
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
const RESERVED_PRIMARY_KEYS = new Set(["KeyA", "KeyC", "KeyV", "KeyX", "KeyZ", "KeyY", "KeyQ", "KeyH"]);

interface ParsedBinding {
  binding: string;
  ctrl: boolean;
  alt: boolean;
  shift: boolean;
  meta: boolean;
  code: string;
  secondCode?: string;
}

function physical(code:string) {
  return SUPPORTED_CODE.test(code) || Object.hasOwn(KEY_NAMES, code);
}

function parseBindingString(binding: string, platform: ShortcutPlatform): ParsedBinding | null {
  if (!binding) return null;
  const parts = binding.split("+");
  let code = parts.pop();
  if (!code || !physical(code)) return null;
  let secondCode:string | undefined;
  if (parts.length && physical(parts.at(-1)!)) {
    secondCode = parts.pop()!;
    if (code === secondCode) return null;
    if (secondCode < code) [code,secondCode] = [secondCode,code];
  }
  let ctrl = false;
  let alt = false;
  let shift = false;
  let meta = false;
  for (const part of parts) {
    if (part === "Mod") {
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
  return { binding, ctrl, alt, shift, meta, code, secondCode };
}

function recordable(binding:string): boolean {
  const parts = /^(Mod\+)?(Control\+)?(Alt\+)?(Shift\+)?(Meta\+)?([A-Za-z][A-Za-z0-9]{0,31})(?:\+([A-Za-z][A-Za-z0-9]{0,31}))?$/.exec(binding);
  if (!parts) return false;
  const code = parts[6]!, second = parts[7];
  if (!assignable(code) || (second && (!assignable(second) || code >= second))) return false;
  return Boolean(parts[1] || parts[2] || parts[3] || parts[5] || /^F\d+$/.test(code));
}

function assignable(code:string) {
  return code !== "Tab" && code !== "Escape" && physical(code);
}

export function isWebBindingAllowed(binding: string, platform: ShortcutPlatform): boolean {
  const parsed = parseBindingString(binding, platform);
  if (!parsed) return false;
  return allowedOnWeb(parsed, platform, countModifiers(parsed));
}

function countModifiers(keys: ParsedBinding) {
  return Number(keys.ctrl) + Number(keys.alt) + Number(keys.shift) + Number(keys.meta);
}

function allowedOnWeb(parsed: ParsedBinding, platform: ShortcutPlatform, modifierCount: number): boolean {
  if (parsed.secondCode) return false;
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
  return issueFor(parsed, runtime, platform);
}

function issueFor(parsed: ParsedBinding | null, runtime: ShortcutRuntime, platform: ShortcutPlatform): ShortcutIssue | null {
  if (!parsed) return "unsupported-key";
  if (parsed.secondCode) {
    if (runtime === "web") return "unsupported-browser";
    const issue = issueFor({...parsed,code:parsed.secondCode,secondCode:undefined},runtime,platform);
    if (issue) return issue;
  }
  if (runtime === "desktop" && (platform === "windows" || platform === "macos")) return null;
  const modifierCount = countModifiers(parsed);
  const onlyShift = modifierCount === 1 && parsed.shift;
  if (modifierCount === 0 || onlyShift) return "modifier-required";
  const allowed = runtime === "web" && allowedOnWeb(parsed, platform, modifierCount);
  if (allowed && platform !== "linux") return null;
  const primary = platform === "macos" ? parsed.meta : parsed.ctrl;
  if (RESERVED_SINGLE_KEYS.has(parsed.code)
    || (parsed.code === "Enter" && !parsed.alt)
    || (primary && modifierCount === 1 && RESERVED_PRIMARY_KEYS.has(parsed.code))
    || (platform !== "macos" && (parsed.meta || (parsed.alt && (parsed.code === "F4" || parsed.code === "F2"))))
    || (platform === "macos" && parsed.ctrl && parsed.meta)
    || (platform === "macos" && parsed.alt && !primary)) {
    return "reserved";
  }
  if (runtime === "web" && !allowed) return "unsupported-browser";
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
  binding: string;
  keys: ParsedBinding | null;
};

const GUEST_COMMANDS = new Set(["find.open","sidebar.left.toggle","sidebar.right.toggle","pane.split","pane.fullscreen.toggle","escape.focus"]);

function guestCommand(item:Item): item is Item & {keys:ParsedBinding; handler:NonNullable<Item["handler"]>} {
  return GUEST_COMMANDS.has(item.id) && item.group === "application" && !item.target && Boolean(item.handler && item.keys);
}

export type ShortcutCommand = Readonly<
  Pick<Item, "id" | "label" | "alias" | "combo" | "binding" | "keys" | "fixed" | "fixedKeys" | "group" | "order">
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
  const json = JSON.stringify(values);
  if (json === "{}") return dir.removeEntry(FILE);
  const body = new Blob([json]);
  if (body.size > MAX_FILE_BYTES) throw Error("Shortcut file too large");
  const file = await dir.getFileHandle(FILE, { create: true });
  const writer = await file.createWritable();
  await writer.write(body);
  await writer.close();
}

function keyLabelsFor(parsed: ParsedBinding | null, platform: ShortcutPlatform): string[] {
  if (!parsed) return [];
  const symbols = platform === "macos"
    ? { ctrl: "⌃", alt: "⌥", shift: "⇧", meta: "⌘" }
    : { ctrl: "Ctrl", alt: "Alt", shift: "Shift", meta: "Meta" };
  const keys: string[] = [];
  if (parsed.ctrl) keys.push(symbols.ctrl);
  if (parsed.alt) keys.push(symbols.alt);
  if (parsed.shift) keys.push(symbols.shift);
  if (parsed.meta) keys.push(symbols.meta);
  keys.push(KEY_NAMES[parsed.code] ?? parsed.code.replace(/^(?:Key|Digit)/, ""));
  if (parsed.secondCode) keys.push(KEY_NAMES[parsed.secondCode] ?? parsed.secondCode.replace(/^(?:Key|Digit)/,""));
  return keys;
}

function ariaShortcutFor(parsed: ParsedBinding): string {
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

function overlaps(item: Item, keys: ParsedBinding | null, other: ParsedBinding) {
  if (!keys || keys.ctrl !== other.ctrl || keys.meta !== other.meta || keys.alt !== other.alt
      || (keys.shift !== other.shift && item.fixed !== "also-shifted")) return false;
  if (keys.secondCode && other.secondCode) return keys.code === other.code && keys.secondCode === other.secondCode;
  return keys.code === other.code || keys.secondCode === other.code || keys.code === other.secondCode;
}

function bind(item: Item, keys: ParsedBinding | null, platform: ShortcutPlatform) {
  if (keys === item.keys) return;
  item.keys = keys;
  item.binding = keys?.binding ?? "";
  const button = item.button;
  if (!button) return;
  if (keys && !keys.secondCode) button.setAttribute("aria-keyshortcuts", ariaShortcutFor(keys));
  else button.removeAttribute("aria-keyshortcuts");
  showButtonHint(item, button, platform);
}

function showButtonHint(item: Item, button: HTMLButtonElement, platform: ShortcutPlatform) {
  const hint = button.querySelector("kbd");
  const labels = keyLabelsFor(item.keys, platform);
  if (platform === "windows" && item.keys?.secondCode) labels.push(labels.splice(-2).join(" "));
  const label = labels.join(platform === "windows" ? " + " : " ");
  if (hint) hint.textContent = label;
  else {
    const name = item.label();
    button.title = label ? name + " (" + label + ")" : name;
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
  #held?: {code:string; target:EventTarget|null};
  releaseKey = (event?:KeyboardEvent) => {
    if (this.#held && (!event || event.code === this.#held.code || /^(Alt|Shift|Control|Meta)/.test(event.code))) this.#held = undefined;
  };
  onBindingsChanged?: () => void;
  #guests?: Set<(bindings: string[]) => void>;
  #recording = false;

  get recording() { return this.#recording; }

  setRecording(active:boolean) {
    if (active === this.#recording) return;
    this.#recording = active;
    this.#publishGuests();
  }

  guestBindings(): string[] {
    const names: string[] = [];
    for (const item of this.#items.values()) {
      if (!guestCommand(item)) continue;
      names.push(item.binding);
    }
    return names;
  }

  watchGuestBindings(listener: (bindings: string[]) => void) {
    (this.#guests ??= new Set()).add(listener);
    return () => this.#guests?.delete(listener);
  }

  guestShortcut(binding: string): boolean {
    if (this.#recording) return false;
    for (const item of this.#items.values()) {
      if (!guestCommand(item) || binding !== item.binding) continue;
      const {code,ctrl,alt,meta,shift} = item.keys;
      const event = new KeyboardEvent("keydown", {code, ctrlKey:ctrl, altKey:alt, metaKey:meta,
        shiftKey:shift});
      if (item.available && !item.available(event)) return false;
      item.handler(event);
      return true;
    }
    return false;
  }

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
      keys: null,
    };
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

  localizeButtons() {
    for (const item of this.#items.values()) {
      if (item.button) showButtonHint(item, item.button, this.#platform);
    }
  }

  bindings(): Iterable<ShortcutCommand> {
    return this.#items.values();
  }

  keyLabels(row: ShortcutCommand): string[] { return keyLabelsFor(row.keys, this.#platform); }

  recorded(event: KeyboardEvent, held?:string): string | null {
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
    if (held && held !== code) parts.push(...(held < code ? [held,code] : [code,held]));
    else parts.push(code);
    return parts.join("+");
  }

  // A peer may have changed this file before the edit acquired the lock.
  #claim(item: Item, values: Overrides) {
    const binding = item.fixed ? item.combo : values[item.id] ?? item.combo;
    return binding === item.binding ? item.keys : parseBindingString(binding, this.#platform);
  }

  #effective(item: Item, values: Overrides, keys = this.#claim(item, values)) {
    if (!keys || item.fixed) return keys;
    if (keys.secondCode && this.#runtime === "web") return null;
    if (item.id in values) {
      for (const row of this.#items.values()) {
        if (row.fixed && overlaps(row, this.#claim(row, values), keys)) return null;
      }
    } else {
      for (const id in values) {
        const owner = this.#items.get(id);
        if (owner && !owner.fixed && overlaps(owner, this.#claim(owner, values), keys)) return null;
      }
    }
    return keys;
  }

  #apply(values: Overrides) {
    this.#held = undefined;
    this.#overrides = values;
    this.#ready = true;
    for (const item of this.#items.values()) bind(item, this.#effective(item, values), this.#platform);
    this.#publishGuests();
  }

  #publishGuests() {
    if (this.#guests?.size) {
      const bindings = this.guestBindings();
      for (const listener of this.#guests) listener(bindings);
    }
  }

  async #snapshot() {
    return readOverrides(this.#dir ??= await navigator.storage.getDirectory());
  }

  connect(signal: AbortSignal) {
    let pending: Promise<Overrides | undefined> | undefined;
    const refresh = async (opening = false) => {
      const previous = this.#overrides;
      const read = this.#snapshot();
      pending = read;
      try {
        const values = await read;
        // A newer refresh or a completed edit takes precedence over this read.
        if (signal.aborted || pending !== read || previous !== this.#overrides) return;
        if (opening && !values) return;
        this.#apply(values ?? Object.create(null));
        this.onBindingsChanged?.();
      } catch { /* Keep the last usable bindings if storage is unavailable. */ }
      finally {
        if (pending === read) {
          pending = undefined;
          this.#ready = true;
        }
      }
    };
    if (typeof BroadcastChannel !== "undefined") {
      const channel = new BroadcastChannel(FILE);
      this.#channel = channel;
      channel.onmessage = () => void refresh();
      signal.addEventListener("abort", () => { this.#channel = undefined; channel.close(); }, { once: true });
    }
    window.addEventListener("message", event => {
      const data = event.data;
      if (event.origin !== "null" || !Array.isArray(data) || data[0] !== "rsi.ui.chord" || data.length !== 6) return;
      const frame = document.activeElement;
      if (!(frame instanceof HTMLIFrameElement) || frame.contentWindow !== event.source ||
          !frame.matches('iframe[sandbox][src="/preview-local.html"], iframe[sandbox][src^="/plugin-sandbox.html#"]') ||
          document.querySelector("dialog[open], :popover-open")) return;
      const [,code,ctrlKey,altKey,shiftKey,metaKey] = data;
      if (typeof code !== "string" || code.length > 32 || !physical(code) ||
          typeof ctrlKey !== "boolean" || typeof altKey !== "boolean" || typeof shiftKey !== "boolean" || typeof metaKey !== "boolean") return;
      const binding = this.recorded(new KeyboardEvent("keydown",{code,ctrlKey,altKey,shiftKey,metaKey}));
      if (binding) this.guestShortcut(binding);
    }, {signal});
    window.addEventListener("pageshow", event => { if (event.persisted) void refresh(); }, { signal });
    const open = () => {
      if (!signal.aborted && !pending && !this.#ready) void refresh(true);
    };
    if (this.#runtime === "desktop") open();
    else if (typeof window.requestIdleCallback === "function") window.requestIdleCallback(open, {timeout:250});
    else window.requestAnimationFrame(open);
  }

  get overrides(): Readonly<Overrides> { return this.#overrides; }

  get hasPendingChord(): boolean { return this.#held !== undefined; }

  async #edit(edit: (values: Overrides) => Overrides | ShortcutChangeResult): Promise<ShortcutChangeResult> {
    try {
      return await navigator.locks.request(FILE, async () => {
        const values: Overrides = await this.#snapshot() ?? Object.create(null);
        const result = edit(values);
        if (typeof result === "string" || Array.isArray(result)) {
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
    const keys = parseBindingString(binding, this.#platform);
    if (binding) {
      const issue = issueFor(keys, this.#runtime, this.#platform);
      if (issue) return issue;
      if (!recordable(binding)) return "invalid";
    }
    return this.#edit(values => {
      const current = this.#effective(item, values)?.binding ?? "";
      if (current !== expected) return "changed";
      if (binding === current) return "saved";
      if (keys) {
        let conflicts: ShortcutCommand[] | undefined;
        for (const row of this.#items.values()) {
          if (row === item) continue;
          const claim = this.#claim(row, values);
          if (overlaps(row, claim, keys) && this.#effective(row, values, claim)) (conflicts ??= []).push(row);
        }
        if (conflicts) return conflicts;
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

    const held = this.#held;
    this.#held = undefined;
    for (const spec of this.#items.values()) {
      const keys = spec.keys;
      if (!spec.handler || !keys || (keys.code !== code && keys.secondCode !== code)) continue;
      if (!this.#ready && !spec.fixed) continue;
      if (spec.target && spec.target !== target) continue;
      if (inEditable && !spec.allowInInput && !spec.target) continue;
      if (
        keys.ctrl === event.ctrlKey &&
        keys.meta === event.metaKey &&
        (keys.shift === event.shiftKey || spec.fixed === "also-shifted") &&
        keys.alt === event.altKey &&
        (!dialog || spec.dialogs?.includes(dialog)) && (!spec.available || spec.available(event))
      ) {
        if (keys.secondCode) {
          const other = keys.code === code ? keys.secondCode : keys.code;
          if (held?.code !== other || held.target !== target) {
            this.#held = {code, target};
            continue;
          }
        }
        event.preventDefault();
        this.#held = undefined;
        spec.handler(event, dialog);
        return true;
      }
    }
    if (!this.#held) return false;
    event.preventDefault();
    return true;
  };
}
