import { icon } from "../primitives/icon.ts";
import { systemPresetGuide, t } from "../kernel/i18n.ts";
import { MuxCallError } from "../kernel/mux-client.ts";
import type { ReadableStore } from "../kernel/store.ts";
import { isPreviewPreset, requiresCodingTools, type AgentPresetRow, type SettingsVersionWire, type SetupController } from "../models/setup-store.ts";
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
  setup: SetupController,
  preferences: ReadableStore<{coding_tools?:boolean}>,
  actions: {
    captureBlankSelection(): ((row: AgentPresetRow) => Promise<void>) | undefined;
    startCreatorDraft(): void;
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
  host.append(heading, intro, notice, roster);
  let version: SettingsVersionWire;
  let coding = preferences.getSnapshot().coding_tools !== false;

  function message(text = "") {
    notice.hidden = !text;
    notice.textContent = text;
  }

  let selection: Promise<void> | undefined;
  async function choose(row: AgentPresetRow) {
    const sync = actions.captureBlankSelection();
    const alternatives = roster.querySelectorAll<HTMLInputElement | HTMLButtonElement>(
      "input:enabled:not(:checked), [data-action=create-agent-preset]",
    );
    for (const input of alternatives) input.disabled = true;
    roster.setAttribute("aria-busy", "true");
    message();
    try {
      const saved = await setup.setDefaultPreset(row.id, version);
      version = saved;
      if (saved.value.default === row.id && sync) {
        await sync(row).catch(error => message(saveError(error)));
      }
    } catch (error) {
      if (!pending.signal.aborted) await load(undefined, saveError(error));
    } finally {
      for (const input of alternatives) input.disabled = false;
      roster.removeAttribute("aria-busy");
      selection = undefined;
    }
  }

  async function load(openCopy?: string, feedback?: string) {
    roster.disabled = true;
    message(t("preset.loading"));
    try {
      const catalog = await setup.readAgentPresets(pending.signal);
      if (pending.signal.aborted) return;
      version = catalog.version;
      roster.replaceChildren();
      let list: HTMLUListElement | undefined;
      let source: AgentPresetRow["source"] | undefined;
      let trigger: HTMLButtonElement | undefined;
      let preview: AgentPresetRow | undefined;
      let creator = false;
      for (const row of catalog.presets) {
        if (!coding && requiresCodingTools(row)) continue;
        if (isPreviewPreset(row)) { preview = row; continue; }
        if (row.source === "system" && row.id === "creator" && !row.broken) creator = true;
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
      if (creator) {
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
          if (!selection && host.contains(create)) actions.startCreatorDraft();
        };
        roster.append(create);
      }
      if (preview) {
        const group = doc.createElement("h4");
        group.textContent = t("preset.previewGroup");
        const previews = doc.createElement("ul");
        previews.dataset.source = "system";
        roster.append(group, previews);
        appendCard(previews, preview, preview.id === catalog.default);
      }
      const selected = roster.querySelector<HTMLInputElement>("input:checked");
      roster.disabled = false;
      message(feedback ?? (selected ? "" : catalog.presets.length
        ? t("preset.notInstalled", {id: catalog.default}) : t("preset.empty")));
      if (trigger) {
        trigger.focus();
        trigger.click();
      } else if (doc.activeElement === doc.body) {
        (selected?.disabled ? selected.closest("li")?.querySelector("button") : selected)?.focus();
      }
    } catch (error) {
      if (pending.signal.aborted) return;
      roster.replaceChildren();
      message([feedback, String(error)].filter(Boolean).join(" "));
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
    if (row.source === "system" && !row.broken) {
      const builtinTag = doc.createElement("span");
      builtinTag.className = "rsi-preset-builtin";
      builtinTag.textContent = t("preset.builtin");
      builtinTag.setAttribute("aria-hidden", "true");
      identity.append(builtinTag);
    }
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
      editor.value.openPresetEditor(presetDialog(host, name), setup, source.value, async (action, target) => {
        if (selection) {
          await selection;
          if (!pending.signal.aborted) void load(action === "copy" ? target : undefined);
          return;
        }
        if (action === "refresh") { void load(); return; }
        if (action === "copy") { void load(target); return; }
        if (action === "delete") {
          const feedback = t("preset.deleted", {name});
          if (radio.checked) { void load(undefined, feedback); return; }
          card.remove();
          if (!list.childElementCount) {
            if (!list.nextElementSibling?.matches(".rsi-preset-create") || row.source !== "user") {
              list.previousElementSibling?.remove();
            }
            list.remove();
          }
          roster.querySelector<HTMLInputElement>("input:checked")?.focus();
          message(feedback);
        } else {
          diagnostic?.remove();
          card.classList.remove("is-broken");
          radio.disabled = false;
          message(t("preset.saved", {name}));
        }
      }, row.source === "system");
    };
    footer.append(view);
    card.append(label, footer);
    list.append(card);
    return view;
  }

  void load();
  const unsubscribe = preferences.subscribe(() => {
    const enabled = preferences.getSnapshot().coding_tools !== false;
    if (coding !== enabled) { coding = enabled; void load(); }
  });
  return () => {
    unsubscribe();
    pending.abort();
    host.querySelector<HTMLDialogElement>("dialog[open]")?.close();
  };
}
