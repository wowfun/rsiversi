// Multi-tab interactive VT100 terminal pane with shell picker, inline tab rename,
// honest Local/SSH & OS sandbox badges, read-only / Take control takeover, and command input.

import { icon } from "../../primitives/icon.ts";
import { t } from "../../kernel/i18n.ts";
import type {
  SandboxMode,
  TerminalCatalogView,
  TerminalTabView,
  WorkbenchController,
} from "../../models/session-store.ts";
import { createTerminalViewport, type TerminalViewport } from "./vt100.ts";

export interface TerminalPaneHandle {
  sync(): void;
  fit(): { cols: number; rows: number };
  dispose(): void;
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
): TerminalPaneHandle {
  const doc = container.ownerDocument;
  container.dataset.terminalPane = "";

  const root = doc.createElement("div");
  root.className = "rsi-terminal-pane";

  // Top bar: tabs + new tab (+) + shell picker + honest target/sandbox badges.
  const tabBar = doc.createElement("div");
  tabBar.className = "rsi-terminal-tabbar";

  const tabList = doc.createElement("div");
  tabList.className = "rsi-terminal-tabs";
  tabList.setAttribute("role", "tablist");
  tabList.setAttribute("aria-label", t("dock.terminal"));

  const tabActions = doc.createElement("div");
  tabActions.className = "rsi-terminal-actions";

  const newTabBtn = doc.createElement("button");
  newTabBtn.type = "button";
  newTabBtn.className = "rsi-btn-ghost rsi-terminal-new";
  newTabBtn.dataset.action = "new-terminal-tab";
  newTabBtn.setAttribute("aria-label", t("terminal.newTab"));
  newTabBtn.title = t("terminal.newTab");
  newTabBtn.append(icon(doc, "add"));

  const shellSelect = doc.createElement("select");
  shellSelect.className = "rsi-select rsi-terminal-shell-select";
  shellSelect.name = "terminal-shell";
  shellSelect.setAttribute("aria-label", t("terminal.chooseShell"));
  shellSelect.hidden = true;

  const toggleTermBtn = doc.createElement("button");
  toggleTermBtn.type = "button";
  toggleTermBtn.className = "rsi-btn";

  tabActions.append(shellSelect, newTabBtn, toggleTermBtn);
  tabBar.append(tabList, tabActions);

  // Meta bar: honest location/sandbox badges + authority status + Take control.
  const metaBar = doc.createElement("div");
  metaBar.className = "rsi-terminal-meta";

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
  authorityEl.dataset.testid = "terminal-authority";
  authorityEl.hidden = true;

  const takeoverBtn = doc.createElement("button");
  takeoverBtn.type = "button";
  takeoverBtn.className = "rsi-btn";
  takeoverBtn.dataset.action = "takeover-terminal";
  takeoverBtn.textContent = t("terminal.takeControl");
  takeoverBtn.hidden = true;
  takeoverBtn.addEventListener("click", () => {
    void controller.takeoverTerminal();
  });

  metaBar.append(locationBadge, sandboxBadge, authorityEl, takeoverBtn);

  // Unconfirmed input / recovery notice banner.
  const noticeEl = doc.createElement("div");
  noticeEl.className = "rsi-terminal-notice";
  noticeEl.setAttribute("role", "alert");
  noticeEl.hidden = true;

  // Interactive VT100 screen viewport.
  const viewport: TerminalViewport = createTerminalViewport({
    doc,
    onInput: bytes => {
      void controller.sendTerminalBytes(bytes);
    },
    onResize: (cols, rows) => {
      void controller.resizeTerminal(cols, rows);
    },
  });

  // Command-line submission form (accessible fallback + Playwright / E2E control).
  const cmdForm = doc.createElement("form");
  cmdForm.className = "rsi-terminal-form";
  const cmdInput = doc.createElement("input");
  cmdInput.type = "text";
  cmdInput.className = "rsi-input";
  cmdInput.name = "terminal-command";
  cmdInput.placeholder = t("terminal.placeholder");
  cmdInput.setAttribute("aria-label", t("terminal.placeholder"));
  const runBtn = doc.createElement("button");
  runBtn.type = "submit";
  runBtn.className = "rsi-btn rsi-btn-primary";
  runBtn.textContent = t("terminal.send");
  cmdForm.append(cmdInput, runBtn);
  cmdForm.addEventListener("submit", ev => {
    ev.preventDefault();
    const cmd = cmdInput.value;
    if (!cmd.trim()) return;
    cmdInput.value = "";
    void controller.sendTerminalCommand(cmd);
  });

  newTabBtn.addEventListener("click", () => {
    const chosen = shellSelect.hidden ? undefined : shellSelect.value || undefined;
    const { cols, rows } = viewport.measure();
    void controller.openTerminal(cols, rows, { shell: chosen, createNew: true });
  });

  toggleTermBtn.addEventListener("click", () => {
    if (controller.store.getSnapshot().terminalOpen) {
      void controller.closeTerminal();
    } else {
      const chosen = shellSelect.hidden ? undefined : shellSelect.value || undefined;
      const { cols, rows } = viewport.measure();
      void controller.openTerminal(cols, rows, { shell: chosen });
    }
  });

  root.append(tabBar, metaBar, noticeEl, viewport.element, cmdForm);
  container.replaceChildren(root);

  let editingKey: string | null = null;
  let lastCatalog: TerminalCatalogView | null = null;
  let lastTabsRef: readonly TerminalTabView[] | null = null;
  let lastActiveKey: string | null = null;
  let lastTerminalOpen: boolean | null = null;
  let lastExternalOutput = "";

  const startInlineRename = (tab: TerminalTabView) => {
    editingKey = tab.key;
    lastTabsRef = null;
    renderTabs(controller.store.getSnapshot().terminalTabs, controller.store.getSnapshot().activeTerminalKey);
  };

  const renderShellOptions = (catalog: TerminalCatalogView | null) => {
    if (catalog === lastCatalog) return;
    lastCatalog = catalog;
    const shells = catalog?.shells ?? [];
    shellSelect.replaceChildren();
    if (shells.length <= 1) {
      shellSelect.hidden = true;
      return;
    }
    shellSelect.hidden = false;
    for (const shell of shells) {
      const opt = doc.createElement("option");
      opt.value = shell.id;
      opt.textContent = shell.label;
      if (shell.isDefault) opt.selected = true;
      shellSelect.appendChild(opt);
    }
  };

  const renderTabs = (tabs: readonly TerminalTabView[], activeKey: string | null) => {
    if (tabs === lastTabsRef && activeKey === lastActiveKey && editingKey === null) return;
    lastTabsRef = tabs;
    lastActiveKey = activeKey;
    tabList.replaceChildren();

    for (let i = 0; i < tabs.length; i++) {
      const tab = tabs[i]!;
      const selected = tab.key === activeKey;
      const item = doc.createElement("div");
      item.className = selected ? "rsi-terminal-tab is-active" : "rsi-terminal-tab";
      item.dataset.terminalTab = tab.key;

      if (editingKey === tab.key) {
        const input = doc.createElement("input");
        input.type = "text";
        input.className = "rsi-input rsi-terminal-rename-input";
        input.maxLength = 120;
        input.value = tab.title || tab.shell || `Shell ${i + 1}`;
        input.setAttribute("aria-label", t("terminal.renamePrompt"));
        let committed = false;
        const finish = (save: boolean) => {
          if (committed) return;
          committed = true;
          editingKey = null;
          lastTabsRef = null;
          const nextTitle = input.value.trim();
          if (save && nextTitle.length > 0 && nextTitle !== tab.title) {
            void controller.renameTerminalTab(tab.key, nextTitle);
          } else {
            sync();
          }
        };
        input.addEventListener("keydown", ev => {
          if (ev.key === "Enter") { ev.preventDefault(); finish(true); }
          else if (ev.key === "Escape") { ev.preventDefault(); finish(false); }
        });
        input.addEventListener("blur", () => finish(true));
        item.appendChild(input);
        tabList.appendChild(item);
        queueMicrotask(() => { input.focus(); input.select(); });
        continue;
      }

      const selectBtn = doc.createElement("button");
      selectBtn.type = "button";
      selectBtn.className = "rsi-terminal-tab-btn";
      selectBtn.setAttribute("role", "tab");
      selectBtn.setAttribute("aria-selected", String(selected));
      selectBtn.textContent = tab.title || tab.shell || `Shell ${i + 1}`;
      selectBtn.addEventListener("click", () => controller.selectTerminalTab(tab.key));
      selectBtn.addEventListener("dblclick", () => startInlineRename(tab));

      const renameBtn = doc.createElement("button");
      renameBtn.type = "button";
      renameBtn.className = "rsi-terminal-tab-icon";
      renameBtn.dataset.action = "rename-terminal-tab";
      renameBtn.setAttribute("aria-label", t("terminal.rename"));
      renameBtn.title = t("terminal.rename");
      renameBtn.textContent = "✎";
      renameBtn.addEventListener("click", ev => {
        ev.stopPropagation();
        startInlineRename(tab);
      });

      const closeBtn = doc.createElement("button");
      closeBtn.type = "button";
      closeBtn.className = "rsi-terminal-tab-icon";
      closeBtn.dataset.action = "close-terminal-tab";
      closeBtn.setAttribute("aria-label", t("terminal.closeTab"));
      closeBtn.title = t("terminal.closeTab");
      closeBtn.textContent = "×";
      closeBtn.addEventListener("click", ev => {
        ev.stopPropagation();
        void controller.closeTerminalTab(tab.key);
      });

      item.append(selectBtn, renameBtn, closeBtn);
      tabList.appendChild(item);
    }
  };

  const sync = () => {
    const state = controller.store.getSnapshot();
    const activeTab = state.terminalTabs.find(tab => tab.key === state.activeTerminalKey) ?? null;

    if (lastTerminalOpen !== state.terminalOpen) {
      lastTerminalOpen = state.terminalOpen;
      toggleTermBtn.dataset.action = state.terminalOpen ? "close-terminal" : "open-terminal";
      toggleTermBtn.textContent = t(state.terminalOpen ? "terminal.close" : "terminal.open");
    }
    newTabBtn.disabled = state.terminalTabs.length >= 8;

    renderShellOptions(state.terminalCatalog);
    renderTabs(state.terminalTabs, state.activeTerminalKey);

    // Honest location and OS sandbox badges.
    const locationKind = state.terminalCatalog?.location.kind;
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
      authorityEl.textContent = t(activeTab.hasControl ? "terminal.inControl" : "terminal.readOnly");
      takeoverBtn.hidden = activeTab.hasControl && !activeTab.notice;
      viewport.setReadOnly(!activeTab.hasControl);
      if (activeTab.notice) {
        noticeEl.hidden = false;
        noticeEl.textContent = activeTab.notice;
      } else {
        noticeEl.hidden = true;
        noticeEl.textContent = "";
      }
      const liveScreen = controller.getActiveTerminalScreen();
      if (liveScreen) {
        viewport.setScreen(liveScreen);
      }
      if (state.terminalOutput !== lastExternalOutput) {
        lastExternalOutput = state.terminalOutput;
        if (state.terminalOutput) {
          viewport.reset();
          viewport.writeText(state.terminalOutput.replace(/\r?\n/g, "\r\n"));
          viewport.flush();
        }
      }
    } else {
      authorityEl.hidden = true;
      takeoverBtn.hidden = true;
      noticeEl.hidden = true;
      noticeEl.textContent = "";
      viewport.setReadOnly(false);
      // Support synthetic test state updates when no live PTY tab is attached.
      if (state.terminalOutput !== lastExternalOutput) {
        lastExternalOutput = state.terminalOutput;
        viewport.reset();
        if (state.terminalOutput) {
          viewport.writeText(state.terminalOutput.replace(/\r?\n/g, "\r\n"));
        }
        viewport.flush();
      }
    }
  };

  const unsubScreen = controller.onTerminalScreenPaint(() => {
    const liveScreen = controller.getActiveTerminalScreen();
    if (liveScreen) {
      viewport.setScreen(liveScreen);
    }
  });

  if (controller.store.getSnapshot().activeSessionId) {
    void controller.refreshTerminalCatalog();
  }
  sync();

  return {
    sync,
    fit: viewport.measure,
    dispose() {
      unsubScreen();
      viewport.dispose();
    },
  };
}
