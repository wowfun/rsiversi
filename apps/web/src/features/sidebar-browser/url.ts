/** Address parsing and platform policy for the right-dock HTTP(S) Browser. */

export const MAX_BROWSER_URL_LENGTH = 16 * 1024;
export const WEB_BROWSER_ENABLED_STORAGE_KEY = "rsi.web.sidebarBrowserEnabled";

export type BrowserTarget =
  | { readonly kind: "https"; readonly url: string; readonly title: string }
  | { readonly kind: "http"; readonly url: string; readonly title: string };

export type BrowserAddressFailure =
  | "empty"
  | "invalid"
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

export function parseBrowserAddress(
  input: string,
  applicationOrigin?: string,
): BrowserAddressResult {
  const trimmed = input.trim();
  if (trimmed === "") return { ok: false, reason: "empty" };
  if (trimmed.length > MAX_BROWSER_URL_LENGTH) return { ok: false, reason: "invalid" };
  const explicitScheme = /^[A-Za-z][A-Za-z\d+.-]*:(?!\d+(?:[/?#]|$))/u.test(trimmed);
  const candidate = explicitScheme ? trimmed : `https://${trimmed}`;
  let url: URL;
  try {
    url = new URL(candidate);
  } catch {
    return { ok: false, reason: "invalid" };
  }
  if (url.username !== "" || url.password !== "") {
    return { ok: false, reason: "credentials" };
  }
  if (url.protocol === "https:" || url.protocol === "http:") {
    if (applicationOrigin !== undefined && applicationOrigin !== "null") {
      try {
        if (url.origin === new URL(applicationOrigin).origin) {
          return { ok: false, reason: "application-origin" };
        }
      } catch {
        // An unavailable application origin cannot grant access to a target.
      }
    }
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
  storage: Pick<Storage, "getItem"> | null | undefined =
    typeof globalThis.localStorage !== "undefined" ? globalThis.localStorage : null,
): boolean {
  try {
    return storage?.getItem(WEB_BROWSER_ENABLED_STORAGE_KEY) === "1";
  } catch {
    return false;
  }
}

export function writeWebSidebarBrowserEnabled(
  enabled: boolean,
  storage: Pick<Storage, "setItem" | "removeItem"> | null | undefined =
    typeof globalThis.localStorage !== "undefined" ? globalThis.localStorage : null,
): void {
  try {
    if (!storage) return;
    if (enabled) storage.setItem(WEB_BROWSER_ENABLED_STORAGE_KEY, "1");
    else storage.removeItem(WEB_BROWSER_ENABLED_STORAGE_KEY);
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
