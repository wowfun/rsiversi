import { icon } from "../primitives/icon.ts";
import { moveMenuFocus } from "../primitives/menu-navigation.ts";
import { t } from "../kernel/i18n.ts";
import type { WorkbenchController } from "../models/session-store.ts";
import type { AgentPresetRow } from "../models/setup-store.ts";

export function agentPresetPicker(doc: Document, controller: WorkbenchController) {
  const button = doc.createElement("button");
  button.type = "button";
  button.className = "rsi-btn-ghost rsi-preset-trigger";
  button.dataset.action = "choose-agent-preset";
  const title = doc.createElement("span");
  button.append(icon(doc,"presets"), title, icon(doc,"chevron-down"));
  const menu = doc.createElement("div");
  menu.className = "rsi-preset-menu";
  menu.popover = "auto";
  menu.setAttribute("role", "group");
  menu.onkeydown = moveMenuFocus;
  button.popoverTargetElement = menu;
  let read: AbortController | undefined;

  function sync() {
    if (menu.matches(":popover-open")) menu.hidePopover();
    const state = controller.store.getSnapshot();
    button.hidden = Boolean(state.activeSessionId) || (!state.draft.preset && !controller.setup.store.getSnapshot().allowed);
    title.textContent = state.draft.preset?.name ?? state.draft.preset?.id ?? t("preset.default");
    button.setAttribute("aria-label", t("preset.choose") + " · " + title.textContent);
    menu.setAttribute("aria-label", t("preset.choose"));
  }

  menu.addEventListener("beforetoggle", async event => {
    read?.abort();
    if (event.newState === "closed") return;
    const request = new AbortController();
    read = request;
    const draft = controller.store.getSnapshot().draft;
    function choice(row: AgentPresetRow | null) {
      const item = doc.createElement("button");
      item.type = "button";
      item.className = "rsi-btn-ghost";
      item.dataset.preset = row?.id ?? "";
      item.textContent = row ? row.name ?? row.id : t("preset.default");
      item.setAttribute("aria-pressed", String((row?.id ?? null) === (draft.preset?.id ?? null)));
      if (row?.broken) {
        item.disabled = true;
        item.append(" · " + row.broken);
      } else if (row?.description) {
        item.setAttribute("aria-label", item.textContent);
        item.setAttribute("aria-description", row.description);
        const detail = doc.createElement("small");
        detail.textContent = row.description;
        item.append(detail);
      }
      item.addEventListener("click", () => {
        draft.preset = row ? {id: row.id, name: row.name} : null;
        sync();
        button.focus();
      });
      return item;
    }
    const followDefault = choice(null);
    followDefault.autofocus = true;
    menu.replaceChildren(followDefault);
    if (!controller.setup.store.getSnapshot().allowed) return;
    const status = doc.createElement("div");
    status.setAttribute("role", "status");
    status.textContent = t("preset.loading");
    menu.append(status);
    try {
      const { presets, default: current } = await controller.setup.readAgentPresets(request.signal);
      if (request.signal.aborted) return;
      let selected: HTMLButtonElement | undefined;
      for (const row of presets) {
        if (row.id === current) followDefault.append(" · " + (row.name ?? row.id));
        const item = choice(row);
        menu.append(item);
        if (row.id === draft.preset?.id && !item.disabled) selected = item;
      }
      status.remove();
      if (doc.activeElement === followDefault) selected?.focus();
    } catch (error) {
      if (!request.signal.aborted) status.textContent = error instanceof Error ? error.message : String(error);
    }
  });
  menu.addEventListener("toggle", event => {
    if (event.newState === "closed") menu.replaceChildren();
  });

  sync();
  return { button, menu, sync };
}
