import { createStore } from "./store.ts";

export type ThemePreference = "system" | "light" | "dark";

export interface ThemeSettings {
  preference: ThemePreference;
  fontSize: number;
  codeFontSize: number;
  terminalFontSize: number;
}

const THEME_STORAGE_KEY = "rsi.web.theme";

export const DEFAULT_THEME_SETTINGS: ThemeSettings = {
  preference: "system",
  fontSize: 14,
  codeFontSize: 12,
  terminalFontSize: 13,
};

function loadInitialThemeSettings(): ThemeSettings {
  try {
    if (typeof localStorage === "undefined") return DEFAULT_THEME_SETTINGS;
    const raw = localStorage.getItem(THEME_STORAGE_KEY);
    if (!raw) return DEFAULT_THEME_SETTINGS;
    const parsed = JSON.parse(raw) as Partial<ThemeSettings>;
    const pref =
      parsed.preference === "light" || parsed.preference === "dark" || parsed.preference === "system"
        ? parsed.preference
        : DEFAULT_THEME_SETTINGS.preference;
    return {
      preference: pref,
      fontSize: typeof parsed.fontSize === "number" ? parsed.fontSize : DEFAULT_THEME_SETTINGS.fontSize,
      codeFontSize:
        typeof parsed.codeFontSize === "number"
          ? parsed.codeFontSize
          : DEFAULT_THEME_SETTINGS.codeFontSize,
      terminalFontSize:
        typeof parsed.terminalFontSize === "number"
          ? parsed.terminalFontSize
          : DEFAULT_THEME_SETTINGS.terminalFontSize,
    };
  } catch {
    return DEFAULT_THEME_SETTINGS;
  }
}

function persistThemeSettings(settings: ThemeSettings): void {
  try {
    if (typeof localStorage !== "undefined") {
      localStorage.setItem(THEME_STORAGE_KEY, JSON.stringify(settings));
    }
  } catch {
    // Ignore restricted storage contexts.
  }
}

export const themeStore = createStore<ThemeSettings>(loadInitialThemeSettings());

export function setThemePreference(preference: ThemePreference): void {
  themeStore.setState(prev => {
    const next = { ...prev, preference };
    persistThemeSettings(next);
    return next;
  });
}

export function resolveEffectiveTheme(pref: ThemePreference): "light" | "dark" {
  if (pref === "light" || pref === "dark") return pref;
  if (typeof window !== "undefined" && typeof window.matchMedia === "function") {
    return window.matchMedia("(prefers-color-scheme: dark)").matches ? "dark" : "light";
  }
  return "dark";
}

export function applyThemeToDocument(settings: ThemeSettings = themeStore.getSnapshot()): void {
  if (typeof document === "undefined") return;
  const effective = resolveEffectiveTheme(settings.preference);
  const root = document.documentElement;
  root.dataset.theme = effective;
  root.style.setProperty("--rsi-font-size", `${Math.min(24, Math.max(11, settings.fontSize))}px`);
  root.style.setProperty("--rsi-code-font-size", `${Math.min(22, Math.max(10, settings.codeFontSize))}px`);
  root.style.setProperty(
    "--rsi-terminal-font-size",
    `${Math.min(22, Math.max(10, settings.terminalFontSize))}px`,
  );
}

export function bindSystemThemeListener(): () => void {
  if (typeof window === "undefined" || typeof window.matchMedia !== "function") {
    return () => {};
  }
  const media = window.matchMedia("(prefers-color-scheme: dark)");
  const onChange = () => {
    if (themeStore.getSnapshot().preference === "system") {
      applyThemeToDocument();
    }
  };
  media.addEventListener("change", onChange);
  const unsub = themeStore.subscribe(() => {
    const snap = themeStore.getSnapshot();
    persistThemeSettings(snap);
    applyThemeToDocument(snap);
  });
  applyThemeToDocument();
  return () => {
    media.removeEventListener("change", onChange);
    unsub();
  };
}
