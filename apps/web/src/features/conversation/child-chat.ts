import { pluginDockKey, type createDockStore } from "../../kernel/dockkit.ts";
import { t } from "../../kernel/i18n.ts";
import type { SlotRegistry } from "../../kernel/slots.ts";
import type { WorkbenchController } from "../../models/session-store.ts";
import { renderSafeMarkdown } from "../../plugins/markdown.ts";
import { createUserMessageRenderer } from "../secret-mask/user-message.ts";
import { createToolDisclosure } from "./tool-output.ts";

export type OpenChildChat = (parent: string, child: string, label: string) => void;

function mountHistory(host: HTMLElement, controller: WorkbenchController, parent: string, child: string) {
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
  region.append(header, notice, scroll);
  host.append(region);
  const scope = new AbortController();
  const { signal } = scope;
  const renderUser = createUserMessageRenderer();
  let reader: Awaited<ReturnType<WorkbenchController["openChildHistory"]>> | undefined;
  let before: number | null = null;
  async function load(earlier: boolean) {
    refresh.disabled = older.disabled = true;
    region.setAttribute("aria-busy", "true");
    try {
      if (!earlier || !reader) reader = await controller.openChildHistory(parent, child, signal);
      const page = await reader(earlier ? before : null);
      if (signal.aborted) return;
      const rows = doc.createDocumentFragment();
      for (const { entry } of page.entries) {
        const row = doc.createElement("li");
        if (entry.role === "tool") {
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
      else scroll.replaceChildren(rows);
      before = page.before;
      older.hidden = before === null;
      notice.textContent = scroll.childElementCount ? "" : t("childChat.empty");
    } catch (error) {
      if (signal.aborted) return;
      if (!earlier) {
        reader = undefined;
        before = null;
        older.hidden = true;
        scroll.replaceChildren();
      }
      notice.textContent = error instanceof Error ? error.message : String(error);
    } finally {
      region.removeAttribute("aria-busy");
      refresh.disabled = older.disabled = false;
    }
  }
  older.onclick = () => void load(true);
  refresh.onclick = () => void load(false);
  void load(false);
  return () => { scope.abort(); region.remove(); };
}

export function createChildChat(controller: WorkbenchController, slots: SlotRegistry, dock: ReturnType<typeof createDockStore>) {
  const plugin = "rsi.subagent-chat";
  const registrar = slots.forGeneration(plugin, plugin);
  const key = pluginDockKey(plugin, "chat");
  let current: { parent: string; child: string; remove: () => void } | undefined;
  const close = () => { current?.remove(); current = undefined; };
  const open: OpenChildChat = (parent, child, label) => {
    if (controller.store.getSnapshot().activeSessionId !== parent) return;
    if (current?.parent !== parent || current.child !== child) {
      close();
      const remove = registrar.register({
        slot: "sidebar.right.tab", id: "chat", title: label, order: 90,
        render: host => mountHistory(host, controller, parent, child),
      });
      current = { parent, child, remove };
    }
    dock.autoOpenPluginTab(key);
  };
  return { open, close };
}
