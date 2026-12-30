import { icon } from "../primitives/icon.ts";
import { systemPresetGuide, t } from "../kernel/i18n.ts";
import { MuxCallError } from "../kernel/mux-client.ts";
import type { WorkbenchController } from "../models/session-store.ts";
import { visibleModes, type AgentPresetRow, type PresetRoster } from "../models/setup-store.ts";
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
  {setup, preferences, hostOwner}: WorkbenchController,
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
  advanced.hidden = true;
  header.append(heading, advanced, panel);
  host.append(header, intro, notice, roster);
  let catalog: PresetRoster;
  let profile = preferences.store.getSnapshot();

  function modeSwitch(key:string) {
    const label = doc.createElement("label");
    label.className = "rsi-field rsi-preference-switch";
    const name = doc.createElement("span");
    name.className = "rsi-field-text";
    name.textContent = t(key);
    const input = doc.createElement("input");
    input.type = "checkbox";
    input.setAttribute("role", "switch");
    input.setAttribute("aria-label", name.textContent);
    label.append(name, input);
    panel.append(label);
    return input;
  }
  const chat = modeSwitch("preset.enableChat");
  const hint = doc.createElement("small");
  hint.id = "rsi-chat-default-hint";
  hint.textContent = t("preset.chatDefaultHint");
  chat.setAttribute("aria-describedby", hint.id);
  chat.previousElementSibling!.append(hint);
  const legacy = modeSwitch("preset.enableLegacy");

  function switches() {
    if (!catalog) return;
    const isChat = catalog.default === "chat" && catalog.presets.some(row => row.id === "chat" && row.source === "system");
    hint.hidden = !isChat;
    chat.checked = isChat || profile.chat_enabled === true;
    chat.disabled = !!selection || isChat || !profile.version;
    legacy.checked = catalog.legacy_enabled;
    legacy.disabled = !!selection || !hostOwner.getSnapshot();
  }
  chat.onchange = async () => {
    chat.disabled = true;
    await preferences.setChatEnabled(chat.checked);
    switches();
  };
  legacy.onchange = async () => {
    legacy.disabled = true;
    roster.disabled = true;
    try {
      await setup.setLegacy(legacy.checked, catalog.version);
      if (!pending.signal.aborted) render(setup.presetRoster.getSnapshot()!);
    } catch (error) {
      if (!pending.signal.aborted) await load(undefined, saveError(error));
    }
  };

  function message(text = "") {
    notice.hidden = !text;
    notice.textContent = text;
  }

  let selection: Promise<void> | undefined;
  async function choose(row: AgentPresetRow) {
    const sync = actions.captureBlankSelection();
    chat.disabled = legacy.disabled = true;
    const alternatives = roster.querySelectorAll<HTMLInputElement | HTMLButtonElement>(
      "input:enabled:not(:checked), [data-action=create-agent-preset]",
    );
    for (const input of alternatives) input.disabled = true;
    roster.setAttribute("aria-busy", "true");
    message();
    try {
      const saved = await setup.setDefaultPreset(row.id, catalog.version);
      const previous = catalog.default;
      catalog = setup.presetRoster.getSnapshot()!;
      if (saved === "chat" && profile.chat_enabled === undefined) preferences.rememberChat();
      if (saved === row.id && sync) await sync(row).catch(error => message(saveError(error)));
      if (previous === "chat" && !profile.chat_enabled && !pending.signal.aborted) render(catalog);
    } catch (error) {
      if (!pending.signal.aborted) await load(undefined, saveError(error));
    } finally {
      for (const input of alternatives) input.disabled = false;
      roster.removeAttribute("aria-busy");
      selection = undefined;
      switches();
    }
  }

  async function load(openCopy?: string, feedback?: string) {
    roster.disabled = true;
    message(t("preset.loading"));
    try {
      const fresh = await setup.readAgentPresets(true);
      if (!pending.signal.aborted) render(fresh, openCopy, feedback);
    } catch (error) {
      if (pending.signal.aborted) return;
      roster.replaceChildren();
      message([feedback, String(error)].filter(Boolean).join(" "));
    }
  }

  function render(fresh:PresetRoster, openCopy?:string, feedback?:string) {
    catalog = fresh;
    advanced.hidden = false;
    switches();
    roster.replaceChildren();
    let list: HTMLUListElement | undefined;
    let source: AgentPresetRow["source"] | undefined;
    let trigger: HTMLButtonElement | undefined;
    const rows = visibleModes(catalog, profile.chat_enabled);
    for (const row of rows) {
      if (!list || row.source !== source) {
        source = row.source;
        const group = doc.createElement("h4");
        group.textContent = t("preset." + source);
        list = doc.createElement("ul");
        list.dataset.source = source;
        roster.append(group, list);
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
      create.append(icon(doc, "plus"), t("preset.creatorDraft"));
      create.onclick = () => {
        if (!selection && host.contains(create)) actions.startAuthoringDraft();
      };
      roster.append(create);
    }
    const selected = roster.querySelector<HTMLInputElement>("input:checked");
    roster.disabled = false;
    const hidden = !selected && catalog.presets.find(row => row.id === catalog.default);
    message(feedback ?? (selected ? "" : hidden ? t("preset.hiddenDefault", {id:hidden.name ?? hidden.id})
      : catalog.presets.length ? t("preset.notInstalled", {id: catalog.default}) : t("preset.empty")));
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

  void load();
  const stopOwner = hostOwner.subscribe(switches);
  const unsubscribe = preferences.store.subscribe(() => {
    const previous = profile;
    profile = preferences.store.getSnapshot();
    if (catalog && profile.chat_enabled !== previous.chat_enabled && catalog.default !== "chat") render(catalog);
    else switches();
  });
  return () => {
    stopOwner();
    unsubscribe();
    pending.abort();
    host.querySelector<HTMLDialogElement>("dialog[open]")?.close();
  };
}
