import { pluginDockKey, type createDockStore } from "../../kernel/dockkit.ts";
import { t } from "../../kernel/i18n.ts";
import type { SlotAuthorityHandle, SlotRegistry } from "../../kernel/slots.ts";
import type { Subagent } from "../../models/session-observations.ts";
import { createChildComposer } from "../composer/child-composer.ts";
import { agentBreadcrumb } from "./session-activity.ts";
import type { ConversationEntry, WorkbenchController } from "../../models/session-store.ts";
import { icon } from "../../primitives/icon.ts";
import { renderSafeMarkdown } from "../../plugins/markdown.ts";
import { createUserText } from "../secret-mask/user-message.ts";
import { renderNotice } from "./plan-view.ts";
import { createToolDisclosure } from "./tool-output.ts";

export type OpenChildChat = (parent: string, child: string, label: string) => void;

function mountHistory(host: HTMLElement, controller: WorkbenchController, parent: string, initial: string | Subagent,
  slots: SlotRegistry, owner: SlotAuthorityHandle | undefined, quote: (text: string) => void,
  trail?: HTMLElement) {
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
  refresh.title = t("tasks.refresh");
  refresh.setAttribute("aria-label", refresh.title);
  refresh.className = "rsi-btn-ghost";
  refresh.append(icon(doc,"refresh-sm"));
  const header = doc.createElement("div");
  header.className = "rsi-child-history-actions";
  header.append(older, refresh);
  const body = doc.createElement("div");
  body.className = "rsi-child-history";
  if (trail) header.prepend(trail);
  region.append(header, notice, body);
  host.append(region);
  const scope = new AbortController();
  const { signal } = scope;
  const {render:renderUser, conceal} = createUserText();
  let release: (() => void) | undefined;
  let composer: ReturnType<typeof createChildComposer> | undefined;
  let unfollow: (() => void) | undefined;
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
    unfollow?.();
    composer?.element.remove();
    composer = undefined;
    conceal();
    scroll.replaceChildren();
    release?.();
    release = undefined;
  }
  function message(entry: ConversationEntry) {
    if (entry.notice?.kind === "system_prompt" ||
        (entry.notice?.kind === "context" && entry.notice.source !== "agent")) return;
    const row = doc.createElement("li");
    if (entry.notice) renderNotice(row, entry);
    else if (entry.role === "tool") {
      const disclosure = createToolDisclosure(doc, entry);
      row.append(disclosure.element);
      disclosure.setMounted(true);
    } else {
      row.setAttribute("aria-label", t("trajectory." + entry.role));
      const content = doc.createElement("div");
      content.className = "rsi-entry-body";
      if (entry.role === "user") row.className = "rsi-entry-user";
      if (entry.role === "user") renderUser(content, entry.text);
      else renderSafeMarkdown(content, entry.text);
      row.append(content);
      if (entry.role === "assistant" && entry.text) {
        const copy = doc.createElement("button");
        copy.type = "button";
        copy.className = "rsi-btn-ghost rsi-quote-answer";
        copy.textContent = t("childChat.quote");
        copy.onclick = () => {
          if (copy.isConnected) quote(entry.text);
        };
        row.append(copy);
      }
    }
    return row;
  }
  let before: number | null = null;
  async function load(earlier: boolean, target: string | Subagent = child) {
    if (!earlier) {
      unfollow?.();
      unfollow = undefined;
    }
    refresh.disabled = older.disabled = true;
    region.setAttribute("aria-busy", "true");
    try {
      const page = await controller.readChildHistory(parent, target, earlier ? before : null, signal);
      if (signal.aborted) return;
      const rows = doc.createDocumentFragment();
      for (const entry of page.entries) {
        const row = message(entry);
        if (row) rows.append(row);
      }
      if (earlier) scroll.prepend(rows);
      else { conceal(); scroll.replaceChildren(rows); }
      release ??= present();
      before = page.before;
      older.hidden = before === null;
      notice.textContent = scroll.childElementCount ? "" : t("childChat.empty");
      if (!earlier && page.follow) {
        if (!composer) {
          composer = createChildComposer(doc, controller, child);
          region.append(composer.element);
        }
        composer.running(page.runningTurn);
        unfollow = page.follow((entry, turn, terminal) => {
          if (turn || terminal) composer!.running(turn);
          if (!entry) return;
          const row = message(entry);
          if (!row) return;
          notice.textContent = "";
          const atEnd = body.scrollHeight - body.scrollTop <= body.clientHeight + 4;
          scroll.append(row);
          if (atEnd) body.scrollTop = body.scrollHeight;
        }, reason => {
          notice.textContent = reason;
          composer?.running(undefined);
        });
        body.scrollTop = body.scrollHeight;
      }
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
  owner: SlotAuthorityHandle | undefined, quote: (text: string) => void) {
  const plugin = "rsi.subagent-chat";
  const registrar = slots.forGeneration(plugin, plugin);
  const key = pluginDockKey(plugin, "chat");
  let current: { parent: string; target: string | Subagent; label: string; remove: () => void } | undefined;
  const close = () => { current?.remove(); current = undefined; };
  const open = (parent: string, target: string | Subagent, label: string, siblings?: readonly Subagent[]) => {
    if (controller.store.getSnapshot().activeSessionId !== parent) return;
    if (current?.parent !== parent || current.target !== target || current.label !== label) {
      close();
      const remove = registrar.register({
        slot: "sidebar.right.tab", id: "chat", title: label, icon: "agents-outline", order: 90,
        render: host => {
          const trail = typeof target !== "string" && siblings
            ? agentBreadcrumb(host.ownerDocument, {agent:target, siblings}, () => dock.toggleRight(),
              sibling => open(parent, sibling, sibling.taskName || sibling.sessionId, siblings)) : undefined;
          return mountHistory(host, controller, parent, target, slots, owner, quote, trail);
        },
      });
      current = { parent, target, label, remove };
    }
    dock.autoOpenPluginTab(key);
  };
  return { open, close };
}
