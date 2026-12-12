import type { CopyText } from "../features/conversation/copy-button.ts";
import { localeStore, t } from "../kernel/i18n.ts";
import { ActionDecisions, CardIssue, PAGE_SLOTS, reviewPlugin, type PageSlot } from "../models/action-decisions.ts";
import type { WorkbenchController } from "../models/session-store.ts";
import type { LeafPreview } from "../models/setup-store.ts";
import type { ActionCard } from "../features/conversation/action-cards.ts";
import { renderSafeMarkdown } from "./markdown.ts";

export function createActionCards(panes: HTMLElement, controller: WorkbenchController,
    copyCode: CopyText, inspect: () => void) {
  const doc = panes.ownerDocument;
  const mounted = new Map<HTMLElement, {card:ActionCard; draw:() => void; locale:string}>();
  let selection: ReturnType<typeof select> | undefined;
  let page: HTMLElement | undefined;

  function closePage() {
    page?.remove();
    page = undefined;
  }

  function openPage(card: ActionCard, slot: PageSlot, row: HTMLElement) {
    if (card.action.kind !== "page") return;
    closePage();
    const view = doc.createElement("section");
    page = view;
    view.className = "rsi-card-page";
    view.dataset.placement = slot;
    view.dataset.answer = String(card.answer);
    view.setAttribute("aria-labelledby", "rsi-card-page-title");
    const header = doc.createElement("header");
    const title = doc.createElement("h2");
    title.id = "rsi-card-page-title";
    title.textContent = card.title;
    const close = doc.createElement("button");
    close.type = "button";
    close.className = "rsi-btn";
    close.dataset.action = "close-page";
    close.textContent = t("settings.close");
    close.onclick = () => {
      closePage();
      row.querySelector<HTMLButtonElement>('[data-action="open-page"]')?.focus({preventScroll:true});
    };
    view.onkeydown = event => {
      if (event.key === "Escape") {
        event.stopPropagation();
        close.click();
      }
    };
    header.append(title, close);
    const body = doc.createElement("article");
    body.className = "rsi-entry-body";
    renderSafeMarkdown(body, card.action.content, copyCode);
    view.append(header, body);
    panes.insertBefore(view, slot === "sidebar-right" ? null : panes.querySelector(".rsi-pane-main"));
    close.focus();
  }

  function refresh(answer?: number) {
    if (page && selection?.ledger.get(Number(page.dataset.answer))?.phase !== "created") closePage();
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
    let placement = action.kind === "page" ? action.slot : undefined;
    let review: LeafPreview | undefined;
    let issue = "";
    let busy = false;

    async function run(work: () => Promise<unknown>) {
      if (busy || signal.aborted) return;
      busy = true;
      issue = "";
      const focused = row.contains(doc.activeElement);
      row.setAttribute("aria-busy", "true");
      for (const control of row.querySelectorAll<HTMLButtonElement | HTMLSelectElement>("button, select")) control.disabled = true;
      try { await work(); }
      catch (error) {
        issue = error instanceof CardIssue ? error.message : "card.failed";
        review = undefined;
      }
      busy = false;
      if (signal.aborted) return;
      row.removeAttribute("aria-busy");
      refresh(issue === "card.conflict" ? undefined : answer);
      if (focused && !page && doc.activeElement === doc.body) {
        const control = row.querySelector("button");
        control?.focus({preventScroll:true});
        control?.scrollIntoView({block:"nearest"});
      }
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
      }
      const title = doc.createElement("h3");
      title.textContent = card.title;
      row.replaceChildren(title);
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
      } else if (state?.phase === "created" && action.kind === "page") {
        status.textContent = t("card.created", {placement:t("card." + state.slot)});
        button("open-page", "card.open", () => openPage(card,state.slot,row), true);
        button("undo-card", "card.undo", () => void run(() => ledger.save(answer,ledger.revision)));
      } else if (state?.phase === "changing") {
        status.textContent = t("card.uncertain");
        button("inspect-plugins", "card.inspect", inspect);
      } else if (review) {
        const proposal = review;
        status.textContent = t(proposal.enabled ? "card.confirmEnable" : "card.confirmDisable",
          {profile:proposal.target.profile, leaf:proposal.target.leaf, plugin:proposal.plugin});
        button("confirm-card", proposal.enabled ? "card.enable" : "card.disable", () => {
          review = undefined;
          void run(() => ledger.applyPlugin(answer,ledger.revision,proposal,controller.setup));
        }, true);
        button("cancel-card", "common.cancel", () => {
          review = undefined;
          draw();
          row.querySelector("button")?.focus();
        });
      } else {
        if (action.kind === "page") {
          const select = doc.createElement("select");
          select.className = "rsi-select";
          select.setAttribute("aria-label", t("card.placement"));
          for (const slot of PAGE_SLOTS) {
            const option = doc.createElement("option");
            option.value = slot;
            option.textContent = t("card." + slot);
            option.selected = slot === placement;
            select.append(option);
          }
          select.onchange = () => { placement = select.value as PageSlot; };
          buttons.append(select);
          button("create-page", "card.create", () => void run(async () => {
            await ledger.save(answer,ledger.revision,{phase:"created", slot:placement!});
            if (!signal.aborted && row.isConnected) openPage(card,placement!,row);
          }),true);
        } else if (action.kind === "plugin") {
          if (state?.phase === "enabled" || state?.phase === "disabled") {
            status.textContent = t(state.phase === "enabled" ? "card.enabled" : "card.disabled", {plugin:action.name})
              + " " + t("card.runtime." + state.application) + (state.synced ? "" : " " + t("card.unsynced"));
          } else status.textContent = action.name;
          const undo = state?.phase === "enabled" ? state : undefined;
          if (!state || undo?.version) {
            button(undo ? "undo-card" : "review-plugin",undo ? "card.undo" : "card.review", () => void run(async () => {
              review = await reviewPlugin(controller.setup, action.name, signal, undo);
            }), !state);
          }
          if (state || issue) button("inspect-plugins", "card.inspect", inspect);
        } else status.textContent = t("card.unavailable");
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
