import { preferenceSwitch } from "../primitives/preference-switch.ts";
import { icon } from "../primitives/icon.ts";
import { systemPresetGuide, t } from "../kernel/i18n.ts";
import { MuxCallError } from "../kernel/mux-client.ts";
import type { WorkbenchController } from "../models/session-store.ts";
import { modeLabel, visibleModes, type AgentPresetRow, type PresetRoster } from "../models/setup-store.ts";
import { openPresetGuide, presetDialog } from "./agent-preset-reader.ts";

function saveError(error: unknown) {
  if (error instanceof MuxCallError) {
    const code = (error.detail as {code?:string} | null)?.code;
    if (code === "conflict" || code === "stale_registration" || code === "concurrent_document_change") {
      return t("preset.conflict");
    }
    if (error.kind === "outcome_unknown") return t("preset.unconfirmed");
  }
  return error instanceof Error ? error.message : String(error);
}

export function mountPresetSettingsSection(
  host: HTMLElement,
  {setup, preferences, hostOwner, mux}: WorkbenchController,
  actions: {
    captureBlankSelection(): ((row: AgentPresetRow) => Promise<void>) | undefined;
    startAuthoringDraft(): void;
  },
): () => void {
  const doc = host.ownerDocument;
  const pending = new AbortController();
  const heading = doc.createElement("h3");
  heading.className = "rsi-settings-title rsi-preset-title";
  heading.textContent = t("preset.settings");
  const intro = doc.createElement("p");
  intro.className = "rsi-preset-intro";
  intro.textContent = t("preset.intro");
  const notice = doc.createElement("p");
  notice.setAttribute("role", "status");
  const roster = doc.createElement("fieldset");
  roster.className = "rsi-preset-roster";
  roster.setAttribute("aria-label", t("preset.future"));
  const header = doc.createElement("div");
  header.className = "rsi-mode-heading";
  const builtIn = doc.createElement("h4");
  builtIn.textContent = t("preset.system");
  const advanced = doc.createElement("button");
  advanced.type = "button";
  advanced.className = "rsi-btn-ghost";
  advanced.append(t("preset.advanced"), icon(doc,"chevron-down"));
  advanced.setAttribute("aria-haspopup","dialog");
  const panel = doc.createElement("div");
  panel.className = "rsi-mode-advanced";
  panel.popover = "auto";
  panel.setAttribute("role","dialog");
  panel.setAttribute("aria-label", t("preset.advanced"));
  advanced.popoverTargetElement = panel;
  header.hidden = true;
  header.append(builtIn, advanced, panel);
  host.append(heading, intro, notice, header, roster);
  let catalog: PresetRoster | null = null;
  let chatEnabled: boolean | undefined;

  const chatHint = doc.createElement("small");
  const ownerHint = doc.createElement("small");
  const chat = preferenceSwitch(panel, "preset.enableChat", undefined, chatHint);
  const legacy = preferenceSwitch(panel, "preset.enableLegacy", undefined, ownerHint);
  const chatRow = chat.closest("label")!;
  const legacyRow = legacy.closest("label")!;

  function switches(catalog: PresetRoster) {
    const profile = preferences.store.getSnapshot();
    const isChat = !chatRow.hidden && catalog.default === "chat";
    chatHint.textContent = isChat ? t("preset.chatDefaultHint") : "";
    chat.checked = isChat || profile.chat_enabled === true;
    chat.disabled = !!selection || isChat || !profile.version;
    const owner = hostOwner.getSnapshot();
    ownerHint.textContent = owner === false ? t("common.ownerOnly") : "";
    legacy.checked = catalog.legacy_enabled;
    legacy.disabled = !!selection || !owner;
  }
  chat.onchange = async () => {
    chat.disabled = true;
    await preferences.setChatEnabled(chat.checked);
    sync();
  };
  legacy.onchange = async () => {
    if (!catalog) return;
    chat.disabled = legacy.disabled = true;
    roster.disabled = true;
    try {
      await setup.setLegacy(legacy.checked, catalog.version);
      roster.disabled = false;
      sync();
    } catch (error) {
      if (!pending.signal.aborted && mux.connected) await load(undefined, saveError(error));
    }
  };

  function message(text = "") {
    notice.hidden = !text;
    notice.textContent = text;
  }

  let selection: Promise<void> | undefined;
  async function choose(row: AgentPresetRow) {
    if (!catalog) return;
    const selectBlank = actions.captureBlankSelection();
    chat.disabled = legacy.disabled = true;
    const alternatives = roster.querySelectorAll<HTMLInputElement | HTMLButtonElement>(
      "input:enabled:not(:checked), [data-action=create-agent-preset]",
    );
    for (const input of alternatives) input.disabled = true;
    roster.setAttribute("aria-busy", "true");
    message();
    try {
      const saved = await setup.setDefaultPreset(row.id, catalog.version);
      if (saved?.default !== row.id) return;
      // The checked radio already reflects this edit. Keep its focus and any open guide.
      if (catalog?.presets === saved.presets && (catalog.default !== "chat" || chatEnabled)) catalog = saved;
      if (row.id === "chat" && row.source === "system") preferences.rememberChat();
      if (selectBlank) await selectBlank(row).catch(error => message(saveError(error)));
    } catch (error) {
      if (!pending.signal.aborted && mux.connected) await load(undefined, saveError(error));
    } finally {
      for (const input of alternatives) input.disabled = false;
      roster.removeAttribute("aria-busy");
      selection = undefined;
      sync();
    }
  }

  async function load(openCopy?: string, feedback?: string) {
    chat.disabled = legacy.disabled = true;
    roster.disabled = true;
    message(t("preset.loading"));
    try {
      await setup.readAgentPresets(true);
      if (!pending.signal.aborted) {
        roster.disabled = false;
        render(setup.presetRoster.getSnapshot(), openCopy, feedback);
      }
    } catch (error) {
      if (pending.signal.aborted || !mux.connected) return;
      render(null);
      message([feedback, String(error)].filter(Boolean).join(" "));
    }
  }

  function sync() {
    if (pending.signal.aborted || selection || roster.disabled) return;
    const fresh = setup.presetRoster.getSnapshot();
    if (!fresh) return;
    if (fresh !== catalog || (fresh.default !== "chat" && chatEnabled !== preferences.store.getSnapshot().chat_enabled)) {
      render(fresh);
    } else switches(fresh);
  }

  function render(fresh:PresetRoster | null, openCopy?:string, feedback?:string) {
    catalog = fresh;
    roster.replaceChildren();
    if (!catalog) {
      panel.hidePopover();
      header.hidden = true;
      return;
    }
    chatEnabled = preferences.store.getSnapshot().chat_enabled;
    chatRow.hidden = !catalog.presets.some(row => row.source === "system" && row.id === "chat");
    legacyRow.hidden = !catalog.presets.some(row => row.visibility === "legacy");
    advanced.hidden = chatRow.hidden && legacyRow.hidden;
    if (advanced.hidden) panel.hidePopover();
    switches(catalog);
    let list: HTMLUListElement | undefined;
    let source: AgentPresetRow["source"] | undefined;
    let trigger: HTMLButtonElement | undefined;
    const rows = visibleModes(catalog, "settings", chatEnabled);
    header.hidden = advanced.hidden && !rows.some(row => row.source === "system");
    for (const row of rows) {
      if (!list || row.source !== source) {
        source = row.source;
        if (source !== "system") {
          const group = doc.createElement("h4");
          group.textContent = t("preset." + source);
          roster.append(group);
        }
        list = doc.createElement("ul");
        list.dataset.source = source;
        roster.append(list);
      }
      const view = appendCard(list, row, row.id === catalog.default);
      if (row.id === openCopy) trigger = view;
    }
    if (rows.some(row => row.id === "ptc" && !row.broken)) {
      if (source !== "user") {
        const group = doc.createElement("h4");
        group.textContent = t("preset.user");
        roster.append(group);
      }
      const create = doc.createElement("button");
      create.type = "button";
      create.dataset.action = "create-agent-preset";
      create.className = "rsi-btn-ghost rsi-preset-create";
      create.append(icon(doc, "add"), t("preset.creatorDraft"));
      create.onclick = () => {
        if (!selection && host.contains(create)) actions.startAuthoringDraft();
      };
      roster.append(create);
    }
    const selected = roster.querySelector<HTMLInputElement>("input:checked");
    const current = catalog.default;
    const hidden = !selected && catalog.presets.find(row => row.id === current);
    message(feedback ?? (selected ? "" : hidden ? t("preset.hiddenDefault", {id:modeLabel(hidden).name ?? hidden.id})
      : catalog.presets.length ? t("preset.notInstalled", {id:current}) : t("preset.empty")));
    if (trigger) {
      trigger.focus();
      trigger.click();
    } else if (doc.activeElement === doc.body) {
      (selected?.disabled ? selected.closest("li")?.querySelector("button") : selected)?.focus();
    }
  }

  function appendCard(list: HTMLUListElement, row: AgentPresetRow, selected: boolean) {
    const card = doc.createElement("li");
    const name = row.name || row.id;
    const label = doc.createElement("label");
    const radio = doc.createElement("input");
    radio.type = "radio";
    radio.name = "agent-preset";
    radio.value = row.id;
    radio.disabled = Boolean(row.broken);
    radio.checked = selected;
    radio.onchange = () => {
      if (!host.contains(radio)) return;
      selection = choose(row);
    };
    const identity = doc.createElement("span");
    identity.className = "rsi-preset-identity";
    const title = doc.createElement("strong");
    title.textContent = name;
    const active = doc.createElement("span");
    active.className = "rsi-preset-active";
    active.textContent = t("preset.active");
    active.setAttribute("aria-hidden", "true");
    radio.setAttribute("aria-label", name);
    identity.append(title, active);
    label.append(radio, identity);
    const details: string[] = [];
    function describe(element: HTMLElement, kind: string, container: HTMLElement = label) {
      element.id = "rsi-preset-" + kind + "-" + row.id;
      details.push(element.id);
      container.append(element);
    }
    let id: HTMLElement | undefined;
    if (name !== row.id) {
      id = doc.createElement("code");
      id.textContent = row.id;
      describe(id, "id", identity);
    }
    let info: HTMLElement | undefined;
    if (row.description) {
      info = doc.createElement("span");
      info.className = "rsi-preset-description";
      info.textContent = row.description;
      describe(info, "description");
    }
    radio.onpointerenter = () => {
      let hint = "";
      if (title.scrollWidth > title.clientWidth || id && id.scrollWidth > id.clientWidth) {
        hint = id ? name + " · " + row.id : name;
      }
      if (info && info.scrollHeight > info.clientHeight) hint += (hint ? "\n" : "") + row.description;
      radio.title = hint;
    };
    let diagnostic: HTMLSpanElement | undefined;
    if (row.broken) {
      card.classList.add("is-broken");
      diagnostic = doc.createElement("span");
      diagnostic.className = "rsi-preset-broken";
      diagnostic.textContent = row.broken;
      describe(diagnostic, "diagnostic");
    }
    if (details.length) radio.setAttribute("aria-describedby", details.join(" "));
    const view = doc.createElement("button");
    view.type = "button";
    view.className = "rsi-btn-ghost";
    const footer = doc.createElement("footer");
    const guide = row.source === "system" && !row.broken && systemPresetGuide(row.id);
    if (guide) {
      for (const page of ["details", "usage"] as const) {
        const help = doc.createElement("button");
        help.type = "button";
        help.id = "rsi-preset-" + page + "-" + row.id;
        help.className = "rsi-btn-ghost";
        help.textContent = t("preset." + page);
        help.setAttribute("aria-label", help.textContent + " · " + name);
        help.setAttribute("aria-haspopup", "dialog");
        help.onclick = () => {
          if (!host.contains(help)) return;
          help.focus();
          openPresetGuide(host, name, guide, page);
        };
        footer.append(help);
      }
    }
    view.append(icon(doc, "browse-outline"));
    if (!guide) view.append(t("preset.view"));
    view.id = "rsi-preset-view-" + row.id;
    view.title = t("preset.view");
    view.setAttribute("aria-label", view.title + " · " + name);
    view.setAttribute("aria-haspopup", "dialog");
    view.onclick = async () => {
      if (!host.contains(view) || view.ariaBusy === "true") return;
      view.focus();
      if (doc.activeElement !== view) return;
      view.ariaBusy = "true";
      const request = new AbortController();
      const signal = AbortSignal.any([pending.signal, request.signal]);
      function finish() {
        view.onblur = null;
        view.removeAttribute("aria-busy");
      }
      view.onblur = () => { finish(); request.abort(); };
      const [editor, source] = await Promise.allSettled([
        import("./agent-preset-editor.ts"), setup.readPresetDocument(row.id, signal),
      ]);
      if (signal.aborted) return;
      finish();
      if (!host.contains(view)) return;
      if (editor.status === "rejected") return message(t("nav.panelLoadFailed", {name}));
      if (source.status === "rejected") return message(editor.value.editFailure(source.reason));
      editor.value.openPresetEditor(presetDialog(host, name), setup, source.value, async (action, target, notice) => {
        if (selection) await selection;
        if (pending.signal.aborted) return;
        const feedback = notice ?? t(action === "delete" ? "preset.deleted" : "preset.saved", {name});
        void load(action === "copy" ? target : undefined, feedback);
      }, row.source === "system");
    };
    footer.append(view);
    card.append(label, footer);
    list.append(card);
    return view;
  }

  function connection(connected: boolean) {
    if (connected) void load();
    else {
      render(null);
      message(t("status.reconnecting"));
    }
  }
  connection(mux.connected);
  const stopConnection = mux.onStatusChange(connection);
  const stopOwner = hostOwner.subscribe(sync);
  const stopRoster = setup.presetRoster.subscribe(sync);
  const unsubscribe = preferences.store.subscribe(sync);
  return () => {
    stopConnection();
    stopOwner();
    stopRoster();
    unsubscribe();
    pending.abort();
    host.querySelector<HTMLDialogElement>("dialog[open]")?.close();
  };
}
