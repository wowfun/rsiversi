export type WorkbenchIcon = "sidebar" | "more" | "apps-add" | "plus" | "add" | "arrow-up" | "settings" | "copy" | "eye" | "eye-off" | "search" | "thumb-up" | "thumb-down" | "fork" | "plugins" | "back" | "folder" | "edit" | "restore" | "archive" | "pin" | "clock" | "light" | "dark" | "system" | "models";

export function icon(doc: Document, name: WorkbenchIcon): SVGSVGElement {
  const ns = "http://www.w3.org/2000/svg";
  const svg = doc.createElementNS(ns, "svg");
  svg.setAttribute("viewBox", "0 0 24 24");
  svg.setAttribute("class", "rsi-icon");
  svg.setAttribute("aria-hidden", "true");
  const use = doc.createElementNS(ns, "use");
  use.setAttribute("href", `/document/assets/icons.svg#${name}`);
  svg.append(use);
  return svg;
}
