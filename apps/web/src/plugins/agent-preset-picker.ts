import { buttonTip } from "../primitives/button-tip.ts";
import { icon } from "../primitives/icon.ts";
import { moveMenuFocus } from "../primitives/menu-navigation.ts";
import { localeStore, presetName, t } from "../kernel/i18n.ts";
import type { ReadableStore } from "../kernel/store.ts";
import { sameCommandRevision, type SessionPreset, type WorkbenchController } from "../models/session-store.ts";
import { modeLabel, visibleModes, type AgentPresetRow, type PresetRoster } from "../models/setup-store.ts";
import type { SlotAuthorityHandle } from "../kernel/slots.ts";

export function mountPresetLabel(
  host: HTMLElement,
  preset: ReadableStore<SessionPreset | null>,
  roster: ReadableStore<PresetRoster | null>,
) {
  const doc = host.ownerDocument;
  const name = doc.createElement("span");
  const badge = doc.createElement("button");
  badge.className = "rsi-btn-ghost rsi-fixed-preset";
  badge.type = "button";
  badge.append(icon(doc, "presets"), name);
  const tip = buttonTip(badge, "rsi-mode-tip", 500);
  host.append(badge, tip);
  function update() {
    const current = preset.getSnapshot();
    const id = current?.revision ? null : current?.preset_id;
    host.hidden = !id;
    if (!id) {
      tip.hidePopover();
      return;
    }
    const entry = roster.getSnapshot()?.presets.find(row => row.id === id);
    const mode = entry && modeLabel(entry);
    name.textContent = mode?.name ?? (entry ? id : presetName(id));
    const hint = mode?.description || t("preset.headerHint");
    tip.textContent = name.textContent + "\n" + hint;
    badge.setAttribute("aria-label", t("preset.choose") + " · " + name.textContent);
    badge.setAttribute("aria-description", hint);
  }
  update();
  const unsubscribe = preset.subscribe(update);
  const stopRoster = roster.subscribe(update);
  const unlocalize = localeStore.subscribe(update);
  return () => { unsubscribe(); stopRoster(); unlocalize(); };
}

export function agentPresetPicker(doc: Document, controller: WorkbenchController,
  card: HTMLElement, editor: HTMLElement & {readonly value:string}, owner?: SlotAuthorityHandle) {
  const composer = doc.createElement("div");
  composer.className = "rsi-composer-preset";
  composer.hidden = true;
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

  type Binding = {target:string; read:AbortController; view?:SessionPreset; pending?:Promise<unknown>};
  let binding: Binding | undefined;
  let visible = false;
  let projected: {target:string; view:SessionPreset} | undefined;
  let tip: {notice:HTMLElement; localize():void} | undefined;
  const {setup, preferences} = controller;
  let chat = preferences.store.getSnapshot().chat_enabled;
  let options: AgentPresetRow[] = [];
  let unavailable = false;
  let dismissed: boolean | undefined;
  const yielded = new WeakSet<object>();
  const tipKey = "rsi.composer.preset.dismissed";
  const outlet = owner?.mountOutlet(element, {visible:false, fallback() {
    bind(true);
    return picker;
  }});
  if (!outlet) element.append(picker);

  function refreshOptions() {
    const roster = setup.presetRoster.getSnapshot();
    options = roster ? visibleModes(roster, "picker", chat) : [];
    unavailable = false;
    if (visible || binding) label();
    if (menu.matches(":popover-open")) {
      if (roster && !button.hidden && menu.querySelector("[role=status]")) showChoices(roster);
      else menu.hidePopover();
    }
    if (!composer.hidden) offerTip();
  }
  const stopCatalog = setup.presetRoster.subscribe(refreshOptions);
  const stopLocale = localeStore.subscribe(() => {
    tip?.localize();
    refreshOptions();
  });
  const stopPreferences = preferences.store.subscribe(() => {
    const enabled = preferences.store.getSnapshot().chat_enabled;
    if (chat === enabled) return;
    chat = enabled;
    refreshOptions();
  });
  refreshOptions();

  function label() {
    const {activeSessionId, draft} = controller.store.getSnapshot();
    const selected = binding?.view;
    const roster = setup.presetRoster.getSnapshot();
    const current = selected?.preset_id ?? draft.preset?.id ?? roster?.default;
    const hidden = !setup.store.getSnapshot().allowed || (!!activeSessionId && !selected?.revision)
      || (roster ? !options.length : visible && !unavailable)
      || (options.length === 1 && options[0]!.id === current);
    if (hidden && picker.contains(doc.activeElement)) editor.focus();
    button.hidden = hidden;
    const mode = options.find(row => row.id === current)
      ?? (draft.preset?.id === current && draft.preset?.source !== "system" ? draft.preset : null);
    title.textContent = mode ? mode.name ?? mode.id : current ? presetName(current) : t("preset.default");
    button.title = title.textContent;
    button.setAttribute("aria-label", t("preset.choose") + " · " + title.textContent);
    menu.setAttribute("aria-label", t("preset.choose"));
  }

  function report(error: unknown) {
    controller.store.setState(s => ({...s, lastError:error instanceof Error ? error.message : String(error)}));
  }

  function project(target?: string, view?: SessionPreset | null) {
    if (!view?.revision && !projected) return;
    if (projected && projected.target === target && projected.view.preset_id === view?.preset_id &&
        sameCommandRevision(projected.view.revision, view.revision)) return;
    projected = target && view?.revision ? {target,view} : undefined;
    sync();
  }

  function yieldTip() {
    yielded.add(controller.store.getSnapshot().draft);
    hideTip();
  }

  function tipStorage({key, newValue}: StorageEvent) {
    if (key === tipKey && newValue === "1") dismissTip(false);
  }

  function dismissTip(save: boolean) {
    if (dismissed) return;
    dismissed = true;
    doc.defaultView?.removeEventListener("storage", tipStorage);
    editor.removeEventListener("input", yieldTip);
    if (save) {
      try { doc.defaultView?.localStorage.setItem(tipKey,"1"); } catch { /* This window still remembers. */ }
    }
    hideTip();
  }

  function hideTip() {
    if (tip?.notice.contains(doc.activeElement)) (button.hidden ? editor : button).focus();
    tip?.notice.remove();
    tip = undefined;
  }

  function offerTip() {
    if (dismissed || yielded.has(controller.store.getSnapshot().draft) || editor.value) return;
    if (!["ptc","chat"].every(id => options.some(row => row.id === id && row.source === "system"))) {
      hideTip();
      return;
    }
    if (dismissed === undefined) {
      dismissed = false;
      try {
        if (doc.defaultView?.localStorage.getItem(tipKey) === "1") return dismissTip(false);
        doc.defaultView?.addEventListener("storage", tipStorage);
      } catch { /* Use memory. */ }
    }
    if (tip) return;
    const notice = doc.createElement("div");
    notice.className = "rsi-preset-notice";
    notice.setAttribute("role","note");
    const title = doc.createElement("strong");
    const body = doc.createElement("span");
    const close = doc.createElement("button");
    close.type = "button";
    close.className = "rsi-btn-ghost";
    function localize() {
      title.textContent = t("preset.tip");
      body.textContent = t("preset.tipBody");
      close.setAttribute("aria-label",t("settings.close"));
    }
    localize();
    close.append(icon(doc,"close"));
    close.onclick = event => { event.stopPropagation(); dismissTip(true); button.focus(); };
    notice.onclick = () => { yieldTip(); editor.focus(); };
    notice.onkeydown = event => {
      if (event.key !== "Escape") return;
      event.stopPropagation();
      event.preventDefault();
      close.click();
    };
    notice.append(title,body,close);
    tip = {notice,localize};
    card.prepend(notice);
  }

  function sync(show = visible) {
    const state = controller.store.getSnapshot();
    const queued = !show && projected && projected.target === state.activeSessionId &&
      state.inbox.queue.length && !state.activeSessionRunning &&
      controller.setup.store.getSnapshot().allowed && controller.hostOwner.getSnapshot() ? projected : undefined;
    if (!show && !visible && !queued && composer.hidden) return;
    if (queued && !composer.hidden && binding?.target === queued.target) {
      if (binding.view !== queued.view) {
        menu.hidePopover();
        binding = {...queued,read:binding.read};
        button.disabled = false;
      }
      label();
      return;
    }
    if (menu.matches(":popover-open")) menu.hidePopover();
    if (!composer.hidden) {
      hideTip();
      if (composer.contains(doc.activeElement)) editor.focus();
      composer.hidden = true;
      if (outlet) picker.remove(); else element.append(picker);
      bind(false);
    }
    if (show !== visible) {
      visible = show;
      outlet?.show(show);
      if (show && outlet) return;
    }
    if (queued) {
      binding?.read.abort();
      const read = new AbortController();
      binding = {...queued,read};
      composer.append(picker);
      composer.hidden = false;
      if (!dismissed) editor.addEventListener("input", yieldTip, {once:true,signal:read.signal});
      if (!setup.presetRoster.getSnapshot()) void setup.readAgentPresets().catch(() => {});
      offerTip();
      button.disabled = false;
      label();
    } else bind(visible && picker.parentElement === element);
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
        const current: Binding = {target, read};
        binding = current;
        current.pending = controller.sessionPreset(target, read.signal).then(view => {
          if (read.signal.aborted) return;
          current.view = view;
          label();
        }, error => { if (!read.signal.aborted) report(error); }).finally(() => { current.pending = undefined; });
      }
    }
    if (active) {
      if (setup.store.getSnapshot().allowed && !setup.presetRoster.getSnapshot() && !unavailable &&
          controller.store.getSnapshot().connected) {
        void setup.readAgentPresets().catch(() => { unavailable = true; label(); });
      }
      label();
    }
  }

  async function setBoundPreset(current: Binding, row: AgentPresetRow) {
    if (!current.view?.revision || current.view.preset_id === row.id) return;
    button.disabled = true;
    try {
      const revision = await (current.pending = controller.selectSessionPreset(current.target, row.id, current.view.revision));
      if (row.source === "system" && row.id === "chat") preferences.rememberChat();
      if (current !== binding) return;
      current.view = {preset_id:row.id, revision};
      if (projected?.target === current.target) projected.view = current.view;
      label();
    } catch (error) {
      if (current !== binding) return;
      if (composer.hidden) {
        binding = undefined;
        sync();
      }
      throw error;
    } finally {
      current.pending = undefined;
      if (current === binding) button.disabled = false;
    }
  }

  function captureBlankSelection() {
    const current = binding;
    if (!visible || !current) return;
    return async (row: AgentPresetRow) => {
      if (current.pending) await current.pending.catch(() => {});
      const state = controller.store.getSnapshot();
      if (visible && binding === current && state.activeSessionId === current.target && !state.inbox.queue.length) {
        await setBoundPreset(current, row);
      }
    };
  }

  async function select(row: AgentPresetRow | null) {
    menu.hidePopover();
    const current = binding;
    if (!composer.hidden) dismissTip(true);
    if (!current) {
      controller.store.getSnapshot().draft.preset = row ? {id:row.id, name:row.name, source:row.source} : null;
      label();
    } else if (row) {
      await setBoundPreset(current, row).catch(report);
    }
    if (doc.activeElement === doc.body || doc.activeElement === button) button.focus();
  }

  menu.onbeforetoggle = event => {
    if (event.newState === "closed") {
      if (menu.contains(doc.activeElement)) button.focus();
      menu.replaceChildren();
      return;
    }
    if (!setup.store.getSnapshot().allowed) return event.preventDefault();
    const roster = setup.presetRoster.getSnapshot();
    if (roster) return showChoices(roster);
    const status = doc.createElement("div");
    status.setAttribute("role", "status");
    status.textContent = t("preset.loading");
    menu.append(status);
    void setup.readAgentPresets().catch(error => {
      status.textContent = error instanceof Error ? error.message : String(error);
    });
  };

  function showChoices(roster: PresetRoster) {
    menu.replaceChildren();
    const selectedId = binding?.view?.preset_id ?? controller.store.getSnapshot().draft.preset?.id;
    function choice(row: AgentPresetRow | null) {
      const item = doc.createElement("button");
      item.type = "button";
      item.className = "rsi-btn-ghost";
      item.dataset.preset = row?.id ?? "";
      item.textContent = row ? row.name ?? row.id : t("preset.default");
      item.setAttribute("aria-pressed", String(row?.id === selectedId));
      if (row?.description) {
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
    let followDefault: HTMLButtonElement | undefined;
    let selected: HTMLButtonElement | undefined;
    for (const row of options) {
      if (!binding && row.id === roster.default) {
        followDefault = choice(null);
        followDefault.append(" · " + (row.name ?? row.id));
        menu.prepend(followDefault);
      }
      const item = choice(row);
      menu.append(item);
      if (row.id === selectedId) selected = item;
    }
    const initial = selected ?? followDefault ?? menu.querySelector("button");
    if (initial) {
      initial.autofocus = true;
      if (doc.activeElement === button && menu.matches(":popover-open")) initial.focus();
    }
  }

  return {element, composer, project, sync, captureBlankSelection, dispose() {
    doc.defaultView?.removeEventListener("storage", tipStorage);
    stopCatalog();
    stopPreferences();
    stopLocale();
    projected = undefined;
    sync(false);
    outlet?.dispose();
  }};
}
