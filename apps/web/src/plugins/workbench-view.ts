import { DesktopBridgeClient } from "../kernel/desktop-bridge.ts";
import { createDockStore, type RightDockTab } from "../kernel/dockkit.ts";
import { localeStore, setLocale, t, type LocaleCode } from "../kernel/i18n.ts";
import { ShortcutRegistry } from "../kernel/shortcuts.ts";
import { SlotRegistry } from "../kernel/slots.ts";
import { themeStore, type ThemePreference } from "../kernel/theme.ts";
import { WorkbenchController } from "../models/session-store.ts";
import { renderSafeMarkdown } from "./markdown.ts";

export interface MountedWorkbench {
  controller: WorkbenchController;
  slots: SlotRegistry;
  bridge: DesktopBridgeClient;
  dispose(): void;
}

export function mountWorkbenchApp(
  root: HTMLElement,
  options?: {
    controller?: WorkbenchController;
    slots?: SlotRegistry;
    bridge?: DesktopBridgeClient;
  },
): MountedWorkbench {
  const doc = root.ownerDocument;
  const controller = options?.controller ?? new WorkbenchController();
  const slots = options?.slots ?? new SlotRegistry();
  const bridge = options?.bridge ?? new DesktopBridgeClient();
  const dock = createDockStore(typeof window !== "undefined" ? window.innerWidth : 1440);
  const shortcuts = new ShortcutRegistry();

  let settingsOpen = false;
  let draftText = "";

  const shell = doc.createElement("div");
  shell.className = "rsi-workbench";

  const leftAside = doc.createElement("aside");
  leftAside.className = "rsi-pane-left";
  leftAside.setAttribute("aria-label", "Primary Navigation");

  const mainArea = doc.createElement("main");
  mainArea.className = "rsi-pane-main";

  const rightAside = doc.createElement("aside");
  rightAside.className = "rsi-pane-right";
  rightAside.setAttribute("aria-label", "Workspace Inspector");

  const settingsModal = doc.createElement("div");
  settingsModal.className = "rsi-modal-backdrop";
  settingsModal.hidden = true;

  shell.append(leftAside, mainArea, rightAside, settingsModal);
  root.replaceChildren(shell);

  // Persistent composer DOM so typing never loses focus across state updates.
  const topbar = doc.createElement("header");
  topbar.className = "rsi-topbar";

  const transcript = doc.createElement("section");
  transcript.className = "rsi-transcript";
  transcript.setAttribute("aria-live", "polite");

  const composerForm = doc.createElement("form");
  composerForm.className = "rsi-composer";
  const attachmentStrip = doc.createElement("div");
  attachmentStrip.className = "rsi-attachments";
  const autocompleteBox = doc.createElement("div");
  autocompleteBox.className = "rsi-autocomplete";
  autocompleteBox.hidden = true;

  const promptInput = doc.createElement("textarea");
  promptInput.className = "rsi-composer-input";
  promptInput.rows = 3;
  promptInput.name = "prompt";

  const fileInput = doc.createElement("input");
  fileInput.type = "file";
  fileInput.hidden = true;
  fileInput.addEventListener("change", () => {
    const selected = fileInput.files?.[0];
    if (selected) {
      void controller.attachFile(selected);
      fileInput.value = "";
    }
  });

  const composerControls = doc.createElement("div");
  composerControls.className = "rsi-composer-bar";

  const attachBtn = doc.createElement("button");
  attachBtn.type = "button";
  attachBtn.className = "rsi-btn";
  attachBtn.addEventListener("click", () => fileInput.click());

  const sandboxSelect = doc.createElement("select");
  sandboxSelect.className = "rsi-select";
  sandboxSelect.setAttribute("aria-label", "Sandbox Mode");
  sandboxSelect.addEventListener("change", () => {
    const val = sandboxSelect.value as "read_only" | "workspace_write" | "danger_full_access";
    controller.store.setState(s => ({ ...s, sandboxMode: val }));
  });

  const sendBtn = doc.createElement("button");
  sendBtn.type = "submit";
  sendBtn.className = "rsi-btn rsi-btn-primary";

  composerControls.append(attachBtn, sandboxSelect, fileInput, sendBtn);
  composerForm.append(attachmentStrip, autocompleteBox, promptInput, composerControls);
  mainArea.append(topbar, transcript, composerForm);

  promptInput.addEventListener("input", () => {
    draftText = promptInput.value;
    const atMatch = /(?:^|\s)@([^\s]*)$/.exec(draftText);
    if (atMatch && atMatch[1] !== undefined) {
      void controller.completeFileReference(atMatch[1]);
    } else if (controller.store.getSnapshot().autocompleteSuggestions.length > 0) {
      controller.store.setState(s => ({ ...s, autocompleteSuggestions: [] }));
    }
  });

  composerForm.addEventListener("submit", ev => {
    ev.preventDefault();
    const toSend = promptInput.value;
    promptInput.value = "";
    draftText = "";
    void controller.submitPrompt(toSend);
  });

  const renderLeftSidebar = () => {
    const state = controller.store.getSnapshot();
    const dockState = dock.store.getSnapshot();
    leftAside.hidden = !dockState.leftOpen;
    leftAside.replaceChildren();

    const brandBar = doc.createElement("div");
    brandBar.className = "rsi-brand-bar";
    const logoImg = doc.createElement("img");
    logoImg.src = "/logo.svg";
    logoImg.alt = "";
    logoImg.width = 24;
    logoImg.height = 24;
    const brandTitle = doc.createElement("strong");
    brandTitle.textContent = t("app.title");
    brandBar.append(logoImg, brandTitle);

    const newBtn = doc.createElement("button");
    newBtn.type = "button";
    newBtn.className = "rsi-btn rsi-btn-primary rsi-full";
    newBtn.textContent = `+ ${t("nav.newSession")}`;
    newBtn.addEventListener("click", () => {
      void controller.createSession();
    });

    const listHeading = doc.createElement("h2");
    listHeading.className = "rsi-section-label";
    listHeading.textContent = t("nav.sessions");

    const sessionList = doc.createElement("ul");
    sessionList.className = "rsi-session-list";
    for (const item of state.sessions) {
      const li = doc.createElement("li");
      const btn = doc.createElement("button");
      btn.type = "button";
      btn.className =
        item.sessionId === state.activeSessionId
          ? "rsi-session-item is-active"
          : "rsi-session-item";
      const titleSpan = doc.createElement("span");
      titleSpan.className = "rsi-session-title";
      titleSpan.textContent = item.title;
      btn.appendChild(titleSpan);
      if (item.attention) {
        const badge = doc.createElement("span");
        badge.className = "rsi-badge-attention";
        badge.textContent = t("nav.attention");
        btn.appendChild(badge);
      }
      btn.addEventListener("click", () => {
        slots.setActiveSession(item.sessionId);
        void controller.selectSession(item.sessionId, item.headerKey ?? null);
      });
      li.appendChild(btn);
      sessionList.appendChild(li);
    }

    const footer = doc.createElement("div");
    footer.className = "rsi-sidebar-footer";
    const settingsBtn = doc.createElement("button");
    settingsBtn.type = "button";
    settingsBtn.className = "rsi-btn rsi-full";
    settingsBtn.textContent = t("nav.settings");
    settingsBtn.addEventListener("click", () => {
      settingsOpen = true;
      renderSettingsModal();
    });

    const logoutBtn = doc.createElement("button");
    logoutBtn.type = "button";
    logoutBtn.className = "rsi-btn-ghost rsi-full";
    logoutBtn.textContent = t("nav.disconnect");
    logoutBtn.addEventListener("click", () => {
      void fetch("/api/v2/logout", {
        method: "POST",
        credentials: "same-origin",
        headers: { "x-rsi-csrf": "1" },
      }).then(() => {
        location.replace("/");
      });
    });

    footer.append(settingsBtn, logoutBtn);
    leftAside.append(brandBar, newBtn, listHeading, sessionList, footer);
  };

  const renderMain = () => {
    const state = controller.store.getSnapshot();
    const dockState = dock.store.getSnapshot();

    topbar.replaceChildren();
    const leftToggle = doc.createElement("button");
    leftToggle.type = "button";
    leftToggle.className = "rsi-btn-ghost";
    leftToggle.textContent = "☰";
    leftToggle.setAttribute("aria-label", "Toggle Navigation");
    leftToggle.addEventListener("click", () => dock.toggleLeft());

    const modeGroup = doc.createElement("div");
    modeGroup.className = "rsi-segmented";
    for (const mode of ["chat", "trajectory"] as const) {
      const btn = doc.createElement("button");
      btn.type = "button";
      btn.className = state.viewMode === mode ? "rsi-seg-btn is-active" : "rsi-seg-btn";
      btn.textContent = t(`view.${mode}`);
      btn.addEventListener("click", () => {
        controller.store.setState(s => ({ ...s, viewMode: mode }));
      });
      modeGroup.appendChild(btn);
    }

    const dockToggles = doc.createElement("div");
    dockToggles.className = "rsi-dock-triggers";
    for (const tab of ["files", "review", "terminal", "tasks"] as RightDockTab[]) {
      const btn = doc.createElement("button");
      btn.type = "button";
      btn.className =
        dockState.rightOpen && dockState.rightTab === tab ? "rsi-btn is-active" : "rsi-btn-ghost";
      btn.textContent = t(`dock.${tab}`);
      btn.addEventListener("click", () => {
        dock.toggleRight(tab);
        if (tab === "files") void controller.loadWorkspaceTree();
      });
      dockToggles.appendChild(btn);
    }

    topbar.append(leftToggle, modeGroup, dockToggles);

    // Transcript entries
    transcript.replaceChildren();
    const visibleEntries =
      state.viewMode === "chat" ? state.entries.filter(e => e.role !== "tool") : state.entries;

    for (const entry of visibleEntries) {
      const article = doc.createElement("article");
      article.className = `rsi-entry rsi-entry-${entry.role}`;

      if (entry.reasoning && state.viewMode === "trajectory") {
        const details = doc.createElement("details");
        details.className = "rsi-reasoning";
        const summary = doc.createElement("summary");
        summary.textContent = "Reasoning";
        const pre = doc.createElement("pre");
        pre.textContent = entry.reasoning;
        details.append(summary, pre);
        article.appendChild(details);
      }

      const body = doc.createElement("div");
      body.className = "rsi-entry-body";
      renderSafeMarkdown(body, entry.text, code => {
        void bridge.copyText(code);
      });
      article.appendChild(body);

      if (entry.role === "assistant" && !entry.streaming) {
        const actions = doc.createElement("div");
        actions.className = "rsi-entry-actions";
        const upBtn = doc.createElement("button");
        upBtn.type = "button";
        upBtn.className = entry.rating === "positive" ? "rsi-btn-ghost is-active" : "rsi-btn-ghost";
        upBtn.textContent = `👍 ${t("feedback.helpful")}`;
        upBtn.addEventListener("click", () => {
          const next = entry.rating === "positive" ? null : "positive";
          void controller.setMessageFeedback(entry.effectId ?? entry.id, next);
        });

        const downBtn = doc.createElement("button");
        downBtn.type = "button";
        downBtn.className = entry.rating === "negative" ? "rsi-btn-ghost is-active" : "rsi-btn-ghost";
        downBtn.textContent = `👎 ${t("feedback.unhelpful")}`;
        downBtn.addEventListener("click", () => {
          const next = entry.rating === "negative" ? null : "negative";
          void controller.setMessageFeedback(entry.effectId ?? entry.id, next);
        });
        actions.append(upBtn, downBtn);
        article.appendChild(actions);
      }
      transcript.appendChild(article);
    }

    // Composer localized labels & state
    promptInput.placeholder = t("composer.placeholder");
    attachBtn.textContent =
      state.uploadingCount > 0 ? t("composer.uploading") : t("composer.attach");
    sendBtn.textContent = t("composer.send");

    sandboxSelect.replaceChildren();
    for (const [val, key] of [
      ["read_only", "composer.sandbox.readOnly"],
      ["workspace_write", "composer.sandbox.workspaceWrite"],
      ["danger_full_access", "composer.sandbox.dangerFullAccess"],
    ] as const) {
      const opt = doc.createElement("option");
      opt.value = val;
      opt.textContent = t(key);
      opt.selected = state.sandboxMode === val;
      sandboxSelect.appendChild(opt);
    }

    attachmentStrip.replaceChildren();
    for (const att of state.pendingAttachments) {
      const chip = doc.createElement("span");
      chip.className = "rsi-chip";
      chip.textContent = `${att.filename} (${Math.ceil(att.bytes / 1024)} KiB)`;
      attachmentStrip.appendChild(chip);
    }

    autocompleteBox.replaceChildren();
    if (state.autocompleteSuggestions.length > 0) {
      autocompleteBox.hidden = false;
      for (const path of state.autocompleteSuggestions) {
        const itemBtn = doc.createElement("button");
        itemBtn.type = "button";
        itemBtn.className = "rsi-autocomplete-item";
        itemBtn.textContent = `@${path}`;
        itemBtn.addEventListener("click", () => {
          promptInput.value = promptInput.value.replace(/@([^\s]*)$/, `@${path} `);
          draftText = promptInput.value;
          controller.store.setState(s => ({ ...s, autocompleteSuggestions: [] }));
          promptInput.focus();
        });
        autocompleteBox.appendChild(itemBtn);
      }
    } else {
      autocompleteBox.hidden = true;
    }
  };

  const renderRightDock = () => {
    const state = controller.store.getSnapshot();
    const dockState = dock.store.getSnapshot();
    rightAside.hidden = !dockState.rightOpen;
    rightAside.replaceChildren();
    if (!dockState.rightOpen) return;

    const header = doc.createElement("div");
    header.className = "rsi-dock-header";
    const title = doc.createElement("strong");
    title.textContent = t(`dock.${dockState.rightTab}`);
    const closeBtn = doc.createElement("button");
    closeBtn.type = "button";
    closeBtn.className = "rsi-btn-ghost";
    closeBtn.textContent = "✕";
    closeBtn.addEventListener("click", () => dock.toggleRight());
    header.append(title, closeBtn);

    const content = doc.createElement("div");
    content.className = "rsi-dock-body";

    if (dockState.rightTab === "files") {
      const ul = doc.createElement("ul");
      ul.className = "rsi-file-list";
      for (const f of state.workspaceFiles) {
        const li = doc.createElement("li");
        const btn = doc.createElement("button");
        btn.type = "button";
        btn.className = "rsi-btn-ghost rsi-full";
        btn.textContent = f.kind === "directory" ? `📁 ${f.path}` : `📄 ${f.path}`;
        btn.addEventListener("click", () => {
          if (f.kind === "file") {
            dock.selectRightTab("review");
            void controller.loadDiffReview(f.path);
          }
        });
        li.appendChild(btn);
        ul.appendChild(li);
      }
      content.appendChild(ul);
    } else if (dockState.rightTab === "review") {
      if (state.reviewStatus === "expired") {
        const alert = doc.createElement("p");
        alert.setAttribute("role", "status");
        alert.textContent = t("review.expired");
        content.appendChild(alert);
      } else if (state.reviewHunks.length === 0) {
        const empty = doc.createElement("p");
        empty.textContent = t("review.empty");
        content.appendChild(empty);
      } else {
        for (const hunk of state.reviewHunks) {
          const section = doc.createElement("section");
          section.className = "rsi-diff-hunk";
          const hHeader = doc.createElement("div");
          hHeader.className = "rsi-diff-header";
          hHeader.textContent = hunk.header;
          section.appendChild(hHeader);
          if (hunk.truncation === "line_too_long") {
            const warn = doc.createElement("div");
            warn.className = "rsi-diff-warn";
            warn.textContent = t("review.truncatedLine");
            section.appendChild(warn);
          }
          const pre = doc.createElement("pre");
          pre.className = "rsi-diff-lines";
          for (const line of hunk.lines) {
            const row = doc.createElement("div");
            row.className = `rsi-diff-line rsi-diff-${line.kind}`;
            const prefix = line.kind === "add" ? "+" : line.kind === "del" ? "-" : " ";
            row.textContent = `${prefix}${line.text}`;
            pre.appendChild(row);
          }
          section.appendChild(pre);
          content.appendChild(section);
        }
      }
    } else {
      const pre = doc.createElement("pre");
      pre.className = "rsi-terminal-view";
      pre.textContent = state.terminalOutput || "$ ";
      content.appendChild(pre);
    }

    rightAside.append(header, content);
  };

  const renderSettingsModal = () => {
    settingsModal.hidden = !settingsOpen;
    settingsModal.replaceChildren();
    if (!settingsOpen) return;

    const dialog = doc.createElement("div");
    dialog.className = "rsi-modal";
    dialog.setAttribute("role", "dialog");
    dialog.setAttribute("aria-modal", "true");
    dialog.setAttribute("aria-label", t("settings.title"));

    const heading = doc.createElement("h2");
    heading.textContent = t("settings.title");

    const securityAlert = doc.createElement("p");
    securityAlert.className = "rsi-security-banner";
    securityAlert.textContent = t("settings.securityNotice");

    const langSelect = doc.createElement("select");
    langSelect.className = "rsi-select";
    for (const code of ["en", "zh-CN"] as LocaleCode[]) {
      const opt = doc.createElement("option");
      opt.value = code;
      opt.textContent = code === "zh-CN" ? "简体中文 (zh-CN)" : "English (en)";
      opt.selected = localeStore.getSnapshot() === code;
      langSelect.appendChild(opt);
    }
    langSelect.addEventListener("change", () => setLocale(langSelect.value as LocaleCode));

    const themeSelect = doc.createElement("select");
    themeSelect.className = "rsi-select";
    for (const pref of ["system", "light", "dark"] as ThemePreference[]) {
      const opt = doc.createElement("option");
      opt.value = pref;
      opt.textContent = t(`settings.theme.${pref}`);
      opt.selected = themeStore.getSnapshot().preference === pref;
      themeSelect.appendChild(opt);
    }
    themeSelect.addEventListener("change", () => {
      themeStore.setState(s => ({ ...s, preference: themeSelect.value as ThemePreference }));
    });

    const nodeInput = doc.createElement("input");
    nodeInput.type = "text";
    nodeInput.className = "rsi-input";
    nodeInput.placeholder = "/usr/bin/node";
    nodeInput.value = controller.store.getSnapshot().nodeExecutablePath;

    const closeBtn = doc.createElement("button");
    closeBtn.type = "button";
    closeBtn.className = "rsi-btn rsi-btn-primary";
    closeBtn.textContent = "OK";
    closeBtn.addEventListener("click", () => {
      settingsOpen = false;
      renderSettingsModal();
    });

    dialog.append(heading, securityAlert, langSelect, themeSelect, nodeInput, closeBtn);
    settingsModal.appendChild(dialog);
  };

  const renderAll = () => {
    renderLeftSidebar();
    renderMain();
    renderRightDock();
    renderSettingsModal();
  };

  const unsubModel = controller.store.subscribe(renderAll);
  const unsubDock = dock.store.subscribe(renderAll);
  const unsubLocale = localeStore.subscribe(renderAll);
  const unsubTheme = themeStore.subscribe(renderAll);
  const unsubBridge = bridge.bindLifecycle();

  const unsubKey = (() => {
    if (typeof window === "undefined") return () => {};
    shortcuts.register({
      id: "send-prompt",
      combo: "Mod+Enter",
      allowInInput: true,
      handler: () => composerForm.requestSubmit(),
    });
    shortcuts.register({
      id: "toggle-left",
      combo: "Mod+b",
      handler: () => dock.toggleLeft(),
    });
    shortcuts.register({
      id: "toggle-right",
      combo: "Mod+j",
      handler: () => dock.toggleRight(),
    });
    shortcuts.register({
      id: "close-modal",
      combo: "Escape",
      allowInInput: true,
      handler: () => {
        if (settingsOpen) {
          settingsOpen = false;
          renderSettingsModal();
        }
      },
    });
    const onResize = () => dock.syncViewportWidth(window.innerWidth);
    window.addEventListener("keydown", shortcuts.handleKeyDown);
    window.addEventListener("resize", onResize);
    return () => {
      window.removeEventListener("keydown", shortcuts.handleKeyDown);
      window.removeEventListener("resize", onResize);
    };
  })();

  renderAll();

  return {
    controller,
    slots,
    bridge,
    dispose() {
      unsubKey();
      unsubBridge();
      unsubTheme();
      unsubLocale();
      unsubDock();
      unsubModel();
      controller.dispose();
    },
  };
}
