import { t } from "../kernel/i18n.ts";
import type { SlotAuthorityHandle, SlotRegistry } from "../kernel/slots.ts";
import { icon, type WorkbenchIcon } from "../primitives/icon.ts";
import { slotList } from "./slot-list.ts";

export function sidebarPanels(doc: Document, slots: SlotRegistry, openPlugins: () => void, openSchedules: () => void,
  createPluginDraft: () => void, panelId: string, marks: SlotAuthorityHandle | undefined) {
  const root = doc.createElement("div");
  root.className = "rsi-panel-list";
  const choices = doc.createElement("div");
  choices.className = "rsi-panel-choices";
  choices.popover = "auto";
  choices.setAttribute("role", "menu");

  function action(id: string, glyph: WorkbenchIcon, run?: () => void) {
    const button = doc.createElement("button");
    button.type = "button";
    button.className = "rsi-btn-ghost";
    button.dataset.action = id;
    button.append(icon(doc, glyph), doc.createElement("span"));
    if (run) button.onclick = () => {
      choices.hidePopover();
      run();
    };
    return button;
  }
  function label(button: HTMLButtonElement, name: string) {
    button.title = name;
    button.setAttribute("aria-label", name);
    button.children[1]!.textContent = name;
  }
  const plugins = action("open-plugins", "plugins", openPlugins);
  const schedule = action("open-schedules", "clock", openSchedules);
  plugins.setAttribute("aria-controls", panelId);
  schedule.setAttribute("aria-controls", panelId);
  const more = action("more-panels", "apps-add");
  more.setAttribute("aria-haspopup", "menu");
  more.popoverTargetElement = choices;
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
  pin.append(icon(doc, "pin"));
  reminderRow.append(schedule, pin);
  const divider = doc.createElement("hr");
  const contributions = doc.createElement("div");
  const actions = (isActionValid: () => boolean) => ({
    entries: [{
      id: "tasks",
      get label() { return schedule.title; },
      get pinned() { return reminderRow.parentElement === root; },
    }],
    onOpen(id: string) {
      if (id === "tasks" && isActionValid()) {
        choices.hidePopover();
        openSchedules();
      }
    },
    onPinnedChange(id: string, pinned: boolean) {
      if (id === "tasks" && isActionValid() && pinned !== (reminderRow.parentElement === root)) setPinned(pinned);
    },
    onDismiss() {
      // The same gesture can dismiss first, then open or pin before teardown.
      queueMicrotask(() => { if (isActionValid()) choices.hidePopover(); });
    },
  });
  const showActions = slotList<true>(contributions, slots, "sidebar.panellist.actions", (item, host) =>
    slots.mountContribution(item, host, `panel-action:${item.pluginId}:${item.id}`, actions, "root"),
    {focusOnRemoval: () => (schedule.autofocus ? schedule : browse).focus()});
  const choicesScroll = doc.createElement("div");
  choicesScroll.className = "rsi-panel-choices-scroll";
  choicesScroll.append(browse, create, contributions);
  choices.append(choicesScroll);
  root.append(plugins, reminderRow, more, choices);
  function trailing(button: HTMLButtonElement, id: string) {
    const mark = doc.createElement("span");
    mark.id = "rsi-panel-mark-" + id;
    button.setAttribute("aria-describedby", mark.id);
    button.append(mark);
    mark.hidden = true;
    const outlet = marks?.mountOutlet(mark, {only:id, visible:false});
    let previous: {wide:boolean; active:boolean} | undefined;
    return (wide?: boolean) => {
      if (!outlet) return;
      const active = button.getAttribute("aria-current") === "page";
      if (wide === previous?.wide && (!previous || active === previous.active)) return;
      previous = wide === undefined ? undefined : {wide, active};
      outlet.show(!!previous, previous);
    };
  }
  const pluginMark = trailing(plugins, "plugins");
  const taskMark = trailing(schedule, "tasks");
  let wide: boolean | undefined;
  function syncMarks() {
    pluginMark(wide);
    taskMark(reminderRow.parentElement === root ? wide : choices.matches(":popover-open") ? true : undefined);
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
        choices.hidePopover();
        more.focus();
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
  choices.addEventListener("beforetoggle", e => {
    if (e.newState === "open") {
      if (reminderRow.parentElement !== root) taskMark(true);
      showActions(true);
      if (!anchored) {
        const bounds = more.getBoundingClientRect();
        choices.style.setProperty("--panel-top", bounds.bottom + "px");
        choices.style.setProperty("--panel-left", bounds.left + "px");
      }
    } else {
      if (contributions.contains(doc.activeElement)) more.focus();
      if (reminderRow.parentElement !== root) taskMark(undefined);
      showActions(undefined);
    }
  });

  function labelPin() {
    const pinned = reminderRow.parentElement === root;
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
    choices.hidePopover();
    if (pinning) {
      divider.remove();
      more.before(reminderRow);
    } else choicesScroll.prepend(reminderRow, divider);
    labelPin();
    syncMarks();
    (pinning ? schedule : more).focus();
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
      showActions(undefined);
      wide = expanded;
      syncMarks();
    },
  };
}
