import { createStore } from "./store.ts";

export type ThemePreference = "system" | "light" | "dark";
export const FONT_SIZES = {
  fontSize: { min: 10, max: 22, initial: 14, css: "--rsi-font-size" },
  codeFontSize: { min: 10, max: 16, initial: 11, css: "--rsi-code-font-size" },
  terminalFontSize: { min: 10, max: 20, initial: 13, css: "--rsi-terminal-font-size" },
} as const;
export type FontSizeKey = keyof typeof FONT_SIZES;
const fontKeys = Object.keys(FONT_SIZES) as FontSizeKey[];
const FONT_FAMILIES = {
  textFontFamily: "--rsi-text-font",
  codeFontFamily: "--rsi-code-font",
  terminalFontFamily: "--rsi-terminal-font",
} as const;
export type FontFamilyKey = keyof typeof FONT_FAMILIES;
const familyKeys = Object.keys(FONT_FAMILIES) as FontFamilyKey[];
export const FONT_FAMILY_INPUT_LENGTH = 200;
type ThemeSettings = Partial<Record<FontSizeKey, number> & Record<FontFamilyKey, string>> & { preference?: "light" | "dark" };
const storageKey = "rsi.web.theme";
const genericFamily = /^(?:serif|sans-serif|monospace|cursive|fantasy|system-ui|ui-serif|ui-sans-serif|ui-monospace|ui-rounded|emoji|math|fangsong|-apple-system|blinkmacsystemfont)$/i;

function fontFamilies(value: string): string {
  let list = "";
  for (const part of value.split(",")) {
    const name = part.replace(/["'\\<>\u0000-\u001f\u007f]/gu, "").trim().replace(/\s+/gu, " ");
    if (!name) continue;
    if (list) list += ", ";
    list += genericFamily.test(name) ? name : '"' + name + '"';
  }
  return list;
}

function validSize(key: FontSizeKey, value: unknown): value is number {
  const { min, max } = FONT_SIZES[key];
  return typeof value === "number" && Number.isInteger(value) && value >= min && value <= max;
}

function readSettings(): ThemeSettings {
  const settings: ThemeSettings = {};
  try {
    const raw = localStorage.getItem(storageKey);
    if (!raw) return settings;
    const saved = JSON.parse(raw);
    if (saved.preference === "dark" || saved.preference === "light") settings.preference = saved.preference;
    for (const key of fontKeys) {
      const size = saved[key];
      if (validSize(key, size) && size !== FONT_SIZES[key].initial) settings[key] = size;
    }
    for (const key of familyKeys) {
      const value = saved[key];
      // Quoting and spacing can expand a 200-character edit in storage.
      if (typeof value !== "string" || value.length > 3 * FONT_FAMILY_INPUT_LENGTH) continue;
      const family = fontFamilies(value);
      if (family) settings[key] = family;
    }
  } catch { /* Storage may be unavailable. */ }
  return settings;
}

export const themeStore = createStore(readSettings());

function setOverride<K extends keyof ThemeSettings>(key: K, value: ThemeSettings[K]) {
  const current = themeStore.getSnapshot();
  if (current[key] === value) return;
  const next = { ...current };
  if (value === undefined) delete next[key];
  else next[key] = value;
  try {
    if (Object.keys(next).length) localStorage.setItem(storageKey, JSON.stringify(next));
    else localStorage.removeItem(storageKey);
  } catch { /* The preference still applies to this document. */ }
  themeStore.setState(next);
}

export function setThemePreference(preference: ThemePreference = "system"): void {
  setOverride("preference", preference === "system" ? undefined : preference);
}

export function setFontSize(key: FontSizeKey, size: number): boolean {
  if (!validSize(key, size)) return false;
  setOverride(key, size === FONT_SIZES[key].initial ? undefined : size);
  return true;
}

export function setFontFamily(key: FontFamilyKey, input: string): string {
  const family = fontFamilies(input);
  setOverride(key, family || undefined);
  return family;
}

export function resolveEffectiveTheme(): "light" | "dark" {
  return themeStore.getSnapshot().preference ??
    (typeof window !== "undefined" && window.matchMedia?.("(prefers-color-scheme: dark)").matches ? "dark" : "light");
}

export function bindSystemThemeListener(): () => void {
  if (typeof window === "undefined" || typeof window.matchMedia !== "function") return () => {};
  const media = window.matchMedia("(prefers-color-scheme: dark)");
  const root = document.documentElement;
  let previous: ThemeSettings | undefined;
  const applyColor = () => {
    root.dataset.theme = themeStore.getSnapshot().preference ?? (media.matches ? "dark" : "light");
  };
  const apply = () => {
    const settings = themeStore.getSnapshot();
    if (!previous || settings.preference !== previous.preference) applyColor();
    for (const key of fontKeys) {
      if (settings[key] === previous?.[key]) continue;
      const size = settings[key];
      if (size === undefined) root.style.removeProperty(FONT_SIZES[key].css);
      else root.style.setProperty(FONT_SIZES[key].css, size + "px");
    }
    for (const key of familyKeys) {
      if (settings[key] === previous?.[key]) continue;
      const family = settings[key];
      if (family) {
        const fallback = key === "textFontFamily" ? "--rsi-system-fonts" : "--rsi-mono-fonts";
        root.style.setProperty(FONT_FAMILIES[key], family + ", var(" + fallback + ")");
      }
      else root.style.removeProperty(FONT_FAMILIES[key]);
    }
    previous = settings;
  };
  const systemChanged = () => { if (!themeStore.getSnapshot().preference) applyColor(); };
  media.addEventListener("change", systemChanged);
  const unsubscribe = themeStore.subscribe(apply);
  apply();
  return () => {
    media.removeEventListener("change", systemChanged);
    unsubscribe();
  };
}
