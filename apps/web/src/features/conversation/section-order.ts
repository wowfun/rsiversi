import { t } from "../../kernel/i18n.ts";
import type { RegisteredSlotContribution } from "../../kernel/slots.ts";
import { createContextMenu } from "../../primitives/context-menu.ts";
import { icon } from "../../primitives/icon.ts";
import type { SessionPanelStorage } from "./session-panel.ts";

const preference = "rsi.sessionPanel.order";
const builtins = ["activity", "shared-tasks", "background-jobs"];
const extensionKey = (item: RegisteredSlotContribution) => item.pluginId + "/" + item.id;

function readOrder(storage: SessionPanelStorage | null): string[] {
  try {
    const text = storage?.getItem(preference);
    if (text && text.length <= 65536) {
      const order: unknown = JSON.parse(text);
      if (Array.isArray(order) && order.every(id => typeof id === "string")) return order;
    }
  } catch { /* Storage unavailable or malformed. */ }
  return [];
}

export function sectionOrder(saved: string[], registered: string[]) {
  if (!saved.length) return registered;
  const result = [...new Set(saved.filter(id => registered.includes(id)))];
  for (const [i, id] of registered.entries()) {
    if (result.includes(id)) continue;
    const place = i ? result.indexOf(registered[i - 1]!) + 1 : 0;
    result.splice(place, 0, id);
  }
  return result;
}

export function createPanelSections(host: HTMLElement, storage: SessionPanelStorage | null, onOrderChange?: () => void) {
  const doc = host.ownerDocument;
  let saved: string[] | undefined;
  let registered = builtins;
  let menu: ReturnType<typeof createContextMenu> | undefined;
  let cancelDrag: (() => void) | undefined;
  const children = () => Array.from(host.children) as HTMLElement[];
  const visible = () => children().filter(section => section.offsetHeight);
  const key = (section: HTMLElement) => section.dataset.orderKey!;

  function arrange() {
    if (host.childElementCount < 2) return;
    const order = sectionOrder(saved ??= readOrder(storage), registered);
    const sections = children();
    sections.sort((a, b) => order.indexOf(key(a)) - order.indexOf(key(b)));
    for (const [index, section] of sections.entries()) {
      const current = host.children[index];
      if (current !== section) host.insertBefore(section, current ?? null);
    }
  }

  function move(handle: HTMLButtonElement, sections: HTMLElement[], from: number, to: number) {
    if (from === to || to < 0 || to >= sections.length) return;
    const live = sections.map(key);
    const ids = sectionOrder(saved!, registered);
    const positions = new Set(live);
    const [moving] = live.splice(from, 1);
    live.splice(to, 0, moving!);
    let cursor = 0;
    saved = ids.map(id => positions.has(id) ? live[cursor++]! : id);
    arrange();
    onOrderChange?.();
    handle.focus();
    try {
      if (saved.every((id, i) => registered[i] === id)) storage?.removeItem(preference);
      else storage?.setItem(preference, JSON.stringify(saved));
    } catch { /* The live order still applies. */ }
  }

  function addHandle(section: HTMLElement, id: string, title: string) {
    section.dataset.orderKey = id;
    const handle = doc.createElement("button");
    handle.type = "button";
    handle.className = "rsi-btn-ghost rsi-panel-grip";
    handle.setAttribute("aria-haspopup", "menu");
    handle.setAttribute("aria-expanded", "false");
    handle.setAttribute("aria-keyshortcuts", "ArrowUp ArrowDown");
    handle.setAttribute("aria-label", handle.title = t("sessionPanel.move", {section:title}));
    handle.append(icon(doc, "grip"));
    section.append(handle);

    function step(delta: number) {
      const sections = visible();
      const from = sections.indexOf(section);
      if (from >= 0) move(handle, sections, from, from + delta);
    }
    handle.onkeydown = event => {
      if (event.key !== "ArrowUp" && event.key !== "ArrowDown") return;
      event.preventDefault();
      step(event.key === "ArrowUp" ? -1 : 1);
    };
    let dragged = false;
    handle.onclick = event => {
      if (dragged && event.detail) return;
      const list = visible();
      menu ??= createContextMenu(doc);
      menu.open(handle, [
        {id:"up", label:t("sessionPanel.moveUp"), disabled:list[0] === section, onSelect:() => step(-1)},
        {id:"down", label:t("sessionPanel.moveDown"), disabled:list.at(-1) === section, onSelect:() => step(1)},
      ]);
    };
    handle.onpointerdown = start => {
      if (start.button || !start.isPrimary) return;
      dragged = false;
      handle.setPointerCapture(start.pointerId);
      let target: HTMLElement | undefined;
      let after = false;
      const finish = () => {
        delete section.dataset.dragging;
        if (target) delete target.dataset.insert;
        handle.onpointermove = handle.onpointerup = handle.onlostpointercapture = null;
        doc.removeEventListener("keydown", escape, true);
        cancelDrag = undefined;
      };
      function escape(event: KeyboardEvent) {
        if (event.key === "Escape") {
          event.preventDefault();
          event.stopPropagation();
          finish();
        }
      }
      cancelDrag = finish;
      doc.addEventListener("keydown", escape, true);
      handle.onlostpointercapture = finish;
      handle.onpointermove = event => {
        if (!dragged && Math.abs(event.clientY - start.clientY) < 4) return;
        if (!dragged) {
          menu?.close();
          dragged = true;
          section.dataset.dragging = "";
        }
        if (target) delete target.dataset.insert;
        target = undefined;
        const bounds = host.getBoundingClientRect();
        if (event.clientX < bounds.left || event.clientX > bounds.right) return;
        for (const item of host.children) {
          if (!(item instanceof HTMLElement) || !item.offsetHeight) continue;
          if (item === section) continue;
          target = item;
          const rect = item.getBoundingClientRect();
          after = event.clientY > rect.top + rect.height / 2;
          if (!after) break;
        }
        if (target) target.dataset.insert = after ? "after" : "before";
      };
      handle.onpointerup = () => {
        finish();
        if (!target) return;
        const list = visible();
        const from = list.indexOf(section);
        const index = list.indexOf(target);
        if (index >= 0 && from >= 0) move(handle, list, from, index + Number(after) - Number(from < index));
      };
    };
  }

  return {
    append(section: HTMLElement, title: string) {
      if (section.parentNode === host) return;
      if (!section.dataset.orderKey) addHandle(section, section.dataset.panelSection!, title);
      host.append(section);
      arrange();
    },
    extension(section: HTMLElement, item: RegisteredSlotContribution) {
      addHandle(section, extensionKey(item), item.title ?? item.id);
    },
    arrangeWithSiblings(items: readonly RegisteredSlotContribution[]) {
      registered = items.length ? [...builtins, ...items.map(extensionKey)] : builtins;
      arrange();
    },
    clear() {
      cancelDrag?.();
      menu?.dispose();
      menu = undefined;
      host.replaceChildren();
    },
  };
}
