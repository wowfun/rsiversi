/** Right-dock sandboxed HTTP(S) Browser pane (independent of Agent browser automation). */
import { t } from "../../kernel/i18n.ts";
import { BrowserNavigation, type BrowserTabCheckpoint } from "./navigation.ts";
import { parseBrowserAddress, type BrowserAddressFailure, type BrowserTarget } from "./url.ts";

/** Fixed default iframe sandbox; top-navigation and direct downloads are withheld. */
export const WEB_BROWSER_SANDBOX =
  "allow-scripts allow-forms allow-same-origin allow-popups allow-popups-to-escape-sandbox";

export const SIDEBAR_BROWSER_FRAME_NAME_PREFIX = "rsi-sidebar-browser-";

export interface SidebarBrowserPaneOptions {
  readonly container: HTMLElement;
  readonly tabId: string;
  readonly initialUrl?: string;
  readonly restoreCheckpoint?: BrowserTabCheckpoint;
  readonly applicationOrigin?: string;
  readonly onTitleChange?: (title: string) => void;
  readonly onCheckpointChange?: (checkpoint: BrowserTabCheckpoint | null) => void;
}

export interface SidebarBrowserPaneState {
  readonly target: BrowserTarget | undefined;
  readonly restoreTarget: BrowserTabCheckpoint | undefined;
  readonly status: "empty" | "loading" | "known" | "unknown";
  readonly canGoBack: boolean;
  readonly canGoForward: boolean;
  readonly sandboxed: boolean;
  readonly addressFailure: BrowserAddressFailure | undefined;
  readonly loadFailed: boolean;
}

export interface SidebarBrowserPaneHandle {
  loadUrl: (input: string) => void;
  restore: () => void;
  goBack: () => void;
  goForward: () => void;
  reload: () => void;
  setSandbox: (enabled: boolean) => void;
  focusAddress: () => void;
  getState: () => SidebarBrowserPaneState;
  dispose: () => void;
}

export function mountSidebarBrowserPane(
  options: SidebarBrowserPaneOptions,
): SidebarBrowserPaneHandle {
  const { container, tabId, onTitleChange, onCheckpointChange } = options;
  const doc = container.ownerDocument;
  const applicationOrigin =
    options.applicationOrigin ?? (typeof location !== "undefined" ? location.origin : undefined);

  const nav = new BrowserNavigation();
  let restoreTarget: BrowserTabCheckpoint | undefined = options.restoreCheckpoint;
  let sandboxed = true;
  let addressFailure: BrowserAddressFailure | undefined;
  let loadFailed = false;
  let disposed = false;
  let iframe: HTMLIFrameElement | undefined;

  const root = doc.createElement("div");
  root.className = "rsi-browser-pane";
  root.dataset.browserTabId = tabId;

  const toolbar = doc.createElement("form");
  toolbar.className = "rsi-browser-toolbar";

  const makeToolBtn = (label: string, text: string, action: string) => {
    const btn = doc.createElement("button");
    btn.type = "button";
    btn.className = "rsi-btn-ghost rsi-browser-tool";
    btn.dataset.browserAction = action;
    btn.textContent = text;
    btn.title = label;
    btn.setAttribute("aria-label", label);
    return btn;
  };

  const backBtn = makeToolBtn(t("browser.back"), "‹", "back");
  const forwardBtn = makeToolBtn(t("browser.forward"), "›", "forward");
  const reloadBtn = makeToolBtn(t("browser.reload"), "↻", "reload");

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
  else if (options.initialUrl) addressInput.value = options.initialUrl;

  const changedBadge = doc.createElement("span");
  changedBadge.className = "rsi-browser-changed";
  changedBadge.textContent = t("browser.addressChanged");
  changedBadge.hidden = true;

  const goBtn = doc.createElement("button");
  goBtn.type = "submit";
  goBtn.className = "rsi-btn-ghost rsi-browser-tool";
  goBtn.dataset.browserAction = "go";
  goBtn.textContent = t("browser.go");
  goBtn.title = t("browser.go");
  goBtn.setAttribute("aria-label", t("browser.go"));

  addressBox.append(addressInput, changedBadge, goBtn);

  const externalBtn = makeToolBtn(t("browser.openExternal"), "↗", "external");
  const sandboxBtn = makeToolBtn(t("browser.sandboxDisable"), "🛡", "sandbox");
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

  function getState(): SidebarBrowserPaneState {
    const snap = nav.snapshot;
    return {
      target: BrowserNavigation.current(snap),
      restoreTarget,
      status: snap.navigation.status,
      canGoBack: nav.canGoBack,
      canGoForward: nav.canGoForward,
      sandboxed,
      addressFailure,
      loadFailed,
    };
  }

  function removeFrame() {
    if (iframe) {
      iframe.src = "about:blank";
      iframe.remove();
      iframe = undefined;
    }
  }

  function mountFrame(target: BrowserTarget, revision: number) {
    removeFrame();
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
      if (disposed || iframe !== frame) return;
      nav.frameLoaded(revision);
      syncUi();
    });
    frame.addEventListener("error", () => {
      if (disposed || iframe !== frame) return;
      if (nav.snapshot.request?.revision !== revision) return;
      loadFailed = true;
      syncUi();
    });
    frame.src = target.url;
    iframe = frame;
    viewport.append(frame);
  }

  function syncUi() {
    const state = getState();
    const unknown = state.status === "unknown";
    const externalUrl = unknown ? undefined : (state.target?.url ?? state.restoreTarget?.url);

    backBtn.disabled = !state.canGoBack;
    forwardBtn.disabled = !state.canGoForward;
    reloadBtn.disabled = !state.target && !state.restoreTarget;
    externalBtn.disabled = !externalUrl;

    addressInput.classList.toggle("is-unknown", unknown);
    changedBadge.hidden = !unknown;

    sandboxBtn.setAttribute("aria-pressed", String(!sandboxed));
    const sandboxLabel = t(sandboxed ? "browser.sandboxDisable" : "browser.sandboxEnable");
    sandboxBtn.title = sandboxLabel;
    sandboxBtn.setAttribute("aria-label", sandboxLabel);
    sandboxBtn.classList.toggle("is-sandbox-off", !sandboxed);
    sandboxWarning.hidden = sandboxed;

    if (addressFailure) {
      failureBanner.hidden = false;
      failureBanner.textContent = t(`browser.error.${addressFailure}`);
    } else if (loadFailed) {
      failureBanner.hidden = false;
      failureBanner.textContent = t("browser.loadFailed");
    } else {
      failureBanner.hidden = true;
      failureBanner.textContent = "";
    }

    content.setAttribute("aria-busy", String(state.status === "loading" && !loadFailed));

    overlay.replaceChildren();
    if (state.restoreTarget && !state.target) {
      overlay.hidden = false;
      const card = doc.createElement("section");
      card.className = "rsi-browser-restore";
      card.setAttribute("aria-label", t("browser.restorePrevious"));
      const heading = doc.createElement("p");
      heading.className = "rsi-browser-restore-label";
      heading.textContent = t("browser.restorePrevious");
      const titleEl = doc.createElement("p");
      titleEl.className = "rsi-browser-restore-title";
      titleEl.textContent = state.restoreTarget.title;
      const urlEl = doc.createElement("p");
      urlEl.className = "rsi-browser-restore-url";
      urlEl.textContent = state.restoreTarget.url;
      const restoreBtn = doc.createElement("button");
      restoreBtn.type = "button";
      restoreBtn.className = "rsi-btn";
      restoreBtn.dataset.browserAction = "restore";
      restoreBtn.textContent = t("browser.restoreAction");
      restoreBtn.addEventListener("click", () => restore());
      card.append(heading, titleEl, urlEl, restoreBtn);
      overlay.append(card);
    } else if (!state.target) {
      overlay.hidden = false;
      const prompt = doc.createElement("p");
      prompt.className = "rsi-browser-empty";
      prompt.textContent = t("browser.startPrompt");
      overlay.append(prompt);
    } else {
      overlay.hidden = true;
    }

    if (unknown || loadFailed || state.target) {
      guidanceBar.hidden = false;
      guidanceBar.replaceChildren();
      const note = doc.createElement("span");
      note.textContent = unknown
        ? t("browser.addressUnknownHint")
        : t("browser.embedHint");
      guidanceBar.append(note);
      if (externalUrl) {
        const extLink = doc.createElement("button");
        extLink.type = "button";
        extLink.className = "rsi-btn-ghost";
        extLink.textContent = t("browser.openExternal");
        extLink.addEventListener("click", () => openExternal(externalUrl));
        guidanceBar.append(extLink);
      }
    } else {
      guidanceBar.hidden = true;
    }
  }

  function openExternal(url: string) {
    const win = doc.defaultView ?? (typeof window !== "undefined" ? window : null);
    win?.open(url, "_blank", "noopener,noreferrer");
  }

  function executeRequest(request: ReturnType<BrowserNavigation["navigate"]> | undefined) {
    if (!request || disposed) return;
    restoreTarget = undefined;
    addressFailure = undefined;
    loadFailed = false;
    addressInput.value = request.target.url;
    onTitleChange?.(request.target.title);
    onCheckpointChange?.({ id: tabId, title: request.target.title, url: request.target.url });
    mountFrame(request.target, request.revision);
    syncUi();
  }

  function loadUrl(value: string) {
    if (disposed) return;
    const parsed = parseBrowserAddress(value, applicationOrigin);
    if (!parsed.ok) {
      addressFailure = parsed.reason;
      syncUi();
      return;
    }
    const current = BrowserNavigation.current(nav.snapshot);
    const req = current?.url === parsed.target.url ? nav.reload() : nav.navigate(parsed.target);
    executeRequest(req);
  }

  function restore() {
    if (!restoreTarget) return;
    loadUrl(restoreTarget.url);
  }

  function goBack() {
    executeRequest(nav.back());
  }

  function goForward() {
    executeRequest(nav.forward());
  }

  function reload() {
    if (restoreTarget && !BrowserNavigation.current(nav.snapshot)) {
      restore();
      return;
    }
    executeRequest(nav.reload());
  }

  function setSandbox(enabled: boolean) {
    if (disposed || sandboxed === enabled) return;
    sandboxed = enabled;
    if (BrowserNavigation.current(nav.snapshot)) {
      executeRequest(nav.reload());
    } else {
      syncUi();
    }
  }

  toolbar.addEventListener("submit", event => {
    event.preventDefault();
    loadUrl(addressInput.value);
  });
  backBtn.addEventListener("click", () => goBack());
  forwardBtn.addEventListener("click", () => goForward());
  reloadBtn.addEventListener("click", () => reload());
  externalBtn.addEventListener("click", () => {
    const state = getState();
    const url = state.status === "unknown" ? undefined : (state.target?.url ?? state.restoreTarget?.url);
    if (url) openExternal(url);
  });
  sandboxBtn.addEventListener("click", () => setSandbox(!sandboxed));

  if (options.initialUrl && !restoreTarget) {
    loadUrl(options.initialUrl);
  } else {
    syncUi();
  }

  return {
    loadUrl,
    restore,
    goBack,
    goForward,
    reload,
    setSandbox,
    focusAddress() {
      addressInput.focus();
      addressInput.select();
    },
    getState,
    dispose() {
      disposed = true;
      removeFrame();
    },
  };
}
