/** Right-dock sandboxed HTTP(S) Browser pane (independent of Agent browser automation). */
import { t } from "../../kernel/i18n.ts";
import type { BrowserTarget } from "../../kernel/dockkit.ts";
import { icon, type WorkbenchIcon } from "../../primitives/icon.ts";
import type { DesktopBridgeClient } from "../../kernel/desktop-bridge.ts";
import type { ShortcutRegistry } from "../../kernel/shortcuts.ts";
import { nativeBrowser } from "./native-browser.ts";
import { BrowserNavigation } from "./navigation.ts";
import { parseBrowserAddress, type BrowserAddressFailure } from "./url.ts";

/** Fixed default iframe sandbox; top-navigation and direct downloads are withheld. */
export const WEB_BROWSER_SANDBOX =
  "allow-scripts allow-forms allow-same-origin allow-popups allow-popups-to-escape-sandbox";

export const SIDEBAR_BROWSER_FRAME_NAME_PREFIX = "rsi-sidebar-browser-";

export interface SidebarBrowserPaneOptions {
  readonly container: HTMLElement;
  readonly tabId: string;
  readonly desktop?: DesktopBridgeClient;
  readonly shortcuts?: ShortcutRegistry;
  readonly workspace?: string | null;
  readonly restoreCheckpoint?: BrowserTarget;
  readonly applicationOrigin?: string;
  readonly onNavigate: (target: BrowserTarget) => void;
  readonly onOpenTab?: (url:string) => void;
  readonly onRelease?: () => void;
}

export interface SidebarBrowserPaneHandle {
  loadUrl: (url: string) => void;
  focusAddress: () => void;
  reload: () => void;
  dispose: () => void;
}

function isLoopbackUrl(url: string): boolean {
  return /^https?:\/\/(?:127\.0\.0\.1|localhost|\[::1\])(?::|\/|$)/i.test(url);
}

export function mountSidebarBrowserPane(
  options: SidebarBrowserPaneOptions,
): SidebarBrowserPaneHandle {
  const { container, tabId, onNavigate } = options;
  const doc = container.ownerDocument;
  const applicationOrigin =
    options.applicationOrigin ?? (typeof location !== "undefined" ? location.origin : undefined);

  const nav = new BrowserNavigation();
  let page: BrowserTarget | undefined;
  let canBack = false;
  let canForward = false;
  let busy = false;
  let restoreTarget: BrowserTarget | undefined = options.restoreCheckpoint;
  let sandboxed = true;
  let addressFailure: BrowserAddressFailure | undefined;
  let loadFailed = false;

  const root = doc.createElement("div");
  root.className = "rsi-browser-pane";
  root.dataset.browserTabId = tabId;

  const toolbar = doc.createElement("form");
  toolbar.className = "rsi-browser-toolbar";

  const makeToolBtn = (label: string, glyph: WorkbenchIcon, action: string) => {
    const btn = doc.createElement("button");
    btn.type = "button";
    btn.className = "rsi-btn-ghost rsi-browser-tool";
    btn.dataset.browserAction = action;
    btn.append(icon(doc, glyph));
    btn.title = label;
    btn.setAttribute("aria-label", label);
    return btn;
  };

  const backBtn = makeToolBtn(t("browser.back"), "back", "back");
  const forwardBtn = makeToolBtn(t("browser.forward"), "back", "forward");
  const reloadBtn = makeToolBtn(t("browser.reload"), "refresh-sm", "reload");

  const addressBox = doc.createElement("div");
  addressBox.className = "rsi-browser-address-box";
  const addressInput = doc.createElement("input");
  addressInput.type = "text";
  addressInput.className = "rsi-input rsi-browser-address";
  addressInput.spellcheck = false;
  addressInput.autocomplete = "off";
  addressInput.placeholder = t("browser.addressPlaceholder");
  addressInput.setAttribute("aria-label", t("browser.addressPlaceholder"));
  if (restoreTarget) addressInput.value = restoreTarget.url;

  const changedBadge = doc.createElement("span");
  changedBadge.className = "rsi-browser-changed";
  changedBadge.textContent = t("browser.addressChanged");
  changedBadge.hidden = true;

  addressBox.append(addressInput, changedBadge);

  const externalBtn = makeToolBtn(t("browser.openExternal"), "open-external", "external");
  const sandboxBtn = makeToolBtn(t("browser.sandboxDisable"), "shield", "sandbox");
  sandboxBtn.setAttribute("aria-pressed", "false");

  toolbar.append(backBtn, forwardBtn, reloadBtn, addressBox, externalBtn, sandboxBtn);

  const sandboxWarning = doc.createElement("div");
  sandboxWarning.className = "rsi-browser-warning";
  sandboxWarning.setAttribute("role", "status");
  sandboxWarning.textContent = t("browser.sandboxWarning");
  sandboxWarning.hidden = true;

  const failureBanner = doc.createElement("div");
  failureBanner.className = "rsi-browser-error";
  failureBanner.setAttribute("role", "alert");
  failureBanner.hidden = true;

  const content = doc.createElement("div");
  content.className = "rsi-browser-content";

  const viewport = doc.createElement("div");
  viewport.className = "rsi-browser-viewport";
  viewport.setAttribute("aria-label", t("dock.browser"));

  const overlay = doc.createElement("div");
  overlay.className = "rsi-browser-overlay";

  content.append(viewport, overlay);

  const guidanceBar = doc.createElement("div");
  guidanceBar.className = "rsi-browser-guidance";
  guidanceBar.hidden = true;

  root.append(toolbar, sandboxWarning, failureBanner, content, guidanceBar);
  container.replaceChildren(root);

  const native = options.desktop && nativeBrowser(options.desktop, options.workspace ?? null, viewport, options.shortcuts, state => {
    const parsed = state.url && parseBrowserAddress(state.url, applicationOrigin);
    if (parsed && parsed.ok && parsed.target.url !== page?.url) {
      page = parsed.target;
      if (doc.activeElement !== addressInput) addressInput.value = page.url;
      onNavigate(page);
    }
    canBack = state.back;
    canForward = state.forward;
    busy = state.busy;
    loadFailed = state.failed;
    syncUi();
  }, () => {
    loadFailed = true;
    syncUi();
  }, options.onOpenTab, options.onRelease);
  if (native) sandboxBtn.remove();

  if (restoreTarget) {
    const card = doc.createElement("section");
    card.className = "rsi-browser-restore";
    const heading = doc.createElement("strong");
    heading.textContent = t("browser.restorePrevious");
    const url = doc.createElement("p");
    url.className = "rsi-browser-restore-url";
    url.textContent = restoreTarget.url;
    const restoreBtn = doc.createElement("button");
    restoreBtn.type = "button";
    restoreBtn.className = "rsi-btn rsi-btn-primary";
    restoreBtn.dataset.browserAction = "restore";
    restoreBtn.textContent = t("browser.restoreAction");
    restoreBtn.addEventListener("click", reload);
    card.append(heading, url, restoreBtn);
    overlay.append(card);
  } else {
    overlay.textContent = t("browser.startPrompt");
  }

  let currentFrame: HTMLIFrameElement | undefined;
  let currentFrameSandboxed = sandboxed;
  let activeRevision = 0;

  function mountFrame(target: BrowserTarget, revision: number) {
    activeRevision = revision;
    if (currentFrame && currentFrame.parentNode === viewport && currentFrameSandboxed === sandboxed) {
      if (currentFrame.title !== target.title) currentFrame.title = target.title;
      currentFrame.src = target.url;
      return;
    }
    const frame = doc.createElement("iframe");
    frame.className = "rsi-browser-frame";
    frame.name = `${SIDEBAR_BROWSER_FRAME_NAME_PREFIX}${tabId}`;
    frame.title = target.title;
    frame.referrerPolicy = "no-referrer";
    frame.dataset.sidebarBrowserFrame = "iframe";
    if (sandboxed) {
      frame.setAttribute("sandbox", WEB_BROWSER_SANDBOX);
    }
    frame.addEventListener("load", () => {
      if (frame !== currentFrame || frame.parentNode !== viewport) return;
      nav.frameLoaded(activeRevision);
      syncUi();
    });
    frame.addEventListener("error", () => {
      if (frame !== currentFrame || frame.parentNode !== viewport) return;
      loadFailed = true;
      syncUi();
    });
    currentFrame = frame;
    currentFrameSandboxed = sandboxed;
    frame.src = target.url;
    viewport.replaceChildren(frame);
  }

  function syncUi() {
    const snap = nav.snapshot;
    const status = snap.navigation.status;
    const unknown = status === "unknown";
    const target = page ?? BrowserNavigation.current(snap);
    const nextBackDisabled = !(native ? canBack : nav.canGoBack);
    if (backBtn.disabled !== nextBackDisabled) backBtn.disabled = nextBackDisabled;
    const nextForwardDisabled = !(native ? canForward : nav.canGoForward);
    if (forwardBtn.disabled !== nextForwardDisabled) forwardBtn.disabled = nextForwardDisabled;
    const nextReloadDisabled = !target && !restoreTarget;
    if (reloadBtn.disabled !== nextReloadDisabled) reloadBtn.disabled = nextReloadDisabled;
    const nextExternalDisabled = unknown || nextReloadDisabled;
    if (externalBtn.disabled !== nextExternalDisabled) externalBtn.disabled = nextExternalDisabled;

    if (addressInput.classList.contains("is-unknown") !== unknown) {
      addressInput.classList.toggle("is-unknown", unknown);
    }
    if (changedBadge.hidden !== !unknown) changedBadge.hidden = !unknown;

    const nextPressed = String(!sandboxed);
    if (sandboxBtn.getAttribute("aria-pressed") !== nextPressed) {
      sandboxBtn.setAttribute("aria-pressed", nextPressed);
      const sandboxLabel = t(sandboxed ? "browser.sandboxDisable" : "browser.sandboxEnable");
      sandboxBtn.title = sandboxLabel;
      sandboxBtn.setAttribute("aria-label", sandboxLabel);
      sandboxBtn.classList.toggle("is-sandbox-off", !sandboxed);
    }
    if (sandboxWarning.hidden !== sandboxed) sandboxWarning.hidden = sandboxed;

    const nextFailure = addressFailure
      ? t(`browser.error.${addressFailure}`)
      : loadFailed
        ? t("browser.loadFailed")
        : "";
    const hideFailure = !nextFailure;
    if (failureBanner.hidden !== hideFailure) failureBanner.hidden = hideFailure;
    if (failureBanner.textContent !== nextFailure) failureBanner.textContent = nextFailure;

    const nextBusy = String((busy || status === "loading") && !loadFailed);
    if (content.getAttribute("aria-busy") !== nextBusy) content.setAttribute("aria-busy", nextBusy);

    const showGuidance = !native && Boolean(target) && (unknown || loadFailed || !isLoopbackUrl(target!.url));
    if (guidanceBar.hidden !== !showGuidance) guidanceBar.hidden = !showGuidance;
    if (showGuidance) {
      const nextGuidance = unknown ? t("browser.addressUnknownHint") : t("browser.embedHint");
      if (guidanceBar.textContent !== nextGuidance) guidanceBar.textContent = nextGuidance;
    }
  }

  function executeRequest(request: ReturnType<BrowserNavigation["navigate"]> | undefined) {
    if (!request) return;
    if (overlay.parentNode) overlay.remove();
    restoreTarget = undefined;
    addressFailure = undefined;
    loadFailed = false;
    if (addressInput.value !== request.target.url) addressInput.value = request.target.url;
    mountFrame(request.target, request.revision);
    syncUi();
    queueMicrotask(() => onNavigate(request.target));
  }

  function loadUrl(value: string) {
    const parsed = parseBrowserAddress(value, applicationOrigin);
    if (!parsed.ok) {
      addressFailure = parsed.reason;
      syncUi();
      return;
    }
    if (native) {
      overlay.remove();
      restoreTarget = undefined;
      addressFailure = undefined;
      loadFailed = false;
      busy = true;
      page = parsed.target;
      addressInput.value = page.url;
      onNavigate(page);
      native.open(page.url);
      syncUi();
      return;
    }
    const current = BrowserNavigation.current(nav.snapshot);
    const req = current?.url === parsed.target.url ? nav.reload() : nav.navigate(parsed.target);
    executeRequest(req);
  }

  function reload() {
    if (native) {
      if (restoreTarget) loadUrl(restoreTarget.url);
      else if (loadFailed && page) loadUrl(page.url);
      else native.history("reload");
      return;
    }
    executeRequest(restoreTarget ? nav.navigate(restoreTarget) : nav.reload());
  }

  addressInput.addEventListener("keydown", event => {
    if (event.key !== "Enter" || event.isComposing || event.defaultPrevented) return;
    event.preventDefault();
    loadUrl(addressInput.value);
  });
  toolbar.addEventListener("submit", event => {
    event.preventDefault();
    loadUrl(addressInput.value);
  });
  backBtn.addEventListener("click", () => native ? native.history("back") : executeRequest(nav.back()));
  forwardBtn.addEventListener("click", () => native ? native.history("forward") : executeRequest(nav.forward()));
  reloadBtn.addEventListener("click", reload);
  externalBtn.addEventListener("click", () => {
    const target = page ?? BrowserNavigation.current(nav.snapshot) ?? restoreTarget;
    if (native && target) return native.external(target.url);
    if (target) doc.defaultView?.open(target.url, "_blank", "noopener,noreferrer");
  });
  sandboxBtn.addEventListener("click", () => {
    sandboxed = !sandboxed;
    if (BrowserNavigation.current(nav.snapshot)) executeRequest(nav.reload());
    else syncUi();
  });

  syncUi();

  return {
    loadUrl,
    reload() { if (!reloadBtn.disabled) reload(); },
    focusAddress() {
      addressInput.focus();
      addressInput.select();
    },
    dispose() {
      native?.dispose();
      viewport.replaceChildren();
    },
  };
}
