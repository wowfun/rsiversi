/** Right-dock sandboxed HTTP(S) Browser pane (independent of Agent browser automation). */
import { t } from "../../kernel/i18n.ts";
import type { BrowserTarget } from "../../kernel/dockkit.ts";
import { icon, type WorkbenchIcon } from "../../primitives/icon.ts";
import type { DesktopBridgeClient } from "../../kernel/desktop-bridge.ts";
import type { ShortcutRegistry } from "../../kernel/shortcuts.ts";
import { nativeBrowser } from "./native-browser.ts";
import { BrowserNavigation } from "./navigation.ts";
import { parseBrowserAddress, type BrowserAddressFailure, type BrowserAddressResult } from "./url.ts";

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
  readonly onOpenTab?: (address:BrowserAddressResult) => void;
  readonly onRelease?: () => void;
}

export interface SidebarBrowserPaneHandle {
  setVisible?: (shown: boolean) => void;
  loadAddress: (address: BrowserAddressResult) => void;
  focusAddress: () => void;
  localize: () => void;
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

  const makeToolBtn = (glyph: WorkbenchIcon, action: string) => {
    const btn = doc.createElement("button");
    btn.type = "button";
    btn.className = "rsi-btn-ghost rsi-browser-tool";
    btn.dataset.browserAction = action;
    btn.append(icon(doc, glyph));
    return btn;
  };

  const backBtn = makeToolBtn("back", "back");
  const forwardBtn = makeToolBtn("back", "forward");
  const reloadBtn = makeToolBtn("refresh-sm", "reload");

  const addressBox = doc.createElement("div");
  addressBox.className = "rsi-browser-address-box";
  const addressInput = doc.createElement("input");
  addressInput.inputMode = "url";
  addressInput.enterKeyHint = "go";
  addressInput.className = "rsi-input rsi-browser-address";
  addressInput.spellcheck = false;
  addressInput.autocomplete = "off";
  if (restoreTarget) addressInput.value = restoreTarget.url;

  const go = doc.createElement("button");
  go.type = "submit";
  go.className = "rsi-btn-ghost rsi-browser-tool";
  go.dataset.browserAction = "go";
  addressBox.append(addressInput, go);

  const externalBtn = makeToolBtn("open-external", "external");
  toolbar.append(backBtn, forwardBtn, reloadBtn, addressBox, externalBtn);

  const failureBanner = doc.createElement("div");
  failureBanner.id = "rsi-browser-error-" + tabId;
  failureBanner.className = "rsi-browser-error";
  failureBanner.setAttribute("role", "alert");
  failureBanner.hidden = true;

  const content = doc.createElement("div");
  content.className = "rsi-browser-content";

  const viewport = doc.createElement("div");
  viewport.className = "rsi-browser-viewport";
  viewport.tabIndex = -1;

  let overlay: HTMLDivElement | undefined = doc.createElement("div");
  overlay.className = "rsi-browser-overlay";

  content.append(viewport, overlay);

  root.append(toolbar, failureBanner, content);
  container.replaceChildren(root);

  function clearAddressFailure() {
    addressFailure = undefined;
    addressInput.oninput = null;
    addressInput.removeAttribute("aria-invalid");
    addressInput.removeAttribute("aria-errormessage");
  }

  function showAddress(target: BrowserTarget) {
    if (overlay) {
      if (overlay.contains(doc.activeElement)) viewport.focus({preventScroll:true});
      overlay.remove();
      overlay = undefined;
      restoreTarget = undefined;
    }
    if (addressFailure) clearAddressFailure();
    if (addressInput.value === target.url) return;
    addressInput.value = target.url;
    if (doc.activeElement === addressInput) addressInput.select();
  }

  const native = options.desktop && nativeBrowser(options.desktop, options.workspace ?? null, viewport, options.shortcuts, state => {
    const parsed = state.url && state.url !== page?.url && parseBrowserAddress(state.url, applicationOrigin);
    if (parsed && parsed.ok && parsed.target.url !== page?.url) {
      page = parsed.target;
      showAddress(page);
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
  function labelTool(button: HTMLButtonElement, key: string) {
    button.setAttribute("aria-label", button.title = t(key));
  }
  function labelSandbox(button: HTMLButtonElement) {
    labelTool(button, sandboxed ? "browser.sandboxDisable" : "browser.sandboxEnable");
  }
  let iframeUi: {
    changedBadge: HTMLLabelElement;
    guidanceBar: HTMLDivElement;
    warning: HTMLDivElement;
    button: HTMLButtonElement;
  } | undefined;
  if (!native) {
    const changedBadge = doc.createElement("label");
    changedBadge.htmlFor = addressInput.id = "rsi-browser-address-" + tabId;
    changedBadge.className = "rsi-browser-changed";
    changedBadge.hidden = true;
    addressInput.after(changedBadge);

    const guidanceBar = doc.createElement("div");
    guidanceBar.id = "rsi-browser-guidance-" + tabId;
    guidanceBar.className = "rsi-browser-guidance";
    guidanceBar.hidden = true;
    root.append(guidanceBar);

    const warning = doc.createElement("div");
    warning.className = "rsi-browser-warning";
    warning.setAttribute("role", "status");
    warning.hidden = true;
    toolbar.after(warning);

    const button = makeToolBtn("shield", "sandbox");
    iframeUi = {changedBadge, guidanceBar, warning, button};
    button.setAttribute("aria-pressed", "false");
    button.addEventListener("click", () => {
      sandboxed = !sandboxed;
      button.setAttribute("aria-pressed", String(!sandboxed));
      labelSandbox(button);
      button.classList.toggle("is-sandbox-off", !sandboxed);
      warning.hidden = sandboxed;
      if (nav.current) executeRequest(nav.reload());
    });
    toolbar.append(button);
  }

  if (restoreTarget) {
    const card = doc.createElement("section");
    card.className = "rsi-browser-restore";
    const heading = doc.createElement("strong");
    const url = doc.createElement("p");
    url.className = "rsi-browser-restore-url";
    url.tabIndex = 0;
    url.textContent = restoreTarget.url;
    const restoreBtn = doc.createElement("button");
    restoreBtn.type = "button";
    restoreBtn.className = "rsi-btn rsi-btn-primary";
    restoreBtn.dataset.browserAction = "restore";
    restoreBtn.addEventListener("click", () => history("reload"));
    card.append(heading, url, restoreBtn);
    overlay.append(card);
  }

  let currentFrame: HTMLIFrameElement | undefined;
  let currentFrameSandboxed = sandboxed;

  function mountFrame(target: BrowserTarget, replaceFrame: boolean) {
    if (!replaceFrame && currentFrame && currentFrameSandboxed === sandboxed) {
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
      if (frame !== currentFrame) return;
      nav.frameLoaded();
      if (nav.status === "known") content.setAttribute("aria-busy", "false");
      else syncUi();
    });
    frame.addEventListener("error", () => {
      if (frame !== currentFrame) return;
      loadFailed = true;
      syncUi();
    });
    currentFrame = frame;
    currentFrameSandboxed = sandboxed;
    frame.src = target.url;
    viewport.replaceChildren(frame);
  }

  function setDisabled(button: HTMLButtonElement, disabled: boolean) {
    if (button.disabled === disabled) return;
    if (disabled && doc.activeElement === button) {
      (loadFailed || viewport.hidden ? reloadBtn : viewport).focus({preventScroll:true});
    }
    button.disabled = disabled;
  }

  function syncUi() {
    const status = nav.status;
    const unknown = status === "unknown";
    const target = page ?? nav.current;
    const empty = !target && !restoreTarget;
    setDisabled(backBtn, !(native ? canBack : nav.canGoBack));
    setDisabled(forwardBtn, !(native ? canForward : nav.canGoForward));
    setDisabled(reloadBtn, empty);
    setDisabled(externalBtn, unknown || empty);

    const nextFailure = addressFailure
      ? t(`browser.error.${addressFailure}`)
      : loadFailed
        ? t("browser.loadFailed")
        : "";
    const hideFailure = !nextFailure;
    if (failureBanner.hidden !== hideFailure) failureBanner.hidden = hideFailure;
    if (failureBanner.textContent !== nextFailure) failureBanner.textContent = nextFailure;

    const loading = (busy || status === "loading") && !loadFailed;
    const nextBusy = String(loading);
    if (content.getAttribute("aria-busy") !== nextBusy) content.setAttribute("aria-busy", nextBusy);

    if (!iframeUi) {
      // A failed guest can still be showing the previous document.
      if (!loading && viewport.hidden !== loadFailed) {
        if (loadFailed && doc.activeElement === viewport) reloadBtn.focus({preventScroll:true});
        viewport.hidden = loadFailed;
      }
      return;
    }
    const {changedBadge, guidanceBar} = iframeUi;
    if (changedBadge.hidden === unknown) {
      changedBadge.hidden = !unknown;
      if (unknown) addressInput.setAttribute("aria-describedby", guidanceBar.id);
      else addressInput.removeAttribute("aria-describedby");
    }
    const showGuidance = !!target && (unknown || loadFailed || !isLoopbackUrl(target.url));
    if (guidanceBar.hidden !== !showGuidance) guidanceBar.hidden = !showGuidance;
    if (showGuidance) {
      const nextGuidance = unknown ? t("browser.addressUnknownHint") : t("browser.embedHint");
      if (guidanceBar.textContent !== nextGuidance) guidanceBar.textContent = nextGuidance;
    }
  }

  function executeRequest(request: ReturnType<BrowserNavigation["navigate"]> | undefined) {
    if (!request) return;
    loadFailed = false;
    showAddress(request.target);
    mountFrame(request.target, request.replaceFrame);
    syncUi();
    onNavigate(request.target);
  }

  function loadAddress(parsed: BrowserAddressResult) {
    if (!parsed.ok) {
      addressFailure = parsed.reason;
      addressInput.setAttribute("aria-invalid", "true");
      addressInput.setAttribute("aria-errormessage", failureBanner.id);
      addressInput.oninput = () => {
        clearAddressFailure();
        syncUi();
      };
      syncUi();
      return;
    }
    navigate(parsed.target);
  }

  function navigate(target: BrowserTarget) {
    if (!native) return executeRequest(nav.navigate(target));
    const retry = loadFailed;
    loadFailed = false;
    busy = true;
    page = target;
    showAddress(page);
    onNavigate(page);
    native.open(page.url, retry);
    syncUi();
  }

  function history(action: "back" | "forward" | "reload") {
    if (action === "reload" && restoreTarget) return navigate(restoreTarget);
    if (!native) return executeRequest(nav[action]());
    if (page) {
      if (action === "reload" && loadFailed) return navigate(page);
      showAddress(page);
    }
    native.history(action);
  }

  toolbar.addEventListener("submit", event => {
    event.preventDefault();
    loadAddress(parseBrowserAddress(addressInput.value, applicationOrigin));
    if (event.submitter === go || doc.activeElement === addressInput) {
      (addressFailure ? addressInput : viewport).focus({ preventScroll: true });
    }
  });
  backBtn.addEventListener("click", () => history("back"));
  forwardBtn.addEventListener("click", () => history("forward"));
  reloadBtn.addEventListener("click", () => history("reload"));
  externalBtn.addEventListener("click", () => {
    const target = page ?? nav.current ?? restoreTarget;
    if (native && target) return native.external(target.url);
    if (target) doc.defaultView?.open(target.url, "_blank", "noopener,noreferrer");
  });
  function localize() {
    labelTool(backBtn, "browser.back");
    labelTool(forwardBtn, "browser.forward");
    labelTool(reloadBtn, "browser.reload");
    labelTool(externalBtn, "browser.openExternal");
    go.textContent = t("browser.go");
    addressInput.setAttribute("aria-label", addressInput.placeholder = t("browser.addressPlaceholder"));
    viewport.setAttribute("aria-label", t("dock.browser"));
    if (iframeUi) {
      labelSandbox(iframeUi.button);
      iframeUi.changedBadge.textContent = t("browser.addressChanged");
      iframeUi.warning.textContent = t("browser.sandboxWarning");
    }
    if (overlay && restoreTarget) {
      overlay.querySelector("strong")!.textContent = t("browser.restorePrevious");
      overlay.querySelector("button")!.textContent = t("browser.restoreAction");
    } else if (overlay) overlay.textContent = t("browser.startPrompt");
    syncUi();
  }
  localize();

  return {
    loadAddress, localize, setVisible:native?.setVisible,
    reload() { if (!reloadBtn.disabled) history("reload"); },
    focusAddress() {
      addressInput.focus();
      addressInput.select();
    },
    dispose() {
      native?.dispose();
      currentFrame = undefined;
      viewport.replaceChildren();
    },
  };
}
