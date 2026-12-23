import { t } from "../kernel/i18n.ts";
import { icon } from "../primitives/icon.ts";

const NS = "http://www.w3.org/2000/svg";

type TileNode =
  | readonly ["path", string, boolean?]
  | readonly ["circle", number, number, number, boolean?, boolean?];

const TILE_GLYPHS: Readonly<Record<string, readonly TileNode[]>> = {
  brief: [
    ["path", "M5 14A5 5 0 0 1 15 14Z", true],
    ["path", "M2.5 14H17.5"],
    ["path", "M6.5 17H13.5"],
    ["path", "M10 4.75V6.75"],
    ["path", "M3.92 7.92L5.19 9.19"],
    ["path", "M16.08 7.92L14.81 9.19"],
  ],
  weekly: [
    ["path", "M5 4.5H15A2 2 0 0 1 17 6.5V15A2 2 0 0 1 15 17H5A2 2 0 0 1 3 15V6.5A2 2 0 0 1 5 4.5Z", true],
    ["path", "M3 8.5H17"],
    ["path", "M7 2.75V6"],
    ["path", "M13 2.75V6"],
    ["path", "M7.5 12.75L9.25 14.5L12.75 11"],
  ],
  issues: [
    ["circle", 10, 10, 7, true],
    ["circle", 10, 10, 1.75, false, true],
  ],
  plugins: [
    ["path", "M4.5 6.5H7A2 2 0 1 1 11 6.5H13.5A1 1 0 0 1 14.5 7.5V10A2 2 0 1 1 14.5 14V16.5A1 1 0 0 1 13.5 17.5H4.5A1 1 0 0 1 3.5 16.5V7.5A1 1 0 0 1 4.5 6.5Z", true],
    ["path", "M6.5 12.25L8.25 14L11.5 10.5"],
  ],
  papers: [
    ["path", "M4.5 3.5H15.5A2 2 0 0 1 17.5 5.5V14.5A2 2 0 0 1 15.5 16.5H4.5A2 2 0 0 1 2.5 14.5V5.5A2 2 0 0 1 4.5 3.5Z", true],
    ["path", "M5.5 6.75H9.25V10.25H5.5Z", true],
    ["path", "M11.75 7H14.5"],
    ["path", "M11.75 10H14.5"],
    ["path", "M5.5 13.25H14.5"],
  ],
  branches: [
    ["circle", 6, 4.5, 2, true],
    ["circle", 6, 15.5, 2, true],
    ["circle", 14, 6.5, 2, true],
    ["path", "M6 6.5V13.5"],
    ["path", "M14 8.5V9A4.5 4.5 0 0 1 9.5 13.5H6"],
  ],
  weather: [
    ["path", "M10.43 8.12A3 3 0 1 0 6.62 10.37"],
    ["path", "M7.5 1.9V3.1"],
    ["path", "M1.9 7.5H3.1"],
    ["path", "M3.54 3.54L4.39 4.39"],
    ["path", "M11.46 3.54L10.61 4.39"],
    ["path", "M3.54 11.46L4.39 10.61"],
    ["path", "M7 16.5H14.5A3 3 0 0 0 14.5 10.5A4.5 4.5 0 0 0 6.2 12.4A2.1 2.1 0 0 0 7 16.5Z", true],
  ],
  workout: [
    ["path", "M7.5 10H12.5"],
    ["path", "M6 4.5H7.5V15.5H6A1.5 1.5 0 0 1 4.5 14V6A1.5 1.5 0 0 1 6 4.5Z", true],
    ["path", "M14 4.5H12.5V15.5H14A1.5 1.5 0 0 0 15.5 14V6A1.5 1.5 0 0 0 14 4.5Z", true],
    ["path", "M4.5 7H3A1 1 0 0 0 2 8V12A1 1 0 0 0 3 13H4.5"],
    ["path", "M15.5 7H17A1 1 0 0 1 18 8V12A1 1 0 0 1 17 13H15.5"],
  ],
};

const SUGGESTION_IDS = ["brief", "weekly", "issues", "plugins", "papers", "branches", "weather", "workout"] as const;

function createTileSvg(doc: Document, id: string): SVGSVGElement {
  const svg = doc.createElementNS(NS, "svg");
  svg.setAttribute("class", "rsi-schedule-tile-glyph");
  svg.setAttribute("width", "20");
  svg.setAttribute("height", "20");
  svg.setAttribute("viewBox", "0 0 20 20");
  svg.setAttribute("fill", "none");
  svg.setAttribute("stroke", "currentColor");
  svg.setAttribute("stroke-width", "1.25");
  svg.setAttribute("stroke-linecap", "round");
  svg.setAttribute("stroke-linejoin", "round");
  svg.setAttribute("aria-hidden", "true");
  for (const spec of TILE_GLYPHS[id] ?? []) {
    if (spec[0] === "path") {
      const path = doc.createElementNS(NS, "path");
      path.setAttribute("d", spec[1]);
      if (spec[2]) path.setAttribute("data-fill", "");
      svg.append(path);
    } else {
      const circle = doc.createElementNS(NS, "circle");
      circle.setAttribute("cx", String(spec[1]));
      circle.setAttribute("cy", String(spec[2]));
      circle.setAttribute("r", String(spec[3]));
      if (spec[4]) circle.setAttribute("data-fill", "");
      if (spec[5]) {
        circle.setAttribute("fill", "currentColor");
        circle.setAttribute("stroke", "none");
      }
      svg.append(circle);
    }
  }
  return svg;
}

export function schedulePresets(doc: Document, create: (prompt: string) => void, signal: AbortSignal) {
  const section = doc.createElement("section");
  section.className = "rsi-schedule-presets";
  const heading = doc.createElement("h2");
  heading.textContent = t("schedule.suggestions");
  const list = doc.createElement("ul");
  for (const id of SUGGESTION_IDS) {
    const key = "schedule.template." + id;
    const tile = doc.createElement("span");
    tile.className = "rsi-schedule-tile";
    tile.setAttribute("aria-hidden", "true");
    const plus = icon(doc, "plus-sm");
    plus.classList.add("rsi-schedule-tile-plus");
    tile.append(createTileSvg(doc, id), plus);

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
    button.append(tile, copy);
    button.addEventListener("click", () =>
      create(t("schedule.templatePrompt", {task: t(key + ".task"), when: t(key + ".when")})), {signal});
    const row = doc.createElement("li");
    row.append(button);
    list.append(row);
  }
  section.append(heading, list);
  return section;
}
