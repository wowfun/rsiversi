import { t } from "../kernel/i18n.ts";
import { icon, type WorkbenchIcon } from "../primitives/icon.ts";

const suggestions: [string, WorkbenchIcon][] = [
  ["brief", "light"], ["weekly", "clock"], ["issues", "search"], ["plugins", "plugins"],
  ["papers", "folder-open"], ["branches", "fork"], ["weather", "light"], ["workout", "presets"],
];

export function schedulePresets(doc: Document, create: (prompt: string) => void, signal: AbortSignal) {
  const section = doc.createElement("section");
  section.className = "rsi-schedule-presets";
  const heading = doc.createElement("h2");
  heading.textContent = t("schedule.suggestions");
  const list = doc.createElement("ul");
  for (const [id, glyph] of suggestions) {
    const key = "schedule.template." + id;
    const label = doc.createElement("strong");
    label.textContent = t(key + ".name");
    const description = doc.createElement("span");
    description.id = "rsi-reminder-" + id + "-description";
    description.textContent = t(key + ".task");
    const when = doc.createElement("small");
    when.id = "rsi-reminder-" + id + "-when";
    when.append(icon(doc, "clock"), t(key + ".when"));
    const copy = doc.createElement("span");
    copy.append(label, description, when);
    const button = doc.createElement("button");
    button.type = "button";
    button.className = "rsi-btn-ghost";
    button.dataset.template = id;
    button.setAttribute("aria-label", label.textContent);
    button.setAttribute("aria-describedby", description.id + " " + when.id);
    button.append(icon(doc, glyph), copy);
    button.addEventListener("click", () =>
      create(t("schedule.templatePrompt", {task: t(key + ".task"), when: t(key + ".when")})), {signal});
    const row = doc.createElement("li");
    row.append(button);
    list.append(row);
  }
  section.append(heading, list);
  return section;
}
