export type WorkbenchIcon = "sidebar" | "more" | "apps-add" | "plus" | "add" | "arrow-up" | "settings" | "copy" | "eye" | "eye-off" | "search" | "search-sm" | "thumb-up" | "thumb-down" | "fork" | "plugins" | "back" | "folder" | "edit" | "edit-sm" | "restore" | "refresh-sm" | "close" | "archive" | "pin" | "clock" | "light" | "dark" | "system" | "models";

const ICON_VIEWBOX: Partial<Record<WorkbenchIcon, string>> = {
  "close": "0 0 16 16",
  "refresh-sm": "0 0 16 16",
  "edit-sm": "0 0 12 12",
  "search-sm": "0 0 14 14",
};

export function icon(doc: Document, name: WorkbenchIcon): SVGSVGElement {
  const ns = "http://www.w3.org/2000/svg";
  const svg = doc.createElementNS(ns, "svg");
  svg.setAttribute("viewBox", ICON_VIEWBOX[name] ?? "0 0 24 24");
  svg.setAttribute("class", "rsi-icon");
  svg.setAttribute("aria-hidden", "true");
  const use = doc.createElementNS(ns, "use");
  const prefix = doc.defaultView?.location?.pathname?.startsWith("/document/")
    ? "/document/assets"
    : "/assets";
  use.setAttribute("href", `${prefix}/icons.svg#${name}`);
  svg.append(use);
  return svg;
}
