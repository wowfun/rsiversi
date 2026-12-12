import { t } from "../kernel/i18n.ts";
import { MuxCallError } from "../kernel/mux-client.ts";
import type { SlotRegistry } from "../kernel/slots.ts";
import type { SettingsVersionWire, SetupController } from "../models/setup-store.ts";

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
      let reader: HTMLDialogElement | undefined;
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

      async function openDocument(id: string, name: string) {
        const dialog = doc.createElement("dialog");
        reader = dialog;
        dialog.className = "rsi-preset-document";
        const title = doc.createElement("h2");
        title.textContent = name + " · TOML";
        dialog.setAttribute("aria-label", title.textContent);
        const close = doc.createElement("button");
        close.type = "button";
        close.autofocus = true;
        close.className = "rsi-btn";
        close.textContent = t("settings.close");
        close.onclick = () => dialog.close();
        const header = doc.createElement("header");
        header.append(title, close);
        const status = doc.createElement("p");
        status.setAttribute("role", "status");
        status.textContent = t("files.loading");
        dialog.append(header, status);
        host.append(dialog);
        const request = new AbortController();
        dialog.onclose = () => {
          request.abort();
          dialog.remove();
          if (reader === dialog) reader = undefined;
        };
        dialog.showModal();
        try {
          const {content} = await setup.readPresetDocument(id, request.signal);
          if (!dialog.open) return;
          const source = doc.createElement("pre");
          source.tabIndex = 0;
          source.textContent = content;
          status.replaceWith(source);
        } catch (error) {
          if (dialog.open) status.textContent = error instanceof Error ? error.message : String(error);
        }
      }

      void Promise.allSettled([setup.readAgentPresets(pending.signal), setup.readPresetSettings(pending.signal)]).then(([catalog, choice]) => {
        if (pending.signal.aborted) return;
        if (catalog.status === "rejected") {
          notice.textContent = String(catalog.reason);
          return;
        }
        const {presets} = catalog.value;
        if (!presets.length) {
          notice.textContent = t("preset.empty");
          return;
        }
        for (const row of presets) {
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
          for (const text of [row.description, row.broken]) {
            if (!text) continue;
            const info = doc.createElement("p");
            info.textContent = text;
            card.append(info);
          }
          const view = doc.createElement("button");
          view.type = "button";
          view.className = "rsi-btn";
          view.textContent = t("preset.view");
          view.setAttribute("aria-label", view.textContent + " · " + name);
          view.onclick = () => void openDocument(row.id, name);
          card.append(view);
          roster.append(card);
        }
        field.hidden = false;
        if (choice.status === "fulfilled") {
          settings = choice.value;
          showChoice(choice.value.value.default);
          notice.hidden = true;
        } else {
          select.disabled = true;
          select.value = presets.find(row => row.is_default)?.id ?? "";
          notice.textContent = String(choice.reason);
        }
      });
      return () => { pending.abort(); reader?.close(); };
    },
  });
}
