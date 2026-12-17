// Multi-tab interactive VT100 terminal pane with shell picker, inline tab rename,
// honest Local/SSH & OS sandbox badges, read-only / Take control takeover, and command input.

import { icon } from "../../primitives/icon.ts";
import { t } from "../../kernel/i18n.ts";
import {
  MAX_TERMINAL_TABS,
  type SandboxMode,
  type TerminalCatalogView,
  type TerminalTabView,
  type WorkbenchController,
} from "../../models/session-store.ts";
import { createTerminalViewport, type TerminalViewport } from "./vt100.ts";

export interface TerminalPaneHandle {
  readonly tabBar: HTMLElement;
  readonly shellSelect: HTMLSelectElement;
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
): TerminalPaneHandle {
  const doc = container.ownerDocument;
  container.dataset.terminalPane = "";

  const root = doc.createElement("div");
  root.className = "rsi-terminal-pane";

  const tabBar = doc.createElement("div");
  tabBar.className = "rsi-terminal-tabbar";

  const tabList = doc.createElement("div");
  tabList.className = "rsi-terminal-tabs";
  tabList.setAttribute("role", "group");
  tabList.setAttribute("aria-label", t("dock.terminal"));

  const tabActions = doc.createElement("div");
  tabActions.className = "rsi-terminal-actions";

  const newTabBtn = doc.createElement("button");
  newTabBtn.type = "button";
  newTabBtn.className = "rsi-btn-ghost rsi-terminal-new";
  newTabBtn.setAttribute("aria-label", t("terminal.newTab"));
  newTabBtn.title = t("terminal.newTab");
  newTabBtn.append(icon(doc, "add"));

  const shellSelect = doc.createElement("select");
  shellSelect.className = "rsi-select rsi-terminal-shell-select";
  shellSelect.name = "terminal-shell";
  shellSelect.setAttribute("aria-label", t("terminal.chooseShell"));
  shellSelect.hidden = true;

  tabActions.append(shellSelect, newTabBtn);
  tabBar.append(tabList, tabActions);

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
    label: t("dock.terminal"),
    inputHint: t("terminal.leave"),
    onInput: bytes => {
      void controller.sendTerminalBytes(bytes);
    },
    onResize: (cols, rows) => {
      void controller.resizeTerminal(cols, rows);
    },
  });

  const cmdForm = doc.createElement("form");
  cmdForm.className = "rsi-terminal-form";
  const commandField = () => {
    const input = doc.createElement("input");
    input.className = "rsi-input";
    input.name = "terminal-command";
    input.autocomplete = "off";
    input.spellcheck = false;
    input.placeholder = t("terminal.placeholder");
    input.setAttribute("aria-label", input.placeholder);
    return input;
  };
  const empty = commandField();
  let cmdInput = empty;
  const runBtn = doc.createElement("button");
  runBtn.type = "submit";
  runBtn.className = "rsi-btn rsi-btn-primary";
  runBtn.textContent = t("terminal.send");
  cmdForm.append(cmdInput, runBtn);
  cmdForm.addEventListener("submit", ev => {
    ev.preventDefault();
    const cmd = cmdInput.value;
    if (cmdInput.readOnly || !cmd.trim()) return;
    cmdInput.value = "";
    void controller.sendTerminalCommand(cmd);
  });

  newTabBtn.addEventListener("click", () => {
    const chosen = shellSelect.hidden ? undefined : shellSelect.value || undefined;
    const size = viewport.measure();
    void controller.openTerminal(size?.cols, size?.rows, { shell: chosen, createNew: true });
  });

  root.append(tabBar, metaBar, noticeEl, viewport.element, cmdForm);
  container.replaceChildren(root);

  let lastCatalog: TerminalCatalogView | null = null;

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
      if (shell.is_default) opt.selected = true;
      shellSelect.appendChild(opt);
    }
  };

  const mountTab = (key: string) => {
    const item = doc.createElement("div");
    item.className = "rsi-terminal-tab";
    item.dataset.terminalTab = key;

    const selectBtn = doc.createElement("button");
    selectBtn.type = "button";
    selectBtn.className = "rsi-terminal-tab-btn";
    selectBtn.addEventListener("click", () => controller.selectTerminalTab(key));

    const renameBtn = doc.createElement("button");
    renameBtn.type = "button";
    renameBtn.className = "rsi-terminal-tab-icon";
    renameBtn.dataset.action = "rename-terminal-tab";
    renameBtn.append(icon(doc, "edit-sm"));

    const closeBtn = doc.createElement("button");
    closeBtn.type = "button";
    closeBtn.className = "rsi-terminal-tab-icon";
    closeBtn.dataset.action = "close-terminal";
    closeBtn.append(icon(doc, "close"));
    closeBtn.addEventListener("click", async () => {
      closeBtn.disabled = true;
      await controller.closeTerminalTab(key);
      closeBtn.disabled = false;
    });

    const rename = () => {
      const input = doc.createElement("input");
      input.type = "text";
      input.className = "rsi-input rsi-terminal-rename-input";
      input.maxLength = 120;
      input.value = selectBtn.textContent;
      input.setAttribute("aria-label", t("terminal.renamePrompt"));
      const finish = (save: boolean) => {
        input.removeEventListener("blur", commit);
        item.replaceChildren(selectBtn, renameBtn, closeBtn);
        const title = input.value.trim();
        if (save && title && title !== selectBtn.textContent) void controller.renameTerminalTab(key, title);
      };
      const commit = () => finish(true);
      input.addEventListener("keydown", event => {
        if (event.isComposing || (event.key !== "Enter" && event.key !== "Escape")) return;
        event.preventDefault();
        finish(event.key === "Enter");
        selectBtn.focus();
      });
      input.addEventListener("blur", commit);
      item.replaceChildren(input);
      input.focus();
      input.select();
    };
    selectBtn.addEventListener("dblclick", rename);
    renameBtn.addEventListener("click", rename);
    item.append(selectBtn, renameBtn, closeBtn);
    tabList.appendChild(item);
    return {
      item,
      command: commandField(),
      sync(title: string, active: boolean) {
        if (selectBtn.textContent !== title) {
          selectBtn.textContent = selectBtn.title = title;
          renameBtn.title = `${t("terminal.rename")} · ${title}`;
          closeBtn.title = `${t("terminal.close")} · ${title}`;
          renameBtn.setAttribute("aria-label", renameBtn.title);
          closeBtn.setAttribute("aria-label", closeBtn.title);
        }
        if (selectBtn.getAttribute("aria-pressed") !== String(active)) {
          selectBtn.setAttribute("aria-pressed", String(active));
          item.classList.toggle("is-active", active);
          if (active) item.scrollIntoView({ block: "nearest", inline: "nearest" });
        }
      },
    };
  };

  const mounted = new Map<string, ReturnType<typeof mountTab>>();
  const renderTabs = (tabs: readonly TerminalTabView[], activeKey: string | null) => {
    for (const [key, tab] of mounted) {
      if (!tabs.some(value => value.key === key)) {
        tab.item.remove();
        mounted.delete(key);
      }
    }
    for (const [i, tab] of tabs.entries()) {
      let view = mounted.get(tab.key);
      if (!view) {
        view = mountTab(tab.key);
        mounted.set(tab.key, view);
      }
      const shell = tab.shell || "Shell";
      view.sync(tab.title || (tabs.length === 1 ? shell : `${shell} ${i + 1}`), tab.key === activeKey);
    }
  };

  const sync = () => {
    const state = controller.store.getSnapshot();
    const activeTab = state.terminalTabs.find(tab => tab.key === state.activeTerminalKey) ?? null;

    newTabBtn.dataset.action = activeTab ? "new-terminal-tab" : "open-terminal";
    newTabBtn.disabled = state.terminalTabs.length >= MAX_TERMINAL_TABS;

    renderShellOptions(state.terminalCatalog);
    renderTabs(state.terminalTabs, state.activeTerminalKey);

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
    const command = activeTab ? mounted.get(activeTab.key)!.command : empty;
    if (cmdInput !== command) {
      cmdInput.replaceWith(command);
      cmdInput = command;
    }
    cmdInput.readOnly = !activeTab?.hasControl;
    runBtn.disabled = cmdInput.readOnly;
    viewport.setScreen(controller.getActiveTerminalScreen(), cmdInput.readOnly);
  };

  const unsubScreen = controller.onTerminalScreenPaint(viewport.schedulePaint);

  if (controller.store.getSnapshot().activeSessionId) {
    void controller.loadTerminalTabs();
  }
  sync();

  return {
    tabBar,
    shellSelect,
    sync,
    fit: viewport.measure,
    dispose() {
      unsubScreen();
      viewport.dispose();
    },
  };
}
