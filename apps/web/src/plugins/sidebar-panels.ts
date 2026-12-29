import type { EntryMenu } from "../features/entry-menu.ts";
import { t } from "../kernel/i18n.ts";
import { createSlotRefresh, type RegisteredSlotContribution, type SlotRegistry } from "../kernel/slots.ts";
import { ACTION_CARDS } from "../models/action-decisions.ts";
import { icon, type WorkbenchIcon } from "../primitives/icon.ts";
import { anchorMenu, moveMenuFocus } from "../primitives/menu-navigation.ts";
import { slotList } from "./slot-list.ts";

const PANEL_PINS = "rsi.sidebar.pinnedPanels";
function getUnpinned() {
  try {
    const raw = localStorage.getItem(PANEL_PINS);
    if (raw) {
      const ids = JSON.parse(raw);
      if (Array.isArray(ids) && ids.every(id => typeof id === "string" && id && id !== "plugins")) return new Set<string>(ids);
    }
  } catch { /* The default order also works with storage disabled. */ }
  return new Set<string>();
}

export interface PluginPanel {
  opener: HTMLButtonElement;
  body: RegisteredSlotContribution;
}

export function sidebarPanels(doc: Document, slots: SlotRegistry, openPlugins: () => void, openSchedules: () => void,
  menu: EntryMenu, panelId: string, openPlugin: (panel: PluginPanel) => void, onWithdraw: () => void) {
  const unpinned = getUnpinned();
  const root = doc.createElement("div");
  root.className = "rsi-panel-list";
  const choices = doc.createElement("div");
  choices.className = "rsi-panel-choices";
  choices.setAttribute("role", "menu");
  choices.hidden = true;
  const choicesScroll = doc.createElement("div");
  choicesScroll.className = "rsi-panel-choices-scroll";
  const divider = doc.createElement("hr");
  let content: ReturnType<typeof createMenuContent> | undefined;
  let detachChoices: (() => void) | undefined;
  function isChoicesOpen() {
    return !choices.hidden;
  }
  function closeChoices(focusLauncher = false) {
    if (choices.hidden || !content) return;
    content.restoreMenuFocus();
    choices.hidden = true;
    more.setAttribute("aria-expanded", "false");
    detachChoices?.();
    detachChoices = undefined;
    for (const entry of entries.values()) if (!entry.pinned) entry.sync(undefined);
    content.showActions(undefined);
    choices.remove();
    if (focusLauncher) more.focus({ preventScroll: true });
  }

  function action(id: string, glyph: WorkbenchIcon | HTMLElement, run?: () => void) {
    const button = doc.createElement("button");
    button.type = "button";
    button.className = "rsi-btn-ghost";
    button.dataset.action = id;
    const label = doc.createElement("span");
    label.className = "rsi-panel-label";
    button.append(typeof glyph === "string" ? icon(doc, glyph) : glyph, label);
    if (run) button.onclick = () => {
      closeChoices();
      run();
    };
    return button;
  }
  function label(button: HTMLButtonElement, name: string) {
    button.title = name;
    button.setAttribute("aria-label", name);
    button.children[1]!.textContent = name;
  }
  const {button:plugins, sync:pluginMark} = panel("open-plugins", "plugins", "plugins", openPlugins);
  const more = action("more-panels", "apps-add");
  more.setAttribute("aria-haspopup", "menu");
  more.setAttribute("aria-expanded", "false");
  function createMenuContent() {
    const material = doc.createElement("div");
    material.className = "rsi-menu-material";
    material.setAttribute("aria-hidden", "true");

    const [catalog, draft] = menu("sidebar");
    const browse = action(catalog.id, catalog.icon, catalog.onSelect);
    const create = action(draft.id, draft.icon, draft.onSelect);
    browse.setAttribute("role", "menuitem");
    create.setAttribute("role", "menuitem");
    const contributions = doc.createElement("div");
    function restoreMenuFocus() {
      if (contributions.contains(doc.activeElement)) more.focus();
    }
    const actions = (isActionValid: () => boolean) => ({
      entries: [...entries.values()].map(({id, button, pinned, active}) => ({id, label: button.title, pinned, active})),
      onOpen(id: string) {
        if (isActionValid()) entries.get(id)?.button.click();
      },
      onPinnedChange(id: string, pinned: boolean) {
        if (isActionValid()) setPinned(id, pinned);
      },
      onDismiss() {
        if (!isActionValid()) return;
        // A dialog opened by the same gesture captures its return target immediately.
        restoreMenuFocus();
        // Opening or pinning can still follow dismissal in this gesture.
        queueMicrotask(() => { if (isActionValid()) closeChoices(); });
      },
    });
    const showActions = slotList<true>(contributions, slots, "sidebar.panellist.actions", (item, host) =>
      slots.mountContribution(item, host, `panel-action:${item.pluginId}:${item.id}`, actions, "root"),
      {focusOnRemoval: () => firstChoice().focus()});
    choicesScroll.append(browse, create, contributions);
    choices.append(material, choicesScroll);
    function firstChoice() {
      for (const entry of entries.values()) if (!entry.pinned) return entry.button;
      return browse;
    }
    function localize() {
      label(browse, catalog.label);
      label(create, draft.label);
    }
    localize();
    return { firstChoice, showActions, restoreMenuFocus, localize };
  }
  root.append(plugins, more);
  function panel(command: string, id: string, iconName: WorkbenchIcon, open: () => void) {
    const fallback = icon(doc, iconName);
    const glyph = doc.createElement("span");
    const button = action(command, glyph, open);
    button.setAttribute("aria-controls", panelId);
    glyph.setAttribute("aria-hidden", "true");
    const mark = doc.createElement("span");
    mark.id = "rsi-panel-mark-" + id;
    button.setAttribute("aria-describedby", mark.id);
    button.append(mark);
    let width: boolean | undefined;
    let active: boolean;
    let releaseIcon: (() => void) | undefined;
    let releaseMark: (() => void) | undefined;
    function sync(wide?: boolean) {
      const current = button.getAttribute("aria-current") === "page";
      if (wide === width && (wide === undefined || current === active)) return;
      width = wide;
      active = current;
      releaseIcon?.();
      releaseMark?.();
      if (wide === undefined) {
        releaseIcon = releaseMark = undefined;
        return;
      }
      releaseIcon = slots.mountFactory("sidebar.panel.icon", glyph, {id, size:wide ? 16 : 18, active, fallback});
      releaseMark = slots.mountFactory("sidebar.panel.trailing", mark, {id, wide, active});
    }
    return {button, sync};
  }
  let wide: boolean | undefined;
  function syncMarks() {
    pluginMark(wide);
    for (const entry of entries.values()) entry.sync(entry.pinned ? wide : isChoicesOpen() ? true : undefined);
  }
  choices.addEventListener("keydown", event => {
    if (event.defaultPrevented || event.isComposing || event.keyCode === 229 ||
      event.altKey || event.ctrlKey || event.metaKey) return;
    const key = event.key;
    if (key === "Tab") {
      const item = doc.activeElement;
      if (!(item instanceof HTMLElement) || (!event.shiftKey && item.role !== "menuitem")) return;
      event.preventDefault();
      if (event.shiftKey || item.ariaDisabled === "true") {
        closeChoices(true);
      } else if (!event.repeat) {
        item.click();
      }
      return;
    }
    if (event.shiftKey || (key !== "ArrowDown" && key !== "ArrowUp" && key !== "Home" && key !== "End")) return;
    moveMenuFocus(event, choices.querySelectorAll<HTMLElement>('[role="menuitem"]:not(:disabled)'));
  });
  const anchored = CSS.supports("position-area", "bottom");
  function openChoices() {
    const stopScroll = anchorMenu(more, root.parentElement!, () => closeChoices(true));
    content ??= createMenuContent();
    const host = root.closest("#rsi-navigation") ?? doc.body;
    host.append(choices);
    for (const entry of entries.values()) if (!entry.pinned) entry.sync(true);
    content.showActions(true);
    if (!anchored) {
      const bounds = more.getBoundingClientRect();
      choices.style.setProperty("--panel-top", bounds.bottom + "px");
      choices.style.setProperty("--panel-left", bounds.left + "px");
    }
    choices.hidden = false;
    more.setAttribute("aria-expanded", "true");
    content.firstChoice().focus({ preventScroll: true });
    const onPointerDown = (event: PointerEvent) => {
      const node = event.target as Node | null;
      if (node && (choices.contains(node) || more.contains(node))) return;
      closeChoices(false);
    };
    const onEscape = (event: KeyboardEvent) => {
      if (event.defaultPrevented || event.isComposing || event.keyCode === 229 || event.key !== "Escape") return;
      event.preventDefault();
      event.stopPropagation();
      closeChoices(true);
    };
    doc.addEventListener("pointerdown", onPointerDown, true);
    doc.addEventListener("keydown", onEscape, true);
    detachChoices = () => {
      stopScroll();
      doc.removeEventListener("pointerdown", onPointerDown, true);
      doc.removeEventListener("keydown", onEscape, true);
    };
  }
  more.onclick = () => {
    if (isChoicesOpen()) closeChoices(false);
    else openChoices();
  };

  function launcher(id: string, item?: RegisteredSlotContribution, body?: RegisteredSlotContribution) {
    const row = doc.createElement("div");
    row.className = "rsi-panel-row";
    const command = item ? "panel" : "schedules";
    const {button, sync} = panel("open-" + command, id, item?.icon ?? (item ? "plugins" : "clock"),
      () => body ? openPlugin({opener: button, body}) : openSchedules());
    button.dataset.panelOpen = id;
    const pin = doc.createElement("button");
    pin.type = "button";
    pin.className = "rsi-btn-ghost";
    pin.dataset.action = "pin-" + command;
    pin.dataset.panelPin = id;
    pin.onclick = () => setPinned(id, !entry.pinned);
    row.append(button, pin);
    function rename(name: string) {
      label(button, name);
      const {pinned} = entry;
      const glyph = pinned ? "pin-fill" : "pin";
      if (pin.firstElementChild?.getAttribute("data-icon") !== glyph) pin.replaceChildren(icon(doc, glyph));
      for (const control of [button, pin]) {
        if (pinned) control.removeAttribute("role");
        else control.setAttribute("role", "menuitem");
      }
      pin.title = t(pinned ? "nav.unpinPanel" : "nav.pinPanel", {name});
      pin.setAttribute("aria-label", pin.title);
    }
    const entry = {id, item, body, button, row, rename, sync,
      pinned: item?.pluginId === ACTION_CARDS || !unpinned.has(id),
      get active() { return button.getAttribute("aria-current") === "page"; },
      dispose() {
        button.onclick = pin.onclick = null;
        sync(undefined);
        row.remove();
      },
    };
    if (item?.title) rename(item.title);
    return entry;
  }
  const tasks = launcher("tasks");
  let entries = new Map<string, typeof tasks>();
  function arrange() {
    let pinned: Element = plugins;
    let hidden: Element | null = null;
    for (const entry of entries.values()) {
      const {row} = entry;
      if (entry.pinned) {
        if (pinned.nextElementSibling !== row) pinned.after(row);
        pinned = row;
      } else {
        const next: Element | null = hidden ? hidden.nextElementSibling : choicesScroll.firstElementChild;
        if (next !== row) choicesScroll.insertBefore(row, next);
        hidden = row;
      }
    }
    if (hidden) hidden.after(divider);
    else divider.remove();
    syncMarks();
  }
  function setPinned(id: string, pinning: boolean) {
    const entry = entries.get(id);
    if (!entry || pinning === entry.pinned) return;
    closeChoices(false);
    entry.pinned = pinning;
    if (entry.item?.pluginId !== ACTION_CARDS) {
      if (pinning) unpinned.delete(id);
      else unpinned.add(id);
      try {
        if (unpinned.size) localStorage.setItem(PANEL_PINS, JSON.stringify([...unpinned]));
        else localStorage.removeItem(PANEL_PINS);
      } catch { /* Keep this window's selection. */ }
    }
    entry.rename(entry.button.title);
    arrange();
    (pinning ? entry.button : more).focus();
  }
  const refresh = createSlotRefresh(() => {
    const bodies = slots.contributionsFor("main.panel");
    const next = new Map([[tasks.id, tasks]]);
    let replaced = false;
    for (const item of slots.contributionsFor("sidebar.panellist")) {
      if (!item.title?.trim() || item.id === "plugins" || next.has(item.id)) continue;
      const body = bodies.find(candidate => candidate.key === item.id && candidate.pluginId === item.pluginId &&
        candidate.pluginGenerationId === item.pluginGenerationId);
      if (!body) continue;
      const old = entries.get(item.id);
      if (old?.item === item && old.body === body) {
        next.set(item.id, old);
      } else {
        next.set(item.id, launcher(item.id, item, body));
        replaced = true;
      }
    }
    if (!replaced && next.size === entries.size) return;
    if (isChoicesOpen()) closeChoices(true);
    const previous = entries;
    entries = next;
    for (const entry of previous.values()) {
      if (entry === next.get(entry.id)) continue;
      if (entry.row.contains(doc.activeElement)) more.focus();
      entry.dispose();
      if (entry.active) onWithdraw();
    }
    arrange();
  });
  const stopLaunchers = slots.subscribe("sidebar.panellist", refresh);
  const stopBodies = slots.subscribe("main.panel", refresh);
  refresh();
  function localize() {
    label(plugins, t("nav.plugins"));
    tasks.rename(t("tasks.schedules"));
    label(more, t("nav.morePanels"));
    content?.localize();
    choices.setAttribute("aria-label", more.title);
  }
  localize();
  return {
    root, plugins, schedules: tasks.button, more, localize, syncMarks,
    open(id:string) { entries.get(id)?.button.click(); },
    setLayout(expanded: boolean | undefined) {
      closeChoices(false);
      wide = expanded;
      syncMarks();
    },
    dispose() {
      stopLaunchers();
      stopBodies();
      closeChoices(false);
      more.onclick = plugins.onclick = null;
      pluginMark(undefined);
      for (const entry of entries.values()) entry.dispose();
    },
  };
}

export function mountPluginPanel(slots: SlotRegistry, root: HTMLElement, leading: HTMLElement | null,
  {opener, body}: PluginPanel, close: () => void) {
  const doc = root.ownerDocument;
  const bar = doc.createElement("header");
  bar.className = "rsi-topbar";
  const title = doc.createElement("h1");
  title.id = "rsi-contributed-panel-title";
  title.tabIndex = -1;
  title.textContent = opener.title;
  const back = doc.createElement("button");
  back.type = "button";
  back.className = "rsi-btn-ghost";
  back.title = t("plugins.back");
  back.setAttribute("aria-label", back.title);
  back.append(icon(doc, "close"));
  back.onclick = close;
  if (leading) bar.append(leading);
  bar.append(title, back);
  const host = doc.createElement("div");
  host.className = "rsi-panel-body";
  root.replaceChildren(bar, host);
  title.focus();
  const dispose = slots.mountContribution(body, host, "panel:" + body.key,
    valid => ({close() { if (valid()) close(); }}), "root");
  return {dispose() {
    dispose();
    bar.remove();
    host.remove();
  }};
}
