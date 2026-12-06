import { t } from "../kernel/i18n.ts";
import type { SlotRegistry } from "../kernel/slots.ts";
import type { SetupController } from "../models/setup-store.ts";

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
      host.append(heading, notice, roster);
      let reader: HTMLDialogElement | undefined;

      async function openDocument(id: string, name: string) {
        const dialog = doc.createElement("dialog");
        reader = dialog;
        dialog.className = "rsi-preset-document";
        const title = doc.createElement("h2");
        title.id = "rsi-preset-document-title";
        title.textContent = name + " · TOML";
        dialog.setAttribute("aria-labelledby", title.id);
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

      void setup.readAgentPresets(pending.signal).then(({presets}) => {
        if (pending.signal.aborted) return;
        if (presets.length) notice.remove();
        else notice.textContent = t("preset.empty");
        for (const row of presets) {
          const card = doc.createElement("li");
          const name = row.name || row.id;
          const label = doc.createElement("strong");
          label.textContent = name;
          card.append(label);
          if (name !== row.id) {
            const id = doc.createElement("code");
            id.textContent = row.id;
            card.append(id);
          }
          if (row.is_default) {
            const badge = doc.createElement("span");
            badge.className = "rsi-pill";
            badge.textContent = t("preset.default");
            card.append(badge);
          }
          for (const text of [row.description, row.broken]) {
            if (!text) continue;
            const info = doc.createElement("p");
            info.textContent = text;
            card.append(info);
          }
          if (!row.broken) {
            const view = doc.createElement("button");
            view.type = "button";
            view.className = "rsi-btn";
            view.textContent = t("preset.view");
            view.setAttribute("aria-label", view.textContent + " · " + name);
            view.onclick = () => void openDocument(row.id, name);
            card.append(view);
          }
          roster.append(card);
        }
      }, error => {
        if (!pending.signal.aborted) notice.textContent = error instanceof Error ? error.message : String(error);
      });
      return () => { pending.abort(); reader?.close(); };
    },
  });
}
