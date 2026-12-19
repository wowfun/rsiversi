import { pluginDockKey, type createDockStore } from "../../kernel/dockkit.ts";
import { t } from "../../kernel/i18n.ts";
import type { SlotAuthorityHandle, SlotRegistry } from "../../kernel/slots.ts";
import type { Subagent } from "../../models/session-observations.ts";
import type { WorkbenchController } from "../../models/session-store.ts";
import { renderSafeMarkdown } from "../../plugins/markdown.ts";
import { createUserText } from "../secret-mask/user-message.ts";
import { renderNotice } from "./plan-view.ts";
import { createToolDisclosure } from "./tool-output.ts";

export type OpenChildChat = (parent: string, child: string, label: string) => void;

function mountHistory(host: HTMLElement, controller: WorkbenchController, parent: string, initial: string | Subagent,
  slots: SlotRegistry, owner: SlotAuthorityHandle | undefined) {
  const child = typeof initial === "string" ? initial : initial.sessionId;
  const doc = host.ownerDocument;
  const region = doc.createElement("section");
  region.className = "rsi-child-chat";
  region.setAttribute("aria-label", t("childChat.title"));
  const scroll = doc.createElement("ol");
  scroll.setAttribute("role", "list");
  const notice = doc.createElement("p");
  notice.setAttribute("role", "status");
  const older = doc.createElement("button");
  const refresh = doc.createElement("button");
  for (const button of [older, refresh]) {
    button.type = "button";
    button.className = "rsi-btn";
  }
  older.textContent = t("history.earlier");
  older.hidden = true;
  refresh.textContent = t("tasks.refresh");
  const header = doc.createElement("div");
  header.className = "rsi-child-history-actions";
  header.append(older, refresh);
  const body = doc.createElement("div");
  region.append(header, notice, body);
  host.append(region);
  const scope = new AbortController();
  const { signal } = scope;
  const {render:renderUser, conceal} = createUserText();
  let release: (() => void) | undefined;
  const focusOnRemoval = () => refresh.focus({preventScroll:true});
  function props(valid: () => boolean) {
    conceal();
    return {
      childSessionId:child,
      placeHistory(element: HTMLElement) { if (valid()) element.append(scroll); },
    };
  }
  function present() {
    const mountFallback = (element: HTMLElement) =>
      slots.mountFactory("conversation.content", element, props, {focusOnRemoval});
    if (!owner) return mountFallback(body);
    const outlet = owner.mountOutlet(body, {
      props, mountFallback,
      onSelection(_layer, restore) { if (restore) focusOnRemoval(); },
    });
    return () => outlet.dispose();
  }
  function clear() {
    conceal();
    scroll.replaceChildren();
    release?.();
    release = undefined;
  }
  let before: number | null = null;
  async function load(earlier: boolean, target: string | Subagent = child) {
    refresh.disabled = older.disabled = true;
    region.setAttribute("aria-busy", "true");
    try {
      const page = await controller.readChildHistory(parent, target, earlier ? before : null, signal);
      if (signal.aborted) return;
      const rows = doc.createDocumentFragment();
      for (const entry of page.entries) {
        const row = doc.createElement("li");
        if (entry.notice) renderNotice(row, entry);
        else if (entry.role === "tool") {
          const disclosure = createToolDisclosure(doc, entry);
          row.append(disclosure.element);
          disclosure.setMounted(true);
        } else {
          const label = doc.createElement("strong");
          label.textContent = t("trajectory." + entry.role);
          const content = doc.createElement("div");
          if (entry.role === "user") renderUser(content, entry.text);
          else renderSafeMarkdown(content, entry.text);
          row.append(label, content);
        }
        rows.append(row);
      }
      if (earlier) scroll.prepend(rows);
      else { conceal(); scroll.replaceChildren(rows); }
      release ??= present();
      before = page.before;
      older.hidden = before === null;
      notice.textContent = scroll.childElementCount ? "" : t("childChat.empty");
    } catch (error) {
      if (signal.aborted) return;
      if (!earlier) {
        before = null;
        older.hidden = true;
        clear();
      }
      notice.textContent = error instanceof Error ? error.message : String(error);
    } finally {
      region.removeAttribute("aria-busy");
      refresh.disabled = older.disabled = false;
    }
  }
  older.onclick = () => void load(true);
  refresh.onclick = () => void load(false);
  void load(false, initial);
  return () => { scope.abort(); clear(); region.remove(); };
}

export function createChildChat(controller: WorkbenchController, slots: SlotRegistry, dock: ReturnType<typeof createDockStore>,
  owner: SlotAuthorityHandle | undefined) {
  const plugin = "rsi.subagent-chat";
  const registrar = slots.forGeneration(plugin, plugin);
  const key = pluginDockKey(plugin, "chat");
  let current: { parent: string; target: string | Subagent; label: string; remove: () => void } | undefined;
  const close = () => { current?.remove(); current = undefined; };
  const open = (parent: string, target: string | Subagent, label: string) => {
    if (controller.store.getSnapshot().activeSessionId !== parent) return;
    if (current?.parent !== parent || current.target !== target || current.label !== label) {
      close();
      const remove = registrar.register({
        slot: "sidebar.right.tab", id: "chat", title: label, order: 90,
        render: host => mountHistory(host, controller, parent, target, slots, owner),
      });
      current = { parent, target, label, remove };
    }
    dock.autoOpenPluginTab(key);
  };
  return { open, close };
}
