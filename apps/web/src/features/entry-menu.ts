import { t } from "../kernel/i18n.ts";
import type { SlotRegistry } from "../kernel/slots.ts";
import { icon } from "../primitives/icon.ts";

type Region = "sidebar" | "conversation" | "guide";

export function entryMenu(browse: () => void, start: (prompt: string) => void) {
  return (region: Region) => [
    {
      id: "browse-plugins", icon: "plugins",
      get label() { return t("nav.browsePlugins"); },
      onSelect: browse,
    },
    {
      id: "draft-plugin", icon: "plus-sm",
      get label() { return t("nav.createPlugin"); },
      onSelect: () => start(t(region === "sidebar" ? "nav.pluginPrompt" : region === "guide" ? "nav.guidePrompt" : "nav.viewPrompt")),
    },
  ] as const;
}

export type EntryMenu = ReturnType<typeof entryMenu>;

export function registerConversationMenu(slots: SlotRegistry, menu: EntryMenu) {
  return slots.forGeneration("rsi.plugins", "rsi.plugins").register({
    slot: "conversation.session.header.views.actions", id: "entry-menu", order: -10,
    render(host, ctx) {
      const doc = host.ownerDocument;
      const {entries, onOpen, onDismiss} = ctx.props as {
        entries: {id: string; label: string; active: boolean}[];
        onOpen(id: string): void;
        onDismiss(): void;
      };
      const list = doc.createElement("div");
      list.className = "rsi-entry-menu";
      for (const {id, label, active} of entries) {
        const item = doc.createElement("button");
        item.type = "button";
        item.className = "rsi-btn-ghost";
        item.textContent = label;
        if (active) {
          item.setAttribute("aria-current", "true");
          item.append(icon(doc, "check"));
        }
        item.onclick = () => onOpen(id);
        list.append(item);
      }
      if (entries.length) list.append(doc.createElement("hr"));
      for (const command of menu("conversation")) {
        const item = doc.createElement("button");
        item.type = "button";
        item.className = "rsi-btn-ghost";
        item.dataset.action = command.id;
        item.append(icon(doc, command.icon), command.label);
        item.onclick = () => {
          if (!ctx.isActionValid()) return;
          onDismiss();
          command.onSelect();
        };
        list.append(item);
      }
      host.append(list);
    },
  });
}
