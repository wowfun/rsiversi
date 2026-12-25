import { icon } from "../primitives/icon.ts";
import { systemPresetGuide, t } from "../kernel/i18n.ts";
import { MuxCallError } from "../kernel/mux-client.ts";
import type { SlotRegistry } from "../kernel/slots.ts";
import type { ReadableStore } from "../kernel/store.ts";
import { requiresCodingTools, type AgentPresetRow, type SettingsVersionWire, type SetupController } from "../models/setup-store.ts";

let presetEditorModulePromise: Promise<typeof import("./agent-preset-editor.ts")> | undefined;
function loadPresetEditorModule() {
  return (presetEditorModulePromise ??= import("./agent-preset-editor.ts"));
}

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
): () => void {
  const doc = host.ownerDocument;
      const pending = new AbortController();
      const heading = doc.createElement("h3");
      heading.className = "rsi-settings-title";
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
      async function choose(radio: HTMLInputElement) {
        const alternatives = roster.querySelectorAll<HTMLInputElement>("input:enabled:not(:checked)");
        for (const input of alternatives) input.disabled = true;
        roster.setAttribute("aria-busy", "true");
        message();
        try {
          version = await setup.setDefaultPreset(radio.value, version, pending.signal);
          for (const input of alternatives) input.disabled = false;
        } catch (error) {
          if (!pending.signal.aborted) await load(undefined, saveError(error));
        } finally {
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
          for (const row of catalog.presets) {
            if (!coding && requiresCodingTools(row)) continue;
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
        const rawName = row.name || row.id;
        const name = row.source === "system" && row.id === "standard" && rawName === "Standard"
          ? "Standard mode"
          : rawName;
        const label = doc.createElement("label");
        const radio = doc.createElement("input");
        radio.type = "radio";
        radio.name = "agent-preset";
        radio.value = row.id;
        radio.disabled = Boolean(row.broken);
        radio.checked = selected;
        radio.onchange = () => { if (host.contains(radio)) selection = choose(radio); };
        const title = doc.createElement("strong");
        title.textContent = name;
        const active = doc.createElement("span");
        active.className = "rsi-preset-active";
        active.textContent = t("preset.active");
        active.setAttribute("aria-hidden", "true");
        radio.setAttribute("aria-label", name);
        label.append(radio, title, active);
        if (row.source === "system" && !row.broken) {
          const builtinTag = doc.createElement("span");
          builtinTag.className = "rsi-preset-builtin";
          builtinTag.textContent = t("preset.builtin");
          builtinTag.setAttribute("aria-hidden", "true");
          label.append(builtinTag);
        }
        const details: string[] = [];
        function describe(element: HTMLElement, kind: string) {
          element.id = "rsi-preset-" + kind + "-" + row.id;
          details.push(element.id);
          label.append(element);
        }
        if (name !== row.id) {
          const id = doc.createElement("code");
          id.textContent = row.id;
          describe(id, "id");
        }
        if (row.description) {
          const info = doc.createElement("span");
          info.className = "rsi-preset-description";
          info.textContent = row.description;
          describe(info, "description");
          radio.onpointerenter = () => {
            radio.title = info.scrollHeight > info.clientHeight ? info.textContent! : "";
          };
        }
        let diagnostic: HTMLSpanElement | undefined;
        if (row.broken) {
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
              void loadPresetEditorModule().then(({ openPresetGuide }) => {
                if (host.contains(help)) openPresetGuide(host, name, guide, page);
              });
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
        view.onclick = () => {
          if (!host.contains(view)) return;
          void loadPresetEditorModule().then(({ openPresetEditor }) => {
            if (!host.contains(view)) return;
            openPresetEditor(host, setup, row.id, name, async (action, target) => {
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
                  list.previousElementSibling?.remove();
                  list.remove();
                }
                roster.querySelector<HTMLInputElement>("input:checked")?.focus();
                message(feedback);
              } else {
                diagnostic?.remove();
                radio.disabled = false;
                message(t("preset.saved", {name}));
              }
            }, row.source === "system");
          });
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

export function registerPresetSettings(slots: SlotRegistry, setup: SetupController, preferences: ReadableStore<{coding_tools?:boolean}>) {
  return slots.forGeneration("rsi.agent-presets", "rsi.agent-presets").register({
    slot: "settings.section", id: "agent-presets", order: 20, title: t("preset.settings"),
    render(host) {
      return mountPresetSettingsSection(host, setup, preferences);
    },
  });
}
