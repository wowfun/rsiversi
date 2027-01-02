import { confirmDelete } from "./archive-session.ts";
import type { CopyText } from "../primitives/copy-button.ts";
import { t } from "../kernel/i18n.ts";
import { createSlotRefresh, type SlotRegistry } from "../kernel/slots.ts";
import { conversationTitle } from "../models/navigation.ts";
import type { WorkbenchController, SessionSummaryItem } from "../models/session-store.ts";
import { createContextMenu, isMenuKey, type ContextAction, type ContextCommand } from "../primitives/context-menu.ts";
import { icon, type WorkbenchIcon } from "../primitives/icon.ts";
import type { InstalledWorkbenchComposition } from "./core-factories.ts";

interface MenuRow {
  item: SessionSummaryItem;
  row: HTMLButtonElement;
  pin?: HTMLButtonElement;
  archive?: HTMLButtonElement;
}
const icons: Record<string, WorkbenchIcon> = {
  "move-up":"chevron-up", "move-down":"chevron-down",
  pin:"pin", unpin:"pin-fill", rename:"edit", "mark-read":"mail-open", "mark-unread":"mail",
  fork:"fork", "copy-id":"copy", "open-in":"open-external", archive:"archive", unarchive:"archive-off", delete:"trash",
};
type SessionValue = {sessionId: string; displayTitle: string};

export type OpenInCommands = (path: string) => Promise<ContextCommand[]>;

export function sessionMenu(root: HTMLElement, slots: SlotRegistry, handles: InstalledWorkbenchComposition["handles"],
  binding: (row: HTMLButtonElement) => MenuRow, rename: (sessionId: string) => void, controller: WorkbenchController,
  write: CopyText, moves: (item: SessionSummaryItem) => ContextCommand[], openIn?: OpenInCommands) {
  const {attention} = controller;
  const doc = root.ownerDocument;
  let menu: ReturnType<typeof createContextMenu> | undefined;
  const itemSlot = "sidebar.workspaces.session.menu.item";

  function open({row, item, pin, archive}: MenuRow, trigger: HTMLElement, point?: MouseEvent) {
    const {sessionId} = item;
    const target = {kind:"session", value:{sessionId, displayTitle:item.title ? conversationTitle(item.title) : ""}};
    const actions: ContextAction[] = [];
    if (pin) actions.push({id:item.pinned ? "unpin" : "pin", label:pin.title, onSelect:() => pin.click()});
    actions.push({id:"rename", label:t("rename.title"), onSelect:() => rename(sessionId)});
    const mark = !item.archived && !item.draftKind && attention.action(sessionId);
    if (mark) actions.push({
      id:"mark-" + mark.action, label:t(mark.action === "read" ? "nav.markRead" : "nav.markUnread"),
      onSelect:() => { void attention.mark(mark).catch(attention.reportFailure); },
    });
    const workspace = item.workspaceId && controller.store.getSnapshot().workspaces.find(ws => ws.id === item.workspaceId);
    if (workspace && !item.archived) {
      actions.push(...moves(item));
      actions.push({id:"fork", label:t("fork.title"), onSelect:() => { void controller.forkLatestTurn(item); }});
    }
    actions.push({id:"copy-id", label:t("nav.copySessionId"), onSelect:async () => {
      try { await write(sessionId); }
      catch { controller.store.setState(s => ({...s, lastError:t("message.copyFailed")})); }
    }});
    const location = item.workspaceCoordinates ?? workspace;
    const apps = location && location.location.kind === "local" ? openIn?.(location.path) : undefined;
    const submenu = apps && {id:"open-in", label:t("openIn.menu"), children:[] as ContextCommand[]};
    if (submenu) actions.push(submenu);
    if (archive) actions.push({id:item.archived ? "unarchive" : "archive",
      label:item.archived ? t("nav.unarchive") : t("archive.title"), separatorBefore:true, onSelect:() => archive.click()});

    if (archive) actions.push({id:"delete", label:t("delete.action"), danger:true,
      onSelect:() => confirmDelete(root, controller, item)});

    menu ??= createContextMenu(doc);
    menu.open(trigger, actions, point, (host, dismiss) => {
      const rowWrapper = trigger !== row ? row.parentElement : null;
      rowWrapper?.classList.add("is-menu-open");
      const releases: (() => void)[] = [];
      const glyphs = handles["contextMenu.icon"];
      for (const button of host.querySelectorAll<HTMLButtonElement>("[data-menu-action]")) {
        if (apps && submenu && button.dataset.menuAction === submenu.id) {
          button.hidden = button.disabled = true;
          void apps.then(commands => {
            if (!button.isConnected) return;
            if (!commands.length) return button.remove();
            submenu.children = commands;
            button.hidden = button.disabled = false;
          });
        }
        const key = "workspace." + button.dataset.menuAction;
        const glyph = doc.createElement("span");
        glyph.setAttribute("aria-hidden", "true");
        button.prepend(glyph);
        const fallback = icon(doc, icons[button.dataset.menuAction!]!);
        if (glyphs) releases.push(glyphs.mountOutlet(glyph, {entryKey:key, props:{icon:{key}}, fallback}).dispose);
        else glyph.append(fallback);
      }
      const content = handles["contextMenu.content"];
      if (content) {
        const extra = doc.createElement("div");
        extra.dataset.slot = "contextMenu.content";
        host.insertBefore(extra, archive ? host.lastChild : null);
        releases.push(content.mountOutlet(extra, {
          entryKey:"session", props:valid => ({target, dismiss() { if (valid()) dismiss(); }}),
          focusOnRemoval:() => host.querySelector("button")!.focus(),
        }).dispose);
      }
      if (trigger !== row) releases.push(slots.subscribeFactory("contextMenu.button", () => {
        menu!.close();
        row.focus();
      }));
      return () => {
        rowWrapper?.classList.remove("is-menu-open");
        for (const release of releases) release();
      };
    });
  }

  function openRow(event: MouseEvent | KeyboardEvent) {
    const row = (event.target as Element).closest<HTMLButtonElement>(".rsi-session-item");
    if (!row || event.defaultPrevented) return;
    const current = binding(row);
    if (current.item.draftKind) return;
    event.preventDefault();
    open(current, row, event instanceof MouseEvent ? event : undefined);
  }
  root.addEventListener("contextmenu", openRow);
  root.addEventListener("keydown", event => { if (isMenuKey(event)) openRow(event); });

  function findRow(id: string) {
    return root.querySelector<HTMLButtonElement>(`[data-session-id="${CSS.escape(id)}"]`);
  }

  function watch() {
    let removeItems: (() => void) | undefined;
    let visible = true;
    const sync = createSlotRefresh(() => {
      if (!visible || !slots.contributionsFor(itemSlot).length) {
        removeItems?.();
        removeItems = undefined;
      } else removeItems ??= slots.register({
        slot:"contextMenu.content", key:"session", id:"session-items", pluginId:"workbench", order:1000,
        render(host, ctx) {
          const {target, dismiss} = ctx.props as {target:{value:SessionValue}; dismiss(): void};
          return handles[itemSlot]?.mountOutlet(host, {
            props:valid => ({...target.value, dismiss() { if (valid()) dismiss(); }}),
            focusOnRemoval:() => host.closest('[role="menu"]')?.querySelector("button")?.focus(),
          }).dispose;
        },
      });
    });
    const removeButton = slots.register({
      slot:"sidebar.workspaces.session.row.action", id:"session-menu", pluginId:"workbench", order:0,
      render(host, ctx) {
        const value = ctx.props as SessionValue;
        const release = slots.mountFactory("contextMenu.button", host, valid => {
          const name = value.displayTitle || conversationTitle(null);
          return {
            target:{kind:"session", value}, label:t("nav.sessionActions", {name}), size:"row",
            toggle(button: HTMLButtonElement) {
              if (!valid()) return;
              open(binding(findRow(value.sessionId)!), button);
            },
          };
        });
        return () => {
          if (menu?.opener && host.contains(menu.opener)) {
            menu.close();
            findRow(value.sessionId)?.focus();
          }
          release();
        };
      },
    });
    const stopItems = slots.subscribe(itemSlot, sync);
    sync();
    return () => {
      visible = false;
      stopItems();
      removeButton();
      menu?.dispose();
      sync();
    };
  }
  return {watch, get active() { return !!menu?.opener; }, retire(row: HTMLButtonElement) {
    if (menu?.opener && row.parentElement!.contains(menu.opener)) menu.close();
  }};
}
