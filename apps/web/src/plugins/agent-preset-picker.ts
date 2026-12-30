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
  const tip = doc.createElement("span");
  tip.className = "rsi-mode-tip";
  tip.setAttribute("role","tooltip");
  tip.popover = "auto";
  function show() {
    if (tip.matches(":popover-open")) return;
    const bounds = badge.getBoundingClientRect();
    tip.style.top = bounds.bottom + 4 + "px";
    tip.style.left = Math.max(8, Math.min(bounds.left, doc.documentElement.clientWidth - 308)) + "px";
    tip.showPopover();
  }
  badge.onfocus = badge.onclick = show;
  badge.onblur = () => tip.hidePopover();
  badge.onpointerenter = event => { if (event.pointerType === "mouse") show(); };
  badge.onpointerleave = event => { if (event.pointerType === "mouse") tip.hidePopover(); };
  badge.onkeydown = event => {
    if (event.key === "Escape" && tip.matches(":popover-open")) {
      event.stopPropagation();
      tip.hidePopover();
    }
  };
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

  let opened: AbortController | undefined;
  type Binding = {target:string; read:AbortController; view?:SessionPreset; name?:string; pending?:Promise<unknown>};
  let binding: Binding | undefined;
  let visible = false;
  let projected: {target:string; view:SessionPreset} | undefined;
  let tip: HTMLElement | undefined;
  const {setup, preferences} = controller;
  let chat = preferences.store.getSnapshot().chat_enabled;
  let options: AgentPresetRow[] = [];
  let unavailable = false;
  let dismissed = false;
  const yielded = new WeakSet<object>();
  const tipKey = "rsi.composer.preset.dismissed";
  const outlet = owner?.mountOutlet(element, {visible:false, fallback() {
    bind(true);
    return picker;
  }});
  if (!outlet) element.append(picker);

  function refreshOptions() {
    const roster = setup.presetRoster.getSnapshot();
    options = roster ? visibleModes(roster, chat) : [];
    unavailable = false;
    if (visible || binding) label();
  }
  const stopCatalog = setup.presetRoster.subscribe(refreshOptions);
  const stopLocale = localeStore.subscribe(refreshOptions);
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
    button.hidden = !setup.store.getSnapshot().allowed || (!!activeSessionId && !selected?.revision)
      || (visible && !roster && !unavailable) || (options.length === 1 && options[0]!.id === current);
    title.textContent = binding?.name ?? options.find(row => row.id === current)?.name
      ?? draft.preset?.name ?? (current ? presetName(current) : t("preset.default"));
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

  function yieldTip() { closeTip(false); }

  function closeTip(permanent: boolean) {
    if (dismissed) return;
    if (permanent) {
      dismissed = true;
      editor.removeEventListener("input", yieldTip);
      try { globalThis.localStorage?.setItem(tipKey,"1"); } catch { /* This window still remembers. */ }
    } else if (projected) yielded.add(controller.store.getSnapshot().draft);
    tip?.remove();
    tip = undefined;
  }

  async function offerTip(signal:AbortSignal) {
    const {draft} = controller.store.getSnapshot();
    if (dismissed || yielded.has(draft) || editor.value) return;
    try { dismissed = globalThis.localStorage?.getItem(tipKey) === "1"; } catch { /* Use memory. */ }
    if (dismissed) return;
    editor.addEventListener("input", yieldTip, {once:true,signal});
    await setup.readAgentPresets().catch(() => {}); // Only the menu reports catalog errors.
    if (signal.aborted || dismissed || yielded.has(draft) || editor.value ||
        !["ptc","chat"].every(id => options.some(row => row.id === id && !row.broken))) return;
    const notice = doc.createElement("div");
    notice.className = "rsi-preset-notice";
    notice.setAttribute("role","note");
    const title = doc.createElement("strong");
    title.textContent = t("preset.tip");
    const body = doc.createElement("span");
    body.textContent = t("preset.tipBody");
    const close = doc.createElement("button");
    close.type = "button";
    close.className = "rsi-btn-ghost";
    close.setAttribute("aria-label",t("settings.close"));
    close.append(icon(doc,"close"));
    close.onclick = event => { event.stopPropagation(); closeTip(true); button.focus(); };
    notice.onclick = () => { yieldTip(); editor.focus(); };
    notice.onkeydown = event => {
      if (event.key !== "Escape") return;
      event.stopPropagation();
      event.preventDefault();
      close.click();
    };
    notice.append(title,body,close);
    tip = notice;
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
      if (composer.contains(doc.activeElement)) editor.focus();
      tip?.remove();
      tip = undefined;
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
      void offerTip(read.signal);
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
      current.name = row.source === "system" ? undefined : row.name ?? undefined;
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
    if (!composer.hidden) closeTip(true);
    if (!current) {
      controller.store.getSnapshot().draft.preset = row ? {id:row.id, name:row.name, source:row.source} : null;
      label();
    } else if (row) {
      await setBoundPreset(current, row).catch(report);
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
      const {default: current} = await setup.readAgentPresets();
      if (request.signal.aborted) return;
      let selected: HTMLButtonElement | undefined;
      for (const row of options) {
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

  return {element, composer, project, sync, captureBlankSelection, dispose() {
    stopCatalog();
    stopPreferences();
    stopLocale();
    projected = undefined;
    sync(false);
    outlet?.dispose();
  }};
}
