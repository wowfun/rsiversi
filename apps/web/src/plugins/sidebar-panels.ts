import { t } from "../kernel/i18n.ts";
import { icon, type WorkbenchIcon } from "../primitives/icon.ts";

export function sidebarPanels(doc: Document, openPlugins: () => void, openSchedules: () => void,
  createPluginDraft: () => void, inspectorId: string) {
  const root = doc.createElement("div");
  root.className = "rsi-panel-list";
  const choices = doc.createElement("div");
  choices.className = "rsi-panel-choices";
  choices.popover = "auto";
  choices.setAttribute("role", "group");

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
    button.lastElementChild!.textContent = name;
  }
  const plugins = action("open-plugins", "plugins", openPlugins);
  const schedule = action("open-schedules", "clock", openSchedules);
  schedule.setAttribute("aria-controls", inspectorId);
  const more = action("more-panels", "more");
  more.popoverTargetElement = choices;
  const browse = action("browse-plugins", "plugins", openPlugins);
  const create = action("draft-plugin", "plus", createPluginDraft);
  const reminderRow = doc.createElement("div");
  reminderRow.className = "rsi-panel-row";
  const pin = doc.createElement("button");
  pin.type = "button";
  pin.className = "rsi-btn-ghost";
  pin.dataset.action = "pin-schedules";
  pin.append(icon(doc, "pin"));
  reminderRow.append(schedule, pin);
  choices.append(browse, create);
  root.append(plugins, reminderRow, more, choices);
  if (!CSS.supports("position-area", "bottom")) {
    choices.addEventListener("beforetoggle", e => {
      if (e.newState === "open") {
        const bounds = more.getBoundingClientRect();
        choices.style.setProperty("--panel-top", bounds.bottom + "px");
        choices.style.setProperty("--panel-left", bounds.left + "px");
      }
    });
  }

  function labelPin() {
    const pinned = reminderRow.parentElement === root;
    const name = t(pinned ? "nav.unpinPanel" : "nav.pinPanel", {name: t("tasks.schedules")});
    pin.title = name;
    pin.setAttribute("aria-label", name);
    browse.autofocus = pinned;
    schedule.autofocus = !pinned;
  }
  pin.onclick = () => {
    const pinning = reminderRow.parentElement === choices;
    choices.hidePopover();
    if (pinning) more.before(reminderRow);
    else choices.prepend(reminderRow);
    labelPin();
    (pinning ? schedule : more).focus();
  };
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
  return {root, plugins, localize};
}
