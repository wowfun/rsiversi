import { DesktopBridgeClient } from "../kernel/desktop-bridge.ts";
import { createDockStore, type RightDockTab } from "../kernel/dockkit.ts";
import { localeStore, setLocale, t, type LocaleCode } from "../kernel/i18n.ts";
import { ShortcutRegistry } from "../kernel/shortcuts.ts";
import { SlotRegistry } from "../kernel/slots.ts";
import { themeStore, type ThemePreference } from "../kernel/theme.ts";
import { WorkbenchController, type ConversationEntry } from "../models/session-store.ts";
import { renderSafeMarkdown } from "./markdown.ts";

export interface MountedWorkbench {
  controller: WorkbenchController;
  slots: SlotRegistry;
  bridge: DesktopBridgeClient;
  dispose(): void;
}

function entrySignature(entry: ConversationEntry, viewMode: "chat" | "trajectory", locale: LocaleCode): string {
  return `${locale}|${viewMode}|${entry.role}|${entry.streaming ? 1 : 0}|${entry.rating ?? ""}|${entry.reasoning ?? ""}|${entry.text}`;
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

  const topbar = doc.createElement("header");
  topbar.className = "rsi-topbar";

  const errorBanner = doc.createElement("div");
  errorBanner.className = "rsi-error-banner";
  errorBanner.setAttribute("role", "alert");
  errorBanner.hidden = true;

  const transcript = doc.createElement("section");
  transcript.className = "rsi-transcript";
  transcript.setAttribute("aria-live", "polite");

  const interactionZone = doc.createElement("div");
  interactionZone.className = "rsi-interactions";
  interactionZone.hidden = true;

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
  promptInput.setAttribute("aria-label", "Prompt Input");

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

  const leftComposerActions = doc.createElement("div");
  leftComposerActions.className = "rsi-composer-group";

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

  leftComposerActions.append(attachBtn, sandboxSelect, fileInput);

  const rightComposerActions = doc.createElement("div");
  rightComposerActions.className = "rsi-composer-group";

  const stopBtn = doc.createElement("button");
  stopBtn.type = "button";
  stopBtn.className = "rsi-btn rsi-btn-danger";
  stopBtn.hidden = true;
  stopBtn.addEventListener("click", () => {
    void controller.cancelActiveTurn();
  });

  const sendBtn = doc.createElement("button");
  sendBtn.type = "submit";
  sendBtn.className = "rsi-btn rsi-btn-primary";

  rightComposerActions.append(stopBtn, sendBtn);
  composerControls.append(leftComposerActions, rightComposerActions);
  composerForm.append(attachmentStrip, autocompleteBox, promptInput, composerControls);
  mainArea.append(topbar, errorBanner, transcript, interactionZone, composerForm);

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

  const reconciledEntries = new Map<string, { el: HTMLElement; sig: string }>();
  let emptyPlaceholderEl: HTMLElement | null = null;

  const renderLeftSidebar = () => {
    const state = controller.store.getSnapshot();
    const dockState = dock.store.getSnapshot();
    leftAside.hidden = !dockState.leftOpen;
    if (!dockState.leftOpen) return;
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
    const connBadge = doc.createElement("span");
    connBadge.className = state.connected ? "rsi-status-dot is-online" : "rsi-status-dot";
    connBadge.title = state.connected ? t("status.connected") : t("status.reconnecting");
    brandBar.append(logoImg, brandTitle, connBadge);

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

    const sessionContainer = doc.createElement("div");
    sessionContainer.className = "rsi-session-scroll";
    if (state.sessions.length === 0) {
      const emptyHint = doc.createElement("p");
      emptyHint.className = "rsi-muted-note";
      emptyHint.textContent = t("nav.emptySessions");
      sessionContainer.appendChild(emptyHint);
    } else {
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
      sessionContainer.appendChild(sessionList);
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
      void (async () => {
        let deviceId = controller.mux.deviceId;
        if (!deviceId) {
          try {
            deviceId = (await controller.mux.bootstrapIdentity()).deviceId;
          } catch {
            // Proceed to best-effort logout.
          }
        }
        const headers: Record<string, string> = { "x-rsi-csrf": "1" };
        if (deviceId) {
          headers["x-rsi-expected-device"] = deviceId;
        }
        await fetch("/api/v2/logout", {
          method: "POST",
          credentials: "same-origin",
          headers,
        }).catch(() => {});
        location.replace("/");
      })();
    });

    footer.append(settingsBtn, logoutBtn);
    leftAside.append(brandBar, newBtn, listHeading, sessionContainer, footer);
  };

  const renderTopbarAndComposer = () => {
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

    promptInput.placeholder = t("composer.placeholder");
    attachBtn.textContent =
      state.uploadingCount > 0 ? t("composer.uploading") : t("composer.attach");
    stopBtn.textContent = t("composer.cancel");
    stopBtn.hidden = !state.activeSessionRunning;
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
      const labelSpan = doc.createElement("span");
      labelSpan.textContent = `${att.filename} (${Math.max(1, Math.ceil(att.bytes / 1024))} KiB)`;
      const rmBtn = doc.createElement("button");
      rmBtn.type = "button";
      rmBtn.className = "rsi-chip-remove";
      rmBtn.textContent = "×";
      rmBtn.setAttribute("aria-label", t("composer.removeAttachment", { name: att.filename }));
      rmBtn.addEventListener("click", () => controller.removePendingAttachment(att.media_id));
      chip.append(labelSpan, rmBtn);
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

  const renderErrorBanner = () => {
    const err = controller.store.getSnapshot().lastError;
    errorBanner.replaceChildren();
    if (!err) {
      errorBanner.hidden = true;
      return;
    }
    errorBanner.hidden = false;
    const msg = doc.createElement("span");
    msg.textContent = err;
    const dismissBtn = doc.createElement("button");
    dismissBtn.type = "button";
    dismissBtn.className = "rsi-btn-ghost";
    dismissBtn.textContent = t("status.dismissError");
    dismissBtn.addEventListener("click", () => controller.clearError());
    errorBanner.append(msg, dismissBtn);
  };

  const buildOrUpdateArticle = (
    existing: HTMLElement | null,
    entry: ConversationEntry,
    viewMode: "chat" | "trajectory",
  ): HTMLElement => {
    const article = existing ?? doc.createElement("article");
    article.className = `rsi-entry rsi-entry-${entry.role}`;
    article.dataset.entryId = entry.id;

    // Preserve open `<details>` state if reasoning already exists!
    const prevDetails = article.querySelector("details.rsi-reasoning") as HTMLDetailsElement | null;
    const wasOpen = prevDetails?.open ?? false;
    article.replaceChildren();

    if (entry.reasoning && viewMode === "trajectory") {
      const details = doc.createElement("details");
      details.className = "rsi-reasoning";
      details.open = wasOpen;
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
      upBtn.textContent = `+ ${t("feedback.helpful")}`;
      upBtn.addEventListener("click", () => {
        const next = entry.rating === "positive" ? null : "positive";
        void controller.setMessageFeedback(entry.effectId ?? entry.id, next);
      });

      const downBtn = doc.createElement("button");
      downBtn.type = "button";
      downBtn.className = entry.rating === "negative" ? "rsi-btn-ghost is-active" : "rsi-btn-ghost";
      downBtn.textContent = `− ${t("feedback.unhelpful")}`;
      downBtn.addEventListener("click", () => {
        const next = entry.rating === "negative" ? null : "negative";
        void controller.setMessageFeedback(entry.effectId ?? entry.id, next);
      });
      actions.append(upBtn, downBtn);
      article.appendChild(actions);
    }

    return article;
  };

  const renderTranscript = () => {
    const state = controller.store.getSnapshot();
    const locale = localeStore.getSnapshot();
    const nearBottom =
      transcript.scrollHeight - transcript.scrollTop - transcript.clientHeight <= 48;

    const visibleEntries =
      state.viewMode === "chat" ? state.entries.filter(e => e.role !== "tool") : state.entries;

    if (visibleEntries.length === 0) {
      for (const [, rec] of reconciledEntries) {
        rec.el.remove();
      }
      reconciledEntries.clear();
      if (!emptyPlaceholderEl) {
        emptyPlaceholderEl = doc.createElement("div");
        emptyPlaceholderEl.className = "rsi-empty-state";
      }
      emptyPlaceholderEl.replaceChildren();
      const h2 = doc.createElement("h2");
      h2.textContent = t("empty.heading", { workspace: state.activeWorkspace });
      const p = doc.createElement("p");
      p.textContent = t("empty.hint");
      emptyPlaceholderEl.append(h2, p);
      if (emptyPlaceholderEl.parentElement !== transcript) {
        transcript.appendChild(emptyPlaceholderEl);
      }
      return;
    }

    if (emptyPlaceholderEl?.parentElement === transcript) {
      emptyPlaceholderEl.remove();
    }

    const activeIds = new Set(visibleEntries.map(e => e.id));
    for (const [id, rec] of reconciledEntries) {
      if (!activeIds.has(id)) {
        rec.el.remove();
        reconciledEntries.delete(id);
      }
    }

    let cursor: ChildNode | null = transcript.firstChild;
    for (const entry of visibleEntries) {
      const sig = entrySignature(entry, state.viewMode, locale);
      const existing = reconciledEntries.get(entry.id);
      let el: HTMLElement;
      if (existing) {
        el = existing.el;
        if (existing.sig !== sig) {
          buildOrUpdateArticle(el, entry, state.viewMode);
          existing.sig = sig;
        }
      } else {
        el = buildOrUpdateArticle(null, entry, state.viewMode);
        reconciledEntries.set(entry.id, { el, sig });
      }
      if (el !== cursor) {
        transcript.insertBefore(el, cursor);
      } else {
        cursor = cursor.nextSibling;
      }
    }

    if (nearBottom) {
      transcript.scrollTop = transcript.scrollHeight;
    }
  };

  const renderInteractions = () => {
    const { approvals, questions } = controller.store.getSnapshot();
    interactionZone.replaceChildren();
    if (approvals.length === 0 && questions.length === 0) {
      interactionZone.hidden = true;
      return;
    }
    interactionZone.hidden = false;

    for (const app of approvals) {
      const card = doc.createElement("div");
      card.className = "rsi-interaction-card";
      const title = doc.createElement("strong");
      title.textContent = `${t("approval.title")}: ${app.toolName}`;
      const summary = doc.createElement("p");
      summary.textContent = app.summary;
      const bar = doc.createElement("div");
      bar.className = "rsi-composer-group";
      const allowBtn = doc.createElement("button");
      allowBtn.type = "button";
      allowBtn.className = "rsi-btn rsi-btn-primary";
      allowBtn.textContent = t("approval.approve");
      allowBtn.addEventListener("click", () => void controller.answerApproval(app.id, true));
      const denyBtn = doc.createElement("button");
      denyBtn.type = "button";
      denyBtn.className = "rsi-btn rsi-btn-danger";
      denyBtn.textContent = t("approval.deny");
      denyBtn.addEventListener("click", () => void controller.answerApproval(app.id, false));
      bar.append(allowBtn, denyBtn);
      card.append(title, summary, bar);
      interactionZone.appendChild(card);
    }

    for (const q of questions) {
      const card = doc.createElement("form");
      card.className = "rsi-interaction-card";
      const title = doc.createElement("strong");
      title.textContent = t("question.title");
      const prompt = doc.createElement("p");
      prompt.textContent = q.prompt;
      const input = doc.createElement("input");
      input.type = "text";
      input.className = "rsi-input";
      input.placeholder = t("question.placeholder");
      input.setAttribute("aria-label", q.prompt);
      const submitBtn = doc.createElement("button");
      submitBtn.type = "submit";
      submitBtn.className = "rsi-btn rsi-btn-primary";
      submitBtn.textContent = t("question.submit");
      card.addEventListener("submit", ev => {
        ev.preventDefault();
        if (input.value.trim()) {
          void controller.answerQuestion(q.id, input.value.trim());
        }
      });
      card.append(title, prompt, input, submitBtn);
      interactionZone.appendChild(card);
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
    closeBtn.setAttribute("aria-label", t("settings.close"));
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

    const snap = controller.store.getSnapshot();
    const dialog = doc.createElement("form");
    dialog.className = "rsi-modal";
    dialog.setAttribute("role", "dialog");
    dialog.setAttribute("aria-modal", "true");
    dialog.setAttribute("aria-label", t("settings.title"));

    const heading = doc.createElement("h2");
    heading.textContent = t("settings.title");

    const securityAlert = doc.createElement("p");
    securityAlert.className = "rsi-security-banner";
    securityAlert.textContent = t("settings.securityNotice");

    const makeField = (id: string, labelText: string, control: HTMLElement) => {
      const wrap = doc.createElement("div");
      wrap.className = "rsi-field";
      const lbl = doc.createElement("label");
      lbl.htmlFor = id;
      lbl.textContent = labelText;
      control.id = id;
      wrap.append(lbl, control);
      return wrap;
    };

    const langSelect = doc.createElement("select");
    langSelect.className = "rsi-select";
    for (const code of ["en", "zh-CN"] as LocaleCode[]) {
      const opt = doc.createElement("option");
      opt.value = code;
      opt.textContent = code === "zh-CN" ? "简体中文 (zh-CN)" : "English (en)";
      opt.selected = localeStore.getSnapshot() === code;
      langSelect.appendChild(opt);
    }
    langSelect.addEventListener("change", () => {
      setLocale(langSelect.value as LocaleCode);
      renderSettingsModal();
    });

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
    nodeInput.value = snap.nodeExecutablePath;

    const bundlesInput = doc.createElement("input");
    bundlesInput.type = "text";
    bundlesInput.className = "rsi-input";
    bundlesInput.placeholder = "pkg.alpha, pkg.beta";
    bundlesInput.value = snap.enabledPluginBundles.join(", ");

    const btnRow = doc.createElement("div");
    btnRow.className = "rsi-modal-actions";

    const closeBtn = doc.createElement("button");
    closeBtn.type = "button";
    closeBtn.className = "rsi-btn";
    closeBtn.textContent = t("settings.close");
    closeBtn.addEventListener("click", () => {
      settingsOpen = false;
      renderSettingsModal();
    });

    const saveBtn = doc.createElement("button");
    saveBtn.type = "submit";
    saveBtn.className = "rsi-btn rsi-btn-primary";
    saveBtn.textContent = t("settings.save");

    dialog.addEventListener("submit", ev => {
      ev.preventDefault();
      const bundles = bundlesInput.value
        .split(",")
        .map(s => s.trim())
        .filter(Boolean);
      void controller.savePluginHostConfiguration(nodeInput.value, bundles);
      settingsOpen = false;
      renderSettingsModal();
    });

    btnRow.append(closeBtn, saveBtn);
    dialog.append(
      heading,
      securityAlert,
      makeField("rsi-setting-lang", t("settings.language"), langSelect),
      makeField("rsi-setting-theme", t("settings.theme"), themeSelect),
      makeField("rsi-setting-node", t("settings.nodeRuntime"), nodeInput),
      makeField("rsi-setting-bundles", t("settings.pluginHost"), bundlesInput),
      btnRow,
    );
    settingsModal.appendChild(dialog);
  };

  let prevModel = controller.store.getSnapshot();
  let prevDock = dock.store.getSnapshot();

  const unsubModel = controller.store.subscribe(() => {
    const next = controller.store.getSnapshot();
    if (
      next.sessions !== prevModel.sessions ||
      next.activeSessionId !== prevModel.activeSessionId ||
      next.connected !== prevModel.connected
    ) {
      renderLeftSidebar();
    }
    if (
      next.viewMode !== prevModel.viewMode ||
      next.sandboxMode !== prevModel.sandboxMode ||
      next.uploadingCount !== prevModel.uploadingCount ||
      next.activeSessionRunning !== prevModel.activeSessionRunning ||
      next.pendingAttachments !== prevModel.pendingAttachments ||
      next.autocompleteSuggestions !== prevModel.autocompleteSuggestions
    ) {
      renderTopbarAndComposer();
    }
    if (next.lastError !== prevModel.lastError) {
      renderErrorBanner();
    }
    if (
      next.entries !== prevModel.entries ||
      next.viewMode !== prevModel.viewMode ||
      next.activeWorkspace !== prevModel.activeWorkspace
    ) {
      renderTranscript();
    }
    if (next.approvals !== prevModel.approvals || next.questions !== prevModel.questions) {
      renderInteractions();
    }
    if (
      next.workspaceFiles !== prevModel.workspaceFiles ||
      next.reviewStatus !== prevModel.reviewStatus ||
      next.reviewFile !== prevModel.reviewFile ||
      next.reviewHunks !== prevModel.reviewHunks ||
      next.terminalOutput !== prevModel.terminalOutput
    ) {
      renderRightDock();
    }
    prevModel = next;
  });

  const unsubDock = dock.store.subscribe(() => {
    const next = dock.store.getSnapshot();
    if (next.leftOpen !== prevDock.leftOpen) {
      renderLeftSidebar();
    }
    if (next.rightOpen !== prevDock.rightOpen || next.rightTab !== prevDock.rightTab) {
      renderTopbarAndComposer();
      renderRightDock();
    }
    prevDock = next;
  });

  const unsubLocale = localeStore.subscribe(() => {
    renderLeftSidebar();
    renderTopbarAndComposer();
    renderErrorBanner();
    renderTranscript();
    renderInteractions();
    renderRightDock();
    if (settingsOpen) renderSettingsModal();
  });

  const unsubTheme = themeStore.subscribe(() => {
    if (settingsOpen) renderSettingsModal();
  });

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

  renderLeftSidebar();
  renderTopbarAndComposer();
  renderErrorBanner();
  renderTranscript();
  renderInteractions();
  renderRightDock();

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
