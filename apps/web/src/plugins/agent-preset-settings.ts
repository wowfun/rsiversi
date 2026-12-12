import { t } from "../kernel/i18n.ts";
import { MuxCallError } from "../kernel/mux-client.ts";
import type { SlotRegistry } from "../kernel/slots.ts";
import { openPresetEditor } from "./agent-preset-editor.ts";
import type { AgentPresetRow, SettingsVersionWire, SetupController } from "../models/setup-store.ts";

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

export function registerPresetSettings(slots: SlotRegistry, setup: SetupController) {
  return slots.forGeneration("rsi.agent-presets", "rsi.agent-presets").register({
    slot: "settings.section", id: "agent-presets", order: 20, title: t("preset.settings"),
    render(host) {
      const doc = host.ownerDocument;
      const pending = new AbortController();
      const heading = doc.createElement("h3");
      heading.className = "rsi-settings-title";
      heading.textContent = t("preset.settings");
      const roster = doc.createElement("ul");
      roster.className = "rsi-preset-roster";
      const notice = doc.createElement("p");
      notice.setAttribute("role", "status");
      notice.textContent = t("preset.loading");
      const field = doc.createElement("label");
      field.className = "rsi-field";
      field.hidden = true;
      const select = doc.createElement("select");
      select.className = "rsi-select";
      field.append(t("preset.future"), select);
      host.append(heading, field, notice, roster);
      let settings: SettingsVersionWire | undefined;

      function showChoice(id: string) {
        if (![...select.options].some(option => option.value === id)) {
          const missing = doc.createElement("option");
          missing.value = missing.textContent = id;
          missing.disabled = true;
          select.append(missing);
        }
        select.value = id;
      }

      select.onchange = async () => {
        if (!settings) return;
        const focused = doc.activeElement === select;
        select.disabled = true;
        notice.hidden = true;
        try {
          settings = await setup.setDefaultPreset(select.value, settings, pending.signal);
        } catch (error) {
          if (pending.signal.aborted) return;
          notice.textContent = saveError(error);
          notice.hidden = false;
          try {
            const current = await setup.readPresetSettings(pending.signal);
            settings = current;
            showChoice(current.value.default);
          } catch {
            settings = undefined;
            select.selectedIndex = -1;
          }
        } finally {
          select.disabled = !settings;
          if (focused && doc.activeElement === doc.body) select.focus();
        }
      };

      async function load(openCopy?: string) {
        const selected = select.value;
        roster.inert = true;
        select.disabled = true;
        notice.hidden = false;
        notice.textContent = t("preset.loading");
        const [catalog, choice] = await Promise.allSettled([
          setup.readAgentPresets(pending.signal),
          openCopy ? undefined : setup.readPresetSettings(pending.signal),
        ]);
        if (pending.signal.aborted) return;
        roster.inert = false;
        if (catalog.status === "rejected") {
          notice.textContent = String(catalog.reason);
          select.disabled = !settings;
          return;
        }
        const {presets} = catalog.value;
        select.replaceChildren();
        roster.replaceChildren();
        field.hidden = !presets.length;
        if (!presets.length) {
          notice.textContent = t("preset.empty");
          return;
        }
        for (const row of presets) appendCard(row, row.id === openCopy);
        if (choice.status === "fulfilled") {
          if (choice.value) settings = choice.value;
          showChoice(choice.value?.value.default ?? selected);
          notice.hidden = true;
        } else {
          settings = undefined;
          select.value = presets.find(row => row.is_default)?.id ?? "";
          notice.textContent = String(choice.reason);
        }
        select.disabled = !settings;
        if (!openCopy && doc.activeElement === doc.body) select.focus();
      }

      function appendCard(row: AgentPresetRow, openCopy: boolean) {
        const card = doc.createElement("li");
        const name = row.name || row.id;
        const label = doc.createElement("strong");
        label.textContent = name;
        card.append(label);
        if (name.toLowerCase() !== row.id) {
          const id = doc.createElement("code");
          id.textContent = row.id;
          card.append(id);
        }
        const option = doc.createElement("option");
        option.value = row.id;
        option.textContent = name;
        option.disabled = Boolean(row.broken);
        select.append(option);
        if (row.description) {
          const info = doc.createElement("p");
          info.textContent = row.description;
          card.append(info);
        }
        let diagnostic: HTMLParagraphElement | undefined;
        if (row.broken) {
          diagnostic = doc.createElement("p");
          diagnostic.textContent = row.broken;
          card.append(diagnostic);
        }
        const view = doc.createElement("button");
        view.type = "button";
        view.className = "rsi-btn";
        view.textContent = t("preset.view");
        view.setAttribute("aria-label", view.textContent + " · " + name);
        function open() {
          openPresetEditor(host, setup, row.id, name, (action, target) => {
            if (action === "refresh") { void load(); return; }
            if (action === "copy") { void load(target); return; }
            if (action === "delete") {
              const selected = select.value === row.id;
              card.remove();
              option.remove();
              if (selected) { void load(); return; }
              select.focus();
            } else {
              diagnostic?.remove();
              option.disabled = false;
            }
            notice.hidden = false;
            notice.textContent = t(action === "edit" ? "preset.saved" : "preset.deleted", {name});
          });
        }
        view.onclick = open;
        card.append(view);
        roster.append(card);
        if (openCopy) {
          view.focus();
          open();
        }
      }

      void load();
      return () => {
        pending.abort();
        host.querySelector<HTMLDialogElement>("dialog[open]")?.close();
      };
    },
  });
}
