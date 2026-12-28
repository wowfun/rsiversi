import { icon } from "../primitives/icon.ts";
import { t, type systemPresetGuide } from "../kernel/i18n.ts";
import { tabList } from "../primitives/tab-list.ts";
import { renderSafeMarkdown } from "./markdown.ts";

export function presetDialog(host: HTMLElement, name: string) {
  const doc = host.ownerDocument;
  const dialog = doc.createElement("dialog");
  dialog.className = "rsi-preset-document";
  const header = doc.createElement("header");
  const title = doc.createElement("h2");
  title.id = "rsi-preset-heading";
  title.textContent = name;
  dialog.setAttribute("aria-labelledby", title.id);
  const close = doc.createElement("button");
  close.type = "button";
  close.className = "rsi-btn rsi-btn-ghost";
  close.append(icon(doc, "close"));
  close.setAttribute("aria-label", t("settings.close"));
  close.title = t("settings.close");
  close.onclick = () => dialog.close();
  header.append(title, close);
  dialog.append(header);
  const opener = doc.activeElement?.id;
  dialog.addEventListener("close", () => {
    dialog.remove();
    // Conflict recovery can replace the original card while its reader is open.
    if (opener && doc.activeElement === doc.body) doc.getElementById(opener)?.focus();
  });
  dialog.addEventListener("keydown", event => {
    if (event.key !== "Tab" || event.altKey || event.ctrlKey || event.metaKey) return;
    const targets = dialog.querySelectorAll<HTMLElement>(
      ':is(button:enabled, input:enabled, textarea:enabled, [tabindex="0"]):not([tabindex="-1"], [hidden], [hidden] *, [inert] *)',
    );
    const last = targets[targets.length - 1]!;
    if (event.target === (event.shiftKey ? close : last)) {
      event.preventDefault();
      (event.shiftKey ? last : close).focus();
    }
  });
  host.append(dialog);
  return { doc, dialog, title, close, name };
}

export function openPresetGuide(
  host: HTMLElement, name: string, guide: NonNullable<ReturnType<typeof systemPresetGuide>>,
  initial: "details" | "usage",
) {
  const { doc, dialog } = presetDialog(host, name);
  dialog.classList.add("rsi-preset-guide");
  const tabs = tabList(doc);
  tabs.className = "rsi-preset-modes";
  tabs.setAttribute("aria-label", name);
  dialog.append(tabs);
  const pages = (["details", "usage"] as const).map(key => {
    const tab = doc.createElement("button");
    tab.type = "button";
    tab.className = "rsi-btn";
    tab.id = "rsi-guide-" + key;
    tab.setAttribute("role", "tab");
    tab.textContent = t("preset." + key);
    tab.autofocus = key === initial;
    const panel = doc.createElement("section");
    panel.className = "rsi-preset-body";
    panel.id = tab.id + "-panel";
    panel.tabIndex = 0;
    panel.setAttribute("role", "tabpanel");
    tab.setAttribute("aria-controls", panel.id);
    panel.setAttribute("aria-labelledby", tab.id);
    tabs.append(tab);
    dialog.append(panel);
    tab.onclick = () => select(key);
    return { key, tab, panel };
  });
  function select(active: string) {
    for (const { key, tab, panel } of pages) {
      tab.setAttribute("aria-selected", String(key === active));
      tab.tabIndex = key === active ? 0 : -1;
      panel.hidden = key !== active;
      if (panel.hidden || panel.firstChild) continue;
      const content = doc.createElement("div");
      renderSafeMarkdown(content, guide[key]);
      panel.append(content);
      if (key === "usage") {
        const card = doc.createElement("article");
        const heading = doc.createElement("h3");
        heading.textContent = t("preset.exampleTask");
        const example = doc.createElement("blockquote");
        renderSafeMarkdown(example, guide.example);
        card.append(heading, example);
        panel.append(card);
      }
    }
  }
  select(initial);
  dialog.showModal();
}
