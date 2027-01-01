// Each Dockkit terminal addresses one live Session binding, including in a split.

import { showConfirmation } from "../composer/confirmation.ts";
import { icon } from "../../primitives/icon.ts";
import { localeStore, t } from "../../kernel/i18n.ts";
import {
  type SandboxMode,
  type TerminalTabView,
  type WorkbenchController,
} from "../../models/session-store.ts";
import { createTerminalViewport, type TerminalViewport } from "./vt100.ts";
export * from "./vt100.ts";

export interface TerminalPaneHandle {
  readonly statusButton: HTMLButtonElement;
  sync(): void;
  fit(): { cols: number; rows: number } | undefined;
  dispose(): void;
}

function terminalStatus({ phase, hasControl }: TerminalTabView): string {
  if (phase.state === "failed") return t("terminal.failed");
  if (phase.state === "exited") {
    if (phase.exit_code !== null) return t("terminal.exitCode", {code:phase.exit_code});
    if (phase.signal !== null) return t("terminal.signal", {signal:phase.signal});
    return t("terminal.exited");
  }
  return t(hasControl ? "terminal.inControl" : "terminal.readOnly");
}

function sandboxBadgeText(mode: SandboxMode): string {
  switch (mode) {
    case "danger-full-access":
      return t("terminal.sandboxUnrestricted");
    case "read-only":
      return t("terminal.sandboxReadOnly");
    case "workspace-write":
    default:
      return t("terminal.sandboxWorkspaceWrite");
  }
}

export function mountTerminalPane(
  container: HTMLElement,
  controller: WorkbenchController,
  key: string,
): TerminalPaneHandle {
  const doc = container.ownerDocument;
  container.dataset.terminalPane = key;

  const root = doc.createElement("div");
  root.className = "rsi-terminal-pane";

  const details = doc.createElement("div");
  details.className = "rsi-terminal-details";
  details.popover = "auto";
  const statusBtn = doc.createElement("button");
  statusBtn.type = "button";
  statusBtn.className = "rsi-dock-icon-btn rsi-terminal-status";
  statusBtn.popoverTargetElement = details;
  statusBtn.append(icon(doc, "shield"));

  const locationBadge = doc.createElement("span");
  locationBadge.className = "rsi-terminal-badge";
  locationBadge.dataset.testid = "terminal-location-badge";
  locationBadge.hidden = true;

  const sandboxBadge = doc.createElement("span");
  sandboxBadge.className = "rsi-terminal-badge";
  sandboxBadge.dataset.testid = "terminal-sandbox-badge";
  sandboxBadge.hidden = true;

  const authorityEl = doc.createElement("span");
  authorityEl.className = "rsi-terminal-authority";
  authorityEl.setAttribute("role", "status");
  authorityEl.dataset.testid = "terminal-authority";
  authorityEl.hidden = true;

  const takeoverBtn = doc.createElement("button");
  takeoverBtn.type = "button";
  takeoverBtn.className = "rsi-btn";
  takeoverBtn.dataset.action = "takeover-terminal";
  takeoverBtn.textContent = t("terminal.takeControl");
  takeoverBtn.hidden = true;
  takeoverBtn.addEventListener("click", () => {
    void controller.takeoverTerminal(key);
  });

  const handBackBtn = doc.createElement("button");
  handBackBtn.type = "button";
  handBackBtn.className = "rsi-btn rsi-terminal-hand-back";
  handBackBtn.dataset.action = "hand-back-terminal";
  handBackBtn.textContent = t("terminal.handBack");
  let pending: { dialog: HTMLDialogElement; epoch: number; session: string | null } | undefined;
  handBackBtn.addEventListener("click", () => {
    const state = controller.store.getSnapshot();
    const tab = state.terminalTabs.find(tab => tab.key === key);
    if (tab?.handBackEpoch == null) return;
    // Focus returns before close fires. Only a confirmed choice still needs delivery.
    if (pending?.dialog.open || pending?.dialog.returnValue === "confirm") return;
    const epoch = tab.handBackEpoch;
    const dialog = showConfirmation(doc, {
      action: "confirm-hand-back",
      title: t("terminal.handBackTitle"),
      message: t("terminal.handBackHint"),
      confirm: t("terminal.handBack"),
    }, confirmed => {
      if (pending?.dialog !== dialog) return;
      pending = undefined;
      if (confirmed) void controller.handBackTerminal(key, epoch);
    });
    pending = { dialog, epoch, session: state.activeSessionId };
  });

  const reconnect = doc.createElement("button");
  reconnect.type = "button";
  reconnect.className = "rsi-btn";
  reconnect.dataset.action = "terminal-reconnect";
  reconnect.textContent = t("terminal.reconnect");
  async function restore() {
    reconnect.disabled = true;
    if (!await controller.loadTerminalTabs() && root.isConnected && !controller.getActiveTerminalScreen(key)) {
      recovery.hidden = false;
      reconnect.hidden = false;
      reconnect.disabled = false;
    }
  }
  reconnect.onclick = () => {
    if (controller.getActiveTerminalScreen(key)) controller.reconnectTerminal(key);
    else void restore();
  };
  const find = doc.createElement("button");
  find.type = "button";
  find.className = "rsi-btn-ghost";
  find.textContent = t("terminal.find");
  find.onclick = () => { details.hidePopover(); showFind(); };
  details.append(locationBadge, sandboxBadge, authorityEl, find);
  const recovery = doc.createElement("div");
  recovery.className = "rsi-terminal-recovery";
  recovery.append(takeoverBtn, reconnect);

  // Unconfirmed input / recovery notice banner.
  const noticeEl = doc.createElement("div");
  noticeEl.className = "rsi-terminal-notice";
  noticeEl.setAttribute("role", "alert");
  noticeEl.hidden = true;

  // Interactive VT100 screen viewport.
  const viewport: TerminalViewport = createTerminalViewport({
    doc,
    label: t("dock.terminal"),
    inputHint: t("terminal.leave"),
    onFind: showFind,
    onInput: bytes => {
      void controller.sendTerminalBytes(bytes, key);
    },
    onResize: (cols, rows) => {
      void controller.resizeTerminal(cols, rows, key);
    },
  });

  const desktop = controller.desktopBridge;
  if (desktop) {
    const popup = async (x:number, y:number) => {
      const current = controller.getActiveTerminalScreen(key);
      if (!current) return;
      try {
        const action = await desktop.invoke({kind:"menu", menu:"terminal", x, y, locale:localeStore.getSnapshot()});
        if (!root.isConnected || current !== controller.getActiveTerminalScreen(key)) return;
        if (action === "select_all") viewport.selectAll();
        if (action === "copy") {
          const selection = doc.getSelection();
          if (selection?.anchorNode && viewport.element.contains(selection.anchorNode) && !selection.isCollapsed) {
            await desktop.copyText(selection.toString());
          }
        }
        if (action && typeof action === "object" && "paste" in action && typeof action.paste === "string") {
          viewport.paste(action.paste);
        }
      } catch {
        noticeEl.textContent = t("desktop.menuFailed");
        noticeEl.hidden = false;
      }
    };
    viewport.element.addEventListener("contextmenu", event => {
      if (!(event.target instanceof Element && event.target.closest(".rsi-terminal-view"))) return;
      event.preventDefault();
      void popup(Math.round(event.clientX * window.devicePixelRatio), Math.round(event.clientY * window.devicePixelRatio));
    });
    viewport.element.addEventListener("rsi-terminal-menu", event => {
      const {x,y} = (event as CustomEvent).detail;
      void popup(x,y);
    });
  }

  let search: HTMLElement | undefined;
  let match: Range | undefined;
  function clearMatch() {
    if (!match) return;
    const matches = CSS.highlights.get("rsi-terminal-match");
    matches?.delete(match);
    if (!matches?.size) CSS.highlights.delete("rsi-terminal-match");
    match = undefined;
  }
  function showFind() {
    const screen = controller.getActiveTerminalScreen(key);
    if (!screen) return;
    if (search) { search.querySelector("input")!.select(); return; }
    search = doc.createElement("section");
    search.className = "rsi-terminal-search";
    search.setAttribute("aria-label", t("terminal.find"));
    const bar = doc.createElement("div");
    const field = doc.createElement("input");
    field.type = "search";
    field.className = "rsi-input";
    field.placeholder = t("terminal.find");
    field.setAttribute("aria-label", field.placeholder);
    const result = doc.createElement("span");
    result.setAttribute("role", "status");
    const log = doc.createElement("pre");
    log.tabIndex = 0;
    const text = screen.readTranscript();
    const source = doc.createTextNode(text);
    log.append(source);
    let start = -1;
    const seek = (back = false) => {
      const term = field.value;
      const previous = start;
      start = !term ? -1 : back
        ? text.lastIndexOf(term, previous <= 0 ? text.length : previous - 1)
        : text.indexOf(term, previous + 1);
      if (term && start < 0 && previous >= 0) start = back ? text.lastIndexOf(term) : text.indexOf(term);
      result.textContent = term && start < 0 ? t("terminal.noMatch") : "";
      if (start < 0) {
        clearMatch();
        if (log.firstChild !== source) log.replaceChildren(source);
        return;
      }
      if (!CSS.highlights) {
        const mark = doc.createElement("mark");
        mark.textContent = term;
        log.replaceChildren(text.slice(0, start), mark, text.slice(start + term.length));
        mark.scrollIntoView({block:"center", inline:"nearest"});
        return;
      }
      if (!match) {
        match = doc.createRange();
        let matches = CSS.highlights.get("rsi-terminal-match");
        if (!matches) CSS.highlights.set("rsi-terminal-match", matches = new Highlight());
        matches.add(match);
      }
      match.setStart(source, start);
      match.setEnd(source, start + term.length);
      const bounds = match.getBoundingClientRect();
      const view = log.getBoundingClientRect();
      const left = bounds.left - view.left;
      const room = Math.max(0, log.clientWidth - bounds.width);
      log.scrollBy(left < 0 ? left : Math.max(0, left - room),
        bounds.top - view.top - (log.clientHeight - bounds.height) / 2);
    };
    const close = () => {
      clearMatch();
      search?.remove();
      search = undefined;
      viewport.focus();
    };
    const control = (label: string, glyph: string, action: () => void) => {
      const button = doc.createElement("button");
      button.type = "button";
      button.className = "rsi-btn-ghost";
      button.setAttribute("aria-label", label);
      button.textContent = glyph;
      button.onclick = action;
      return button;
    };
    field.oninput = () => { start = -1; seek(); };
    search.onkeydown = event => {
      if (event.isComposing || event.keyCode === 229) return;
      if (event.key === "Escape" || (event.key === "Enter" && event.target === field)) {
        event.preventDefault();
        event.stopPropagation();
        if (event.key === "Escape") close();
        else seek(event.shiftKey);
      }
    };
    bar.append(field, control(t("terminal.previous"), "↑", () => seek(true)),
      control(t("terminal.next"), "↓", () => seek()), control(t("terminal.closeFind"), "×", close));
    search.append(bar, result, log);
    viewport.element.append(search);
    log.scrollTop = log.scrollHeight;
    field.focus();
  }

  root.append(details, recovery, handBackBtn, noticeEl, viewport.element);
  container.replaceChildren(root);

  const sync = () => {
    const state = controller.store.getSnapshot();
    const activeTab = state.terminalTabs.find(tab => tab.key === key);
    const locationKind = state.terminalCatalog?.location.kind ?? state.activeWorkspace?.location.kind;
    if (locationKind) {
      locationBadge.hidden = false;
      locationBadge.textContent = t(locationKind === "ssh" ? "terminal.badgeSsh" : "terminal.badgeLocal");
      locationBadge.dataset.locationKind = locationKind;
    } else {
      locationBadge.hidden = true;
    }

    const activeSandbox = activeTab?.sandbox ?? state.terminalCatalog?.sandbox ?? null;
    if (activeSandbox) {
      sandboxBadge.hidden = false;
      sandboxBadge.textContent = sandboxBadgeText(activeSandbox);
      sandboxBadge.dataset.sandboxMode = activeSandbox;
      sandboxBadge.className = activeSandbox === "danger-full-access"
        ? "rsi-terminal-badge is-warning"
        : "rsi-terminal-badge is-confined";
    } else {
      sandboxBadge.hidden = true;
    }

    if (activeTab) {
      authorityEl.hidden = false;
      authorityEl.textContent = terminalStatus(activeTab);
      takeoverBtn.hidden = activeTab.phase.state !== "running" || activeTab.hasControl;
      if (activeTab.notice) {
        noticeEl.hidden = false;
        noticeEl.textContent = activeTab.notice;
      } else {
        noticeEl.hidden = true;
        noticeEl.textContent = "";
      }
    } else {
      authorityEl.hidden = true;
      takeoverBtn.hidden = true;
      noticeEl.hidden = true;
      noticeEl.textContent = "";
    }
    statusBtn.hidden = !activeTab;
    if (activeTab) {
      const label = [locationBadge, sandboxBadge, authorityEl].filter(item => !item.hidden).map(item => item.textContent).join(" · ");
      statusBtn.title = label;
      statusBtn.setAttribute("aria-label", label);
      statusBtn.classList.toggle("is-warning", activeSandbox === "danger-full-access");
    }
    reconnect.hidden = !activeTab?.interrupted;
    if (!reconnect.hidden) {
      takeoverBtn.hidden = true;
      reconnect.disabled = !state.connected;
    }
    handBackBtn.hidden = activeTab?.handBackEpoch == null;
    if (pending && (state.activeSessionId !== pending.session || activeTab?.handBackEpoch !== pending.epoch)) {
      pending.dialog.close();
      pending = undefined;
    }
    recovery.hidden = !activeTab || (activeTab.phase.state === "running" && takeoverBtn.hidden && reconnect.hidden);
    const authorityOwner = recovery.hidden ? details : recovery;
    if (authorityEl.parentNode !== authorityOwner) {
      authorityOwner.insertBefore(authorityEl, recovery.hidden ? find : takeoverBtn);
    }
    viewport.setScreen(controller.getActiveTerminalScreen(key), !activeTab?.hasControl || activeTab.interrupted);
  };

  const unsubScreen = controller.onTerminalScreenPaint(key, viewport.schedulePaint);
  root.addEventListener("focusin", () => controller.selectTerminalTab(key));

  sync();
  if (!controller.getActiveTerminalScreen(key)) void restore();

  return {
    statusButton:statusBtn,
    sync,
    fit: viewport.measure,
    dispose() {
      clearMatch();
      pending?.dialog.close();
      pending = undefined;
      statusBtn.remove();
      unsubScreen();
      viewport.dispose();
    },
  };
}
