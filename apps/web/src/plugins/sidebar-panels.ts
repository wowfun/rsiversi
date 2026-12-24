import { t } from "../kernel/i18n.ts";
import type { SlotRegistry } from "../kernel/slots.ts";
import { icon, type WorkbenchIcon } from "../primitives/icon.ts";
import { slotList } from "./slot-list.ts";

export function sidebarPanels(doc: Document, slots: SlotRegistry, openPlugins: () => void, openSchedules: () => void,
  createPluginDraft: () => void, panelId: string) {
  const root = doc.createElement("div");
  root.className = "rsi-panel-list";
  const choices = doc.createElement("div");
  choices.className = "rsi-panel-choices";
  choices.setAttribute("role", "menu");
  choices.hidden = true;
  const material = doc.createElement("div");
  material.className = "rsi-menu-material";
  material.setAttribute("aria-hidden", "true");

  let detachChoices: (() => void) | undefined;
  function isChoicesOpen() {
    return !choices.hidden;
  }
  function closeChoices(focusLauncher = false) {
    if (choices.hidden) return;
    restoreMenuFocus();
    choices.hidden = true;
    more.setAttribute("aria-expanded", "false");
    detachChoices?.();
    detachChoices = undefined;
    if (reminderRow.parentElement !== root) taskMark(undefined);
    showActions(undefined);
    choicesScroll.remove();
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
  const {button:schedule, sync:taskMark} = panel("open-schedules", "tasks", "clock", openSchedules);
  const more = action("more-panels", "apps-add");
  more.setAttribute("aria-haspopup", "menu");
  more.setAttribute("aria-expanded", "false");
  const browse = action("browse-plugins", "plugins", openPlugins);
  const create = action("draft-plugin", "add", createPluginDraft);
  browse.setAttribute("role", "menuitem");
  create.setAttribute("role", "menuitem");
  const reminderRow = doc.createElement("div");
  reminderRow.className = "rsi-panel-row";
  const pin = doc.createElement("button");
  pin.type = "button";
  pin.className = "rsi-btn-ghost";
  pin.dataset.action = "pin-schedules";
  pin.append(icon(doc, "pin-fill"));
  reminderRow.append(schedule, pin);
  const divider = doc.createElement("hr");
  const contributions = doc.createElement("div");
  function restoreMenuFocus() {
    if (contributions.contains(doc.activeElement)) more.focus();
  }
  const actions = (isActionValid: () => boolean) => ({
    entries: [{
      id: "tasks",
      get label() { return schedule.title; },
      get pinned() { return reminderRow.parentElement === root; },
    }],
    onOpen(id: string) {
      if (id === "tasks" && isActionValid()) {
        closeChoices();
        openSchedules();
      }
    },
    onPinnedChange(id: string, pinned: boolean) {
      if (id === "tasks" && isActionValid() && pinned !== (reminderRow.parentElement === root)) setPinned(pinned);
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
    {focusOnRemoval: () => (schedule.autofocus ? schedule : browse).focus()});
  const choicesScroll = doc.createElement("div");
  choicesScroll.className = "rsi-panel-choices-scroll";
  choicesScroll.append(browse, create, contributions);
  choices.append(material);
  root.append(plugins, reminderRow, more);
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
    taskMark(reminderRow.parentElement === root ? wide : isChoicesOpen() ? true : undefined);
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
    const items = Array.from(choices.querySelectorAll<HTMLElement>('[role="menuitem"]:not(:disabled, [hidden], [hidden] *)'));
    const index = items.indexOf(doc.activeElement as HTMLElement);
    const next = key === "Home" ? 0 : key === "End" ? items.length - 1
      : (index + (key === "ArrowDown" ? 1 : items.length - 1)) % items.length;
    event.preventDefault();
    items[next]!.focus();
  });
  const anchored = CSS.supports("position-area", "bottom");
  function openChoices() {
    const host = root.closest("#rsi-navigation") ?? doc.body;
    if (choices.parentNode !== host) host.append(choices);
    if (!choicesScroll.parentNode) choices.append(choicesScroll);
    if (reminderRow.parentElement !== root) taskMark(true);
    showActions(true);
    if (!anchored) {
      const bounds = more.getBoundingClientRect();
      choices.style.setProperty("--panel-top", bounds.bottom + "px");
      choices.style.setProperty("--panel-left", bounds.left + "px");
    }
    choices.hidden = false;
    more.setAttribute("aria-expanded", "true");
    const target = schedule.autofocus ? schedule : browse;
    target.focus({ preventScroll: true });
    const onPointerDown = (event: PointerEvent) => {
      const node = event.target as Node | null;
      if (node && (choices.contains(node) || more.contains(node))) return;
      closeChoices(false);
    };
    const onEscape = (event: KeyboardEvent) => {
      if (event.defaultPrevented || event.key !== "Escape") return;
      event.preventDefault();
      event.stopPropagation();
      closeChoices(true);
    };
    doc.addEventListener("pointerdown", onPointerDown, true);
    doc.addEventListener("keydown", onEscape, true);
    detachChoices = () => {
      doc.removeEventListener("pointerdown", onPointerDown, true);
      doc.removeEventListener("keydown", onEscape, true);
    };
  }
  more.onclick = () => {
    if (isChoicesOpen()) closeChoices(false);
    else openChoices();
  };

  function labelPin() {
    const pinned = reminderRow.parentElement === root;
    const pinKind = pinned ? "pin-fill" : "pin";
    if (pin.firstElementChild?.getAttribute("data-icon") !== pinKind) {
      pin.replaceChildren(icon(doc, pinKind));
    }
    for (const button of [schedule, pin]) {
      if (pinned) button.removeAttribute("role");
      else button.setAttribute("role", "menuitem");
    }
    const name = t(pinned ? "nav.unpinPanel" : "nav.pinPanel", {name: t("tasks.schedules")});
    pin.title = name;
    pin.setAttribute("aria-label", name);
    browse.autofocus = pinned;
    schedule.autofocus = !pinned;
  }
  function setPinned(pinning: boolean) {
    closeChoices(false);
    if (pinning) {
      divider.remove();
      more.before(reminderRow);
    } else choicesScroll.prepend(reminderRow, divider);
    if (root.parentElement) root.parentElement.scrollLeft = 0;
    labelPin();
    syncMarks();
    (pinning ? schedule : more).focus({ preventScroll: true });
  }
  pin.onclick = () => setPinned(reminderRow.parentElement !== root);
  function localize() {
    label(plugins, t("nav.plugins"));
    label(schedule, t("tasks.schedules"));
    label(more, t("nav.morePanels"));
    label(browse, t("nav.browsePlugins"));
    label(create, t("nav.createPlugin"));
    choices.setAttribute("aria-label", more.title);
    labelPin();
  }
  localize();
  return {
    root, plugins, schedules: schedule, more, localize, syncMarks,
    setLayout(expanded: boolean | undefined) {
      closeChoices(false);
      showActions(undefined);
      wide = expanded;
      syncMarks();
    },
    dispose() {
      closeChoices(false);
      choices.remove();
    },
  };
}
