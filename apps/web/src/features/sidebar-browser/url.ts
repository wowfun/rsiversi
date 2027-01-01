/** Address parsing and platform policy for the right-dock HTTP(S) Browser. */

import type { BrowserTarget } from "../../kernel/dockkit.ts";

export const MAX_BROWSER_URL_LENGTH = 16 * 1024;
export const WEB_BROWSER_ENABLED_STORAGE_KEY = "rsi.web.sidebarBrowserEnabled";

export type BrowserAddressFailure =
  | "empty"
  | "invalid"
  | "too-long"
  | "protocol"
  | "credentials"
  | "application-origin";

export type BrowserAddressResult =
  | { readonly ok: true; readonly target: BrowserTarget }
  | { readonly ok: false; readonly reason: BrowserAddressFailure };

/** Platform defaults for `browser.new`: Desktop Mod+T, Win/macOS Web Mod+Alt+T, Linux Web unbound. */
export const SIDEBAR_BROWSER_SHORTCUT_DEFAULTS = {
  "desktop:macos": "Mod+KeyT",
  "desktop:windows": "Mod+KeyT",
  "desktop:linux": "Mod+KeyT",
  "web:macos": "Mod+Alt+KeyT",
  "web:windows": "Mod+Alt+KeyT",
  "web:linux": "",
} as const;

function deniedAddress(url: URL, applicationOrigin?: string): boolean {
  const host = url.hostname.replace(/\.+$/u,"");
  const app = applicationOrigin && URL.parse(applicationOrigin);
  const port = (value: URL) => value.port || (value.protocol === "https:" ? "443" : "80");
  const local = host === "localhost" || host.endsWith(".localhost") ||
    /^127\.\d+\.\d+\.\d+$/u.test(host) || host === "[::1]" || /^\[::ffff:7f[0-9a-f]{2}:/u.test(host);
  if (app && port(url) === port(app) && (local || host === app.hostname.replace(/\.+$/u,""))) return true;
  if (local) {
    // Only the three explicit loopback spellings on a distinct fixture port.
    return !app || !url.port || !["127.0.0.1","[::1]","localhost"].includes(url.hostname);
  }
  return host === "0.0.0.0" || host === "[::]" || host === "[::ffff:0:0]" ||
    /^169\.254\.\d+\.\d+$/u.test(host) || /^\[::ffff:a9fe:/u.test(host) || /^\[fe[89ab][0-9a-f]:/u.test(host);
}

export function parseBrowserAddress(
  input: string,
  applicationOrigin?: string,
): BrowserAddressResult {
  const trimmed = input.trim();
  if (trimmed === "") return { ok: false, reason: "empty" };
  if (trimmed.length > MAX_BROWSER_URL_LENGTH) return { ok: false, reason: "too-long" };
  if (/[\x00-\x1f\x7f-\x9f]/u.test(trimmed)) return { ok: false, reason: "invalid" };
  const explicitScheme = /^[A-Za-z][A-Za-z\d+.-]*:(?!\d+(?:[/?#]|$))/u.test(trimmed);
  const candidate = explicitScheme ? trimmed : `https://${trimmed}`;
  const url = URL.parse(candidate);
  if (!url) return { ok: false, reason: "invalid" };
  if (url.username !== "" || url.password !== "") {
    return { ok: false, reason: "credentials" };
  }
  if (url.protocol === "https:" || url.protocol === "http:") {
    if (url.href.length > MAX_BROWSER_URL_LENGTH) return { ok: false, reason: "too-long" };
    if (deniedAddress(url,applicationOrigin)) return {ok:false,reason:"application-origin"};
    return {
      ok: true,
      target: {
        kind: url.protocol === "https:" ? "https" : "http",
        url: url.href,
        title: url.hostname,
      },
    };
  }
  return { ok: false, reason: "protocol" };
}

export function readWebSidebarBrowserEnabled(
  storage?: Pick<Storage, "getItem"> | null,
): boolean {
  try {
    return (storage === undefined ? globalThis.localStorage : storage)?.getItem(WEB_BROWSER_ENABLED_STORAGE_KEY) !== "0";
  } catch {
    return true;
  }
}

export function writeWebSidebarBrowserEnabled(
  enabled: boolean,
  storage?: Pick<Storage, "setItem" | "removeItem"> | null,
): void {
  try {
    if (storage === undefined) storage = globalThis.localStorage;
    if (!storage) return;
    if (enabled) storage.removeItem(WEB_BROWSER_ENABLED_STORAGE_KEY);
    else storage.setItem(WEB_BROWSER_ENABLED_STORAGE_KEY, "0");
  } catch {
    // Storage quota or private browsing restriction; runtime flag still applies.
  }
}

export function isSidebarBrowserEnabled(
  isDesktop: boolean,
  storage?: Pick<Storage, "getItem"> | null,
): boolean {
  return isDesktop || readWebSidebarBrowserEnabled(storage);
}
