import { t } from "../../kernel/i18n.ts";
import type { RegisteredSlotContribution, SlotAuthorityHandle, SlotRegistry } from "../../kernel/slots.ts";
import type { WorkbenchController } from "../../models/session-store.ts";
import { icon } from "../../primitives/icon.ts";
import { tabList } from "../../primitives/tab-list.ts";

interface ActiveView {
  entry: RegisteredSlotContribution;
  panel: HTMLElement;
  release?: () => void;
}

interface View {
  button: HTMLButtonElement;
  id: string;
  label: string;
  renderer?: RegisteredSlotContribution;
}

interface ViewOptions {
  controller: WorkbenchController;
  slots: SlotRegistry;
  actions?: SlotAuthorityHandle;
  mainArea: HTMLElement;
  transcript: HTMLElement;
  unpinned: Set<string>;
  covered(): boolean;
  onVisibilityChange(hidden: boolean): void;
}

export function createConversationViews({controller, slots, actions, mainArea, transcript, unpinned, covered, onVisibilityChange}: ViewOptions) {
  const doc = transcript.ownerDocument;
  const row = doc.createElement("div");
  row.className = "rsi-view-navigation";
  const tabs = tabList(doc);
  tabs.className = "rsi-segmented";
  row.append(tabs);

  let views = new Map<string, View>();
  let extra: string | undefined;
  let active: ActiveView | undefined;
  let menu: ReturnType<typeof createMenu> | undefined;
  let limit = Infinity;
  let resize: ResizeObserver | undefined;

  const selected = () => extra ?? controller.store.getSnapshot().viewMode;

  function open(id: string) {
    if (id === "chat" || id === "trajectory") {
      extra = undefined;
      if (controller.store.getSnapshot().viewMode !== id) {
        controller.store.setState(s => ({...s, viewMode:id}));
        return;
      }
    } else {
      if (!views.has(id)) return;
      extra = id;
    }
    select();
  }

  function select() {
    const id = selected();
    const current = views.get(id)!;
    const replaced = covered();
    if (row.hidden !== replaced) row.hidden = replaced;
    const shown = !mainArea.hidden && !replaced;
    const visible = current.button.parentElement === tabs;
    if (!current.renderer) {
      const attribute = visible ? "aria-labelledby" : "aria-label";
      const name = visible ? current.button.id : current.label;
      if (transcript.getAttribute(attribute) !== name) {
        transcript.removeAttribute(visible ? "aria-label" : "aria-labelledby");
        transcript.setAttribute(attribute,name);
      }
    }
    const focusable = visible ? current.button : views.get("chat")!.button;
    for (const {button, renderer} of views.values()) {
      const tabIndex = button === focusable ? 0 : -1;
      if (button.tabIndex !== tabIndex) button.tabIndex = tabIndex;
      const chosen = button === current.button;
      if (button.getAttribute("aria-selected") !== String(chosen)) button.setAttribute("aria-selected", String(chosen));
      const panel = renderer ? (chosen && shown ? "rsi-session-view" : null) : transcript.id;
      if (button.getAttribute("aria-controls") !== panel) {
        if (panel) button.setAttribute("aria-controls", panel);
        else button.removeAttribute("aria-controls");
      }
    }
    if (menu) {
      menu.button.toggleAttribute("data-current", !visible);
      const label = t("view.moreViews");
      const title = visible ? label : label + " · " + current.label;
      if (menu.button.title !== title) {
        menu.button.title = title;
        menu.button.setAttribute("aria-label", title);
      }
    }

    const entry = shown ? current.renderer : undefined;
    const hideTranscript = !shown || !!entry;
    if (active?.entry === entry && transcript.hidden === hideTranscript) return;
    const restore = active?.panel.contains(doc.activeElement);
    closeView();
    onVisibilityChange(hideTranscript);
    if (entry) {
      const panel = doc.createElement("section");
      panel.id = "rsi-session-view";
      panel.dataset.slot = "conversation.view";
      panel.setAttribute("role", "tabpanel");
      panel.setAttribute("aria-label", current.label);
      panel.tabIndex = 0;
      transcript.after(panel);
      const view: ActiveView = {entry, panel};
      active = view;
      const release = slots.mountContribution(entry, panel, "view:" + id, valid => ({
        openView(next: string) { if (valid() && active === view) open(next); },
      }));
      // A renderer may redirect or unregister before returning its disposer.
      if (active !== view) { release(); return; }
      view.release = release;
    }
    if (restore && shown) (visible ? current.button : menu?.button)?.focus();
  }

  function closeView() {
    const previous = active;
    active = undefined;
    previous?.release?.();
    previous?.panel.remove();
  }

  function draw() {
    const focused = tabs.contains(doc.activeElement) ? doc.activeElement : null;
    const folded: View[] = [];
    let cursor = tabs.firstElementChild;
    let count = 0;
    for (const view of views.values()) {
      if (menu && view.id !== "chat" && (unpinned.has(view.id) || (view.renderer && count >= limit))) {
        folded.push(view);
        continue;
      }
      count++;
      if (cursor === view.button) cursor = cursor.nextElementSibling;
      else tabs.insertBefore(view.button, cursor);
    }
    while (tabs.childElementCount > count) tabs.lastElementChild!.remove();
    menu?.update(folded);
    select();
    if (focused && !focused.isConnected) (menu?.button ?? views.get(selected())?.button)?.focus();
  }

  function createTab(id:string) {
    const button = doc.createElement("button");
    button.type = "button";
    if (id === "chat" || id === "trajectory") button.id = "rsi-tab-" + id;
    button.dataset.viewMode = id;
    button.setAttribute("role", "tab");
    button.className = "rsi-seg-btn";
    button.onclick = () => { if (button.parentElement === tabs) open(id); };
    return button;
  }

  function createMenu(handle: SlotAuthorityHandle) {
    const button = doc.createElement("button");
    button.type = "button";
    button.className = "rsi-btn-ghost";
    button.append(icon(doc,"more"));
    button.dataset.action = "more-views";
    button.setAttribute("aria-haspopup", "dialog");
    const panel = doc.createElement("div");
    panel.className = "rsi-view-choices";
    panel.popover = "auto";
    panel.setAttribute("role","dialog");
    button.popoverTargetElement = panel;
    row.append(button, panel);
    const outlet = handle.mountOutlet(panel, {visible:false, focusOnRemoval: () => button.focus()});
    let entries: View[] = [];
    function dismiss() {
      panel.hidePopover();
      button.focus();
    }
    panel.onbeforetoggle = event => {
      if (event.newState === "closed") { outlet.show(false); return; }
      outlet.update({visible:true, props: valid => ({
        entries: entries.map(({id,label}) => ({id,label,pinned:!unpinned.has(id),active:id===selected()})),
        onOpen(id:string) {
          if (!valid()) return;
          dismiss();
          open(id);
        },
        onPinnedChange(id:string, pinned:boolean) {
          if (!valid() || id === "chat") return;
          if (pinned) unpinned.delete(id);
          else unpinned.add(id);
          dismiss();
          draw();
        },
        onDismiss() { if (valid()) dismiss(); },
      })});
    };
    panel.ontoggle = () => {
      if (panel.matches(":popover-open")) panel.querySelector<HTMLElement>("button:enabled")?.focus();
    };
    return {
      button, panel,
      update(next:View[]) {
        if (panel.matches(":popover-open")) dismiss();
        entries = next;
      },
      dispose() {
        outlet.dispose();
        panel.remove();
        button.remove();
      },
    };
  }

  function refresh() {
    const entries = slots.contributionsFor("conversation.view");
    const previous = views;
    views = new Map();
    function add(id:string, label:string, renderer?:RegisteredSlotContribution) {
      const button = previous.get(id)?.button ?? createTab(id);
      if (button.textContent !== label) button.textContent = label;
      if (renderer) button.title = label;
      else button.removeAttribute("title");
      views.set(id, {id, label, renderer, button});
    }
    add("chat", t("view.chat"));
    const coding = controller.preferences.store.getSnapshot().coding_tools !== false;
    if (coding) add("trajectory", t("view.trajectory"));
    for (const entry of entries) {
      if (!coding && entry.id === "trajectory") continue;
      if (!views.get(entry.id)?.renderer) add(entry.id, entry.title ?? entry.id, entry);
    }
    if (extra && !views.has(extra)) extra = undefined;
    for (const id of unpinned) if (!views.has(id)) unpinned.delete(id);
    tabs.setAttribute("aria-label", t("view.tabs"));
    if (actions && slots.contributionsFor(actions.name).length) {
      menu ??= createMenu(actions);
      menu.panel.setAttribute("aria-label", t("view.moreViews"));
    } else if (menu) {
      menu.dispose();
      menu = undefined;
    }
    if (menu && entries.length) {
      if (!resize) {
        resize = new doc.defaultView!.ResizeObserver(([entry]) => {
          const next = Math.max(1, Math.floor((entry!.contentRect.width - 48) / 120));
          if (limit === next) return;
          limit = next;
          draw();
        });
        resize.observe(row);
      }
    } else if (resize) {
      resize.disconnect();
      resize = undefined;
      limit = Infinity;
    }
    row.classList.toggle("is-extended", !!menu || !!entries.length);
    draw();
  }

  const releaseViews = slots.subscribe("conversation.view", refresh);
  const releaseMenu = actions && slots.subscribe(actions.name, refresh);
  refresh();
  return {
    element:row, refresh, open,
    get panel() { return active?.panel; },
    syncVisibility() {
      if ((mainArea.hidden || covered()) && menu?.panel.matches(":popover-open")) menu.panel.hidePopover();
      select();
    },
    selectNative() { extra = undefined; select(); },
    releaseSession() {
      extra = undefined;
      if (menu?.panel.matches(":popover-open")) menu.panel.hidePopover();
      closeView();
    },
    dispose() {
      releaseViews();
      releaseMenu?.();
      resize?.disconnect();
      menu?.dispose();
      closeView();
      tabs.replaceChildren();
    },
  };
}
