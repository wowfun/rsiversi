import type { ReadableStore } from "./store.ts";

export type ThemePreference = "system" | "light" | "dark";
export const FONT_SIZES = {
  fontSize: { min: 10, max: 22, initial: 14, field: "content_font_size", css: "--rsi-font-size" },
  codeFontSize: { min: 10, max: 16, initial: 11, field: "code_font_size", css: "--rsi-code-font-size" },
  terminalFontSize: { min: 10, max: 20, initial: 13, field: "terminal_font_size", css: "--rsi-terminal-font-size" },
} as const;
export type FontSizeKey = keyof typeof FONT_SIZES;
export const fontSizeRoles = Object.values(FONT_SIZES);
export const FONT_FAMILIES = {
  textFontFamily: {field:"text_font_family", css:"--rsi-text-font"},
  codeFontFamily: {field:"code_font_family", css:"--rsi-code-font"},
  terminalFontFamily: {field:"terminal_font_family", css:"--rsi-terminal-font"},
} as const;
export type FontFamilyKey = keyof typeof FONT_FAMILIES;
const familyKeys = Object.keys(FONT_FAMILIES) as FontFamilyKey[];
export const FONT_FAMILY_INPUT_LENGTH = 200;
export type Appearance = {theme: ThemePreference}
  & Record<(typeof FONT_SIZES)[FontSizeKey]["field"], number>
  & Record<(typeof FONT_FAMILIES)[FontFamilyKey]["field"], string>;
export const defaultAppearance: Appearance = {
  theme:"system", content_font_size:FONT_SIZES.fontSize.initial, code_font_size:FONT_SIZES.codeFontSize.initial,
  terminal_font_size:FONT_SIZES.terminalFontSize.initial, text_font_family:"", code_font_family:"", terminal_font_family:"",
};
const genericFamily = /^(?:serif|sans-serif|monospace|cursive|fantasy|system-ui|ui-serif|ui-sans-serif|ui-monospace|ui-rounded|emoji|math|fangsong|-apple-system|blinkmacsystemfont)$/i;

export function fontFamilies(value: string): string {
  let list = "";
  for (const part of value.split(",")) {
    const name = part.replace(/["'\\<>\u0000-\u001f\u007f]/gu, "").trim().replace(/\s+/gu, " ");
    if (!name) continue;
    if (list) list += ", ";
    list += genericFamily.test(name) ? name : '"' + name + '"';
  }
  return list;
}

export function resolveEffectiveTheme(doc: Document = document): "light" | "dark" {
  const theme = doc.documentElement.dataset.theme;
  if (theme === "dark" || theme === "light") return theme;
  return doc.defaultView?.matchMedia("(prefers-color-scheme: dark)").matches ? "dark" : "light";
}

export function bindSystemThemeListener(doc: Document, preferences: ReadableStore<{appearance: Appearance}>, changed: (colorChanged: boolean) => void) {
  const root = doc.documentElement;
  const media = doc.defaultView!.matchMedia("(prefers-color-scheme: dark)");
  let previous: Appearance | undefined;
  const applyColor = (choice: ThemePreference) => {
    const color = choice === "system" ? (media.matches ? "dark" : "light") : choice;
    if (root.dataset.theme === color) return false;
    root.dataset.theme = color;
    return true;
  };
  const followSystem = () => {
    if (previous?.theme === "system" && applyColor("system")) changed(true);
  };
  const apply = () => {
    const {appearance} = preferences.getSnapshot();
    if (previous === appearance) return;
    const colorChanged = previous?.theme !== appearance.theme && applyColor(appearance.theme);
    let codeChanged = false;
    for (const {field, css, initial} of fontSizeRoles) {
      if (appearance[field] === (previous?.[field] ?? initial)) continue;
      if (field === "code_font_size") codeChanged = true;
      if (appearance[field] === initial) root.style.removeProperty(css);
      else root.style.setProperty(css, appearance[field] + "px");
    }
    for (const key of familyKeys) {
      const {field, css} = FONT_FAMILIES[key];
      if (appearance[field] === (previous?.[field] ?? "")) continue;
      if (field === "code_font_family") codeChanged = true;
      const list = fontFamilies(appearance[field]);
      if (list) {
        const fallback = key === "textFontFamily" ? "--rsi-system-fonts" : "--rsi-mono-fonts";
        root.style.setProperty(css, list + ", var(" + fallback + ")");
      } else root.style.removeProperty(css);
    }
    previous = appearance;
    if (colorChanged || codeChanged) changed(colorChanged);
  };
  media.addEventListener("change", followSystem);
  const unsubscribe = preferences.subscribe(apply);
  apply();
  return () => {
    media.removeEventListener("change", followSystem);
    unsubscribe();
  };
}
