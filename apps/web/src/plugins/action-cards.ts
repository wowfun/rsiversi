import type { CopyText } from "../primitives/copy-button.ts";
import { reviewPackage } from "./plugin-controls.ts";
import { localeStore, t } from "../kernel/i18n.ts";
import type { SlotRegistry } from "../kernel/slots.ts";
import { ACTION_CARDS, ActionDecisions, CardIssue, PAGE_SLOTS, type PageSlot, type PluginReceipt } from "../models/action-decisions.ts";
import type { WorkbenchController } from "../models/session-store.ts";
import { packageOffer, selectedDigest } from "../models/package-market.ts";
import { icon } from "../primitives/icon.ts";
import type { ActionCard } from "../features/conversation/action-cards.ts";
import { renderSafeMarkdown } from "./markdown.ts";

interface PageNavigation {
  slots: SlotRegistry;
  openView(id:string): void;
  openPanel(id:string): void;
  closePanel(): void;
}

export function createActionCards(panes: HTMLElement, controller: WorkbenchController,
    copyCode: CopyText, navigation:PageNavigation, inspect: () => void, startAuthoringDraft: (text:string) => void) {
  const doc = panes.ownerDocument;
  const mounted = new Map<HTMLElement, {card:ActionCard; draw:() => void; locale:string}>();
  let selection: ReturnType<typeof select> | undefined;
  const entries = new Map<number, {slot:PageSlot; name?:string; release:() => void}>();
  let sidebar: HTMLElement | undefined;

  function closePage() {
    if (!sidebar) return;
    sidebar.remove();
    panes.classList.remove("has-action-page");
    sidebar = undefined;
  }

  function mountPage(host:HTMLElement, answer:number, title:string, content:string, slot:PageSlot) {
    const view = doc.createElement("section");
    view.className = "rsi-card-page";
    view.dataset.placement = slot;
    view.dataset.answer = String(answer);
    view.setAttribute("aria-label", title);
    function close() {
      if (slot === "sidebar-left") navigation.closePanel();
      else if (slot === "page") navigation.openView("chat");
      else closePage();
      panes.querySelector<HTMLButtonElement>('[data-action-card="' + answer + '"] [data-action="open-page"]')
        ?.focus({preventScroll:true});
    }
    view.onkeydown = event => {
      if (event.key !== "Escape" || event.defaultPrevented) return;
      event.stopPropagation();
      close();
    };
    let focus:HTMLElement = view;
    if (slot === "sidebar-left") view.tabIndex = -1;
    else {
      const header = doc.createElement("header");
      const heading = doc.createElement("h2");
      heading.textContent = title;
      const back = doc.createElement("button");
      back.type = "button";
      back.className = "rsi-btn";
      back.dataset.action = "close-page";
      back.textContent = t("settings.close");
      back.onclick = close;
      focus = back;
      header.append(heading, back);
      view.append(header);
    }
    const body = doc.createElement("article");
    body.className = "rsi-entry-body";
    renderSafeMarkdown(body, content, copyCode);
    view.append(body);
    host.append(view);
    if (slot === "sidebar-right") {
      sidebar = view;
      panes.classList.add("has-action-page");
    }
    focus.focus();
    return () => view.remove();
  }

  function publishPage({answer, title, action}: ActionCard, slot:PageSlot, open = false) {
    if (action.kind !== "page") return;
    const {content, name} = action;
    if (open) closePage();
    if (slot === "sidebar-right") {
      if (open) mountPage(panes, answer, title, content, slot);
      return;
    }
    const id = ACTION_CARDS + "." + answer;
    if (!entries.has(answer)) {
      const entry = {id, title, pluginId:ACTION_CARDS, order:answer};
      const render = (host:HTMLElement) => mountPage(host, answer, title, content, slot);
      const {slots} = navigation;
      if (slot === "page") {
        const release = slots.register({...entry, slot:"conversation.view", render});
        entries.set(answer, {slot, name, release});
      } else {
        const body = slots.register({...entry, id:id + ".body", slot:"main.panel", key:id, render});
        const launcher = slots.register({...entry, slot:"sidebar.panellist", icon:"file",
          render(host) { host.append(icon(doc,"file")); },
        });
        entries.set(answer, {slot, name, release() { launcher(); body(); }});
      }
    }
    if (open) {
      if (slot === "page") navigation.openView(id);
      else navigation.openPanel(id);
    }
  }

  function refresh(answer?: number) {
    if (sidebar) {
      const state = selection?.ledger.get(Number(sidebar.dataset.answer));
      if ((state?.phase !== "created" && state?.phase !== "installed") || state.slot !== "sidebar-right") closePage();
    }
    for (const [key, entry] of entries) {
      if (answer !== undefined && answer !== key) continue;
      const state = selection?.ledger.get(key);
      if ((state?.phase === "created" && !entry.name || state?.phase === "installed" && state.name === entry.name)
          && entry.slot === state.slot) continue;
      entries.delete(key);
      entry.release();
    }
    for (const row of mounted.values()) {
      if (answer === undefined || answer === row.card.answer) row.draw();
    }
  }

  function select(session: string) {
    const ledger = new ActionDecisions(session, controller.mux);
    const lifetime = new AbortController();
    const {signal} = lifetime;
    let loading = false;
    let failed = false;
    async function read() {
      loading = true;
      failed = false;
      refresh();
      try { await ledger.read(signal); }
      catch { failed = true; }
      loading = false;
      if (!signal.aborted) refresh();
    }
    void read();
    return {ledger, lifetime, signal, read, get loading() { return loading; }, get failed() { return failed; }};
  }

  function reset() {
    selection?.lifetime.abort();
    selection = undefined;
    closePage();
    mounted.clear();
    for (const entry of entries.values()) entry.release();
    entries.clear();
  }

  function render(card: ActionCard, existing?: HTMLElement) {
    const session = controller.store.getSnapshot().activeSessionId!;
    if (selection?.ledger.session !== session) {
      reset();
      selection = select(session);
    }
    const current = selection;
    const {ledger, signal} = current;
    const locale = localeStore.getSnapshot();
    const previous = existing && mounted.get(existing);
    if (existing && previous?.card === card && previous.locale === locale) return existing;
    const row = existing ?? doc.createElement("section");
    row.dataset.actionCard = String(card.answer);
    row.className = "rsi-action-card";
    row.setAttribute("aria-label", card.title);
    const {answer, action} = card;
    let placement:PageSlot | "custom" = action.kind === "page" ? action.slot : "page";
    let custom = "";
    let issue = "";
    let busy = false;

    async function run(work: () => Promise<unknown>) {
      if (busy || signal.aborted) return;
      busy = true;
      issue = "";
      const focused = row.contains(doc.activeElement);
      row.setAttribute("aria-busy", "true");
      for (const control of row.querySelectorAll<HTMLButtonElement | HTMLSelectElement | HTMLTextAreaElement>("button, select, textarea")) control.disabled = true;
      try { await work(); }
      catch (error) {
        issue = error instanceof CardIssue ? error.message : "card.failed";
      }
      busy = false;
      if (signal.aborted) return;
      row.removeAttribute("aria-busy");
      refresh(issue === "card.conflict" ? undefined : answer);
      if (focused && !sidebar && doc.activeElement === doc.body) {
        const control = row.querySelector("button");
        control?.focus({preventScroll:true});
        control?.scrollIntoView({block:"nearest"});
      }
    }

    async function install(name:string, slot?:PageSlot) {
      const expected = ledger.revision;
      const offer = await packageOffer(controller.mux,name,signal);
      if (!offer) throw new CardIssue("card.noPlugin");
      if (offer.item.selected) throw new CardIssue("card.alreadyInstalled");
      const result = await reviewPackage(panes,controller.mux,signal,offer.item,offer.listing);
      if (!result || !("operation_id" in result)) return;
      await ledger.applyPlugin(answer,expected,result,signal,slot);
      if (slot && !signal.aborted && row.isConnected) publishPage(card,slot,true);
    }

    async function remove(receipt:PluginReceipt) {
      const expected = ledger.revision;
      const {name,digest,slot} = receipt;
      if (await selectedDigest(controller.mux,name,signal) !== digest) throw new CardIssue("card.changed");
      const result = await reviewPackage(panes,controller.mux,signal,{name,digest});
      if (result) await ledger.applyPlugin(answer,expected,result,signal,slot);
    }

    function draw() {
      if (busy) return;
      const state = ledger.get(answer);
      const buttons = doc.createElement("div");
      buttons.className = "rsi-card-controls";
      const status = doc.createElement("p");
      status.setAttribute("role", "status");
      function button(id: string, label: string, click: () => void, primary = false) {
        const el = doc.createElement("button");
        el.type = "button";
        el.dataset.action = id;
        el.textContent = t(label);
        el.className = primary ? "rsi-btn rsi-btn-primary" : "rsi-btn";
        el.onclick = click;
        buttons.append(el);
        return el;
      }
      const title = doc.createElement("h3");
      title.textContent = card.title;
      row.replaceChildren(title);
      if (action.kind !== "unavailable" && state?.phase !== "dismissed") {
        const category = doc.createElement("span");
        category.className = "rsi-card-kind";
        category.textContent = t(action.kind === "page" ? "card.personalized" : "card.official");
        row.prepend(category);
      }
      if (state?.phase !== "dismissed") {
        const brief = doc.createElement("p");
        brief.textContent = card.brief;
        row.append(brief);
      }
      if (current.loading) status.textContent = t("card.loading");
      else if (current.failed) {
        status.textContent = t("card.readFailed");
        button("reload-card", "feedback.retry", () => void current.read());
      } else if (state === null) {
        status.textContent = t("card.readFailed");
      } else if (state?.phase === "dismissed") {
        status.textContent = t("card.dismissed");
        button("restore-card", "card.restore", () => void run(() => ledger.save(answer,ledger.revision)));
      } else if (state?.phase === "created" && action.kind === "page" && !action.name) {
        publishPage(card,state.slot);
        status.textContent = t("card.created", {placement:t("card." + state.slot)});
        button("open-page", "card.open", () => publishPage(card,state.slot,true), true);
        button("undo-card", "card.undo", () => void run(() => ledger.save(answer,ledger.revision)));
      } else if (state?.phase === "changing") {
        status.textContent = t("card.uncertain");
        button("check-card","card.check",()=>void run(()=>ledger.reconcile(answer,state,signal)),true);
        button("inspect-plugins","card.inspect",inspect);
      } else if (state?.phase === "installed" && action.kind !== "unavailable" && action.name === state.name) {
        const slot = state.slot;
        status.textContent = t("market.installed",{name:state.name});
        if (slot && action.kind === "page") {
          publishPage(card,slot);
          button("open-page","card.open",()=>publishPage(card,slot,true),true);
        }
        button("undo-card","card.undo",()=>void run(()=>remove(state)));
        button("inspect-plugins","card.inspect",inspect);
      } else {
        if (state) status.textContent = t("card.readFailed");
        else if (action.kind === "page") {
          const select = doc.createElement("select");
          select.className = "rsi-select";
          const label = doc.createElement("label");
          label.append(t("card.placement"), select);
          for (const slot of [...PAGE_SLOTS,"custom"]) {
            const option = doc.createElement("option");
            option.value = slot;
            option.textContent = t("card." + slot);
            option.selected = slot === placement;
            select.append(option);
          }
          buttons.append(label);
          const create = action.name ? "card.review" : "card.create";
          const primary = button("create-page", create, () => {
            const slot = placement;
            if (slot === "custom") {
              startAuthoringDraft(t("card.request", {title:card.title, location:custom.trim(), description:card.brief}));
              return;
            }
            void run(async () => {
              if (action.name) return install(action.name,slot);
              await ledger.save(answer,ledger.revision,{phase:"created",slot});
              if (!signal.aborted && row.isConnected) publishPage(card,slot,true);
            });
          }, true);
          let editor: HTMLTextAreaElement | undefined;
          function updatePlacement() {
            placement = select.value as PageSlot | "custom";
            const writing = placement === "custom";
            if (!editor) {
              if (!writing) return;
              const input = doc.createElement("textarea");
              input.className = "rsi-input";
              input.rows = 2;
              input.maxLength = 1000;
              input.placeholder = t("card.customHint");
              input.setAttribute("aria-label", input.placeholder);
              input.value = custom;
              input.oninput = () => {custom = input.value; primary.disabled = !custom.trim();};
              primary.before(input);
              editor = input;
            }
            editor.hidden = !writing;
            primary.dataset.action = writing ? "draft-page" : "create-page";
            primary.textContent = t(writing ? "card.draft" : create);
            primary.disabled = writing && !custom.trim();
          }
          select.onchange = updatePlacement;
          if (placement === "custom") updatePlacement();
        } else if (action.kind === "plugin") {
          status.textContent = action.name;
          button("review-plugin","card.review",()=>void run(()=>install(action.name)),true);
        } else status.textContent = t("card.unavailable");
        if (issue) button("inspect-plugins","card.inspect",inspect);
        if (!state) button("dismiss-card", "card.dismiss", () => void run(() => ledger.save(answer,ledger.revision,{phase:"dismissed"})));
      }
      if (issue) status.textContent = t(issue);
      if (status.textContent) row.append(status);
      if (buttons.childElementCount) row.append(buttons);
    }
    mounted.set(row, {card, draw, locale});
    draw();
    return row;
  }
  return {render, reset, closePage, unmount: (el: HTMLElement) => mounted.delete(el)};
}
