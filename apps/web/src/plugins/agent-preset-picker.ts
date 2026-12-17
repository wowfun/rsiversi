import { icon } from "../primitives/icon.ts";
import { moveMenuFocus } from "../primitives/menu-navigation.ts";
import { localeStore, presetName, t } from "../kernel/i18n.ts";
import type { ReadableStore } from "../kernel/store.ts";
import type { SessionPreset, WorkbenchController } from "../models/session-store.ts";
import type { AgentPresetRow } from "../models/setup-store.ts";
import type { SlotAuthorityHandle } from "../kernel/slots.ts";

export function mountPresetLabel(host: HTMLElement, preset: ReadableStore<string | null>) {
  const doc = host.ownerDocument;
  const name = doc.createElement("span");
  host.className = "rsi-fixed-preset";
  host.setAttribute("role", "note");
  host.append(icon(doc, "presets"), name);
  function update() {
    const id = preset.getSnapshot();
    host.hidden = !id;
    name.textContent = id ? presetName(id) : "";
    host.title = name.textContent;
    host.setAttribute("aria-label", t("preset.choose"));
  }
  update();
  const unsubscribe = preset.subscribe(update);
  const unlocalize = localeStore.subscribe(update);
  return () => { unsubscribe(); unlocalize(); };
}

export function agentPresetPicker(doc: Document, controller: WorkbenchController, owner?: SlotAuthorityHandle) {
  const element = doc.createElement("div");
  element.className = "rsi-preset-seat";
  const picker = doc.createElement("div");
  picker.className = "rsi-preset-picker";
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
  picker.append(button, menu);

  let opened: AbortController | undefined;
  let binding: {target:string; read:AbortController; view?:SessionPreset; name?:string} | undefined;
  let visible = false;
  const outlet = owner?.mountOutlet(element, {visible:false, fallback() {
    bind(true);
    return picker;
  }});
  if (!outlet) element.append(picker);

  function label() {
    const {activeSessionId, draft} = controller.store.getSnapshot();
    button.hidden = activeSessionId ? !binding?.view?.revision : !draft.preset && !controller.setup.store.getSnapshot().allowed;
    const selected = binding?.view;
    title.textContent = selected ? binding?.name ?? presetName(selected.preset_id)
      : draft.preset?.name ?? draft.preset?.id ?? t("preset.default");
    button.title = title.textContent;
    button.setAttribute("aria-label", t("preset.choose") + " · " + title.textContent);
    menu.setAttribute("aria-label", t("preset.choose"));
  }

  function report(error: unknown) {
    controller.store.setState(s => ({...s, lastError:error instanceof Error ? error.message : String(error)}));
  }

  function sync(show = visible) {
    if (!show && !visible) return;
    if (menu.matches(":popover-open")) menu.hidePopover();
    if (show !== visible) {
      visible = show;
      outlet?.show(show);
      if (show && outlet) return;
    }
    bind(visible && picker.parentElement === element);
  }

  function bind(active: boolean) {
    const target = active && controller.setup.store.getSnapshot().allowed && controller.hostOwner.getSnapshot()
      ? controller.store.getSnapshot().activeSessionId : null;
    if (target !== (binding?.target ?? null)) {
      binding?.read.abort();
      binding = undefined;
      button.disabled = false;
      if (target) {
        const read = new AbortController();
        binding = {target, read};
        controller.sessionPreset(target, read.signal).then(view => {
          if (read.signal.aborted) return;
          binding = {target, read, view};
          label();
        }, error => { if (!read.signal.aborted) report(error); });
      }
    }
    if (active) label();
  }

  async function select(row: AgentPresetRow | null) {
    menu.hidePopover();
    const current = binding;
    if (!current) {
      controller.store.getSnapshot().draft.preset = row ? {id:row.id, name:row.name} : null;
      label();
    } else if (row && current.view?.revision && current.view.preset_id !== row.id) {
      button.disabled = true;
      try {
        const revision = await controller.selectSessionPreset(current.target, row.id, current.view.revision);
        if (current !== binding) return;
        current.view = {preset_id:row.id, revision};
        current.name = row.name ?? undefined;
        label();
      } catch (error) {
        if (current !== binding) return;
        binding = undefined;
        sync();
        report(error);
      } finally {
        if (current === binding) button.disabled = false;
      }
    }
    if (doc.activeElement === doc.body || doc.activeElement === button) button.focus();
  }

  menu.addEventListener("beforetoggle", async event => {
    opened?.abort();
    if (event.newState === "closed" && menu.contains(doc.activeElement)) button.focus();
    menu.replaceChildren();
    if (event.newState === "closed") return;
    const request = new AbortController();
    opened = request;
    const selectedId = binding?.view?.preset_id ?? controller.store.getSnapshot().draft.preset?.id;
    function choice(row: AgentPresetRow | null) {
      const item = doc.createElement("button");
      item.type = "button";
      item.className = "rsi-btn-ghost";
      item.dataset.preset = row?.id ?? "";
      item.textContent = row ? row.name ?? row.id : t("preset.default");
      item.setAttribute("aria-pressed", String(row?.id === selectedId));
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
      item.onclick = () => {
        if (item.closest(":popover-open") === menu) void select(row);
      };
      return item;
    }
    const followDefault = binding ? null : choice(null);
    if (followDefault) {
      followDefault.autofocus = true;
      menu.append(followDefault);
    }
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
        if (followDefault && row.id === current) followDefault.append(" · " + (row.name ?? row.id));
        const item = choice(row);
        menu.append(item);
        if (row.id === selectedId && !item.disabled) selected = item;
      }
      status.remove();
      if (doc.activeElement === (followDefault ?? button)) {
        (selected ?? followDefault ?? menu.querySelector("button:enabled"))?.focus();
      }
    } catch (error) {
      if (!request.signal.aborted) status.textContent = error instanceof Error ? error.message : String(error);
    }
  });

  return {element, sync, dispose() { sync(false); outlet?.dispose(); }};
}
