import { createStore } from "./store.ts";

export type ThemePreference = "system" | "light" | "dark";

export interface ThemeSettings {
  preference: ThemePreference;
  fontSize: number;
  codeFontSize: number;
  terminalFontSize: number;
}

export const DEFAULT_THEME_SETTINGS: ThemeSettings = {
  preference: "system",
  fontSize: 14,
  codeFontSize: 12,
  terminalFontSize: 13,
};

export const themeStore = createStore<ThemeSettings>(DEFAULT_THEME_SETTINGS);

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
  const unsub = themeStore.subscribe(() => applyThemeToDocument());
  applyThemeToDocument();
  return () => {
    media.removeEventListener("change", onChange);
    unsub();
  };
}
