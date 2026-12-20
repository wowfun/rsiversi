import { reviewChoiceLabel, sandboxLabels, t } from "../kernel/i18n.ts";
import type { SlotAuthorityHandle, SlotOutletController, SlotRegistry } from "../kernel/slots.ts";
import { renderSafeMarkdown } from "./markdown.ts";
import type { PendingApprovalItem, PendingQuestionItem, WorkbenchController } from "../models/session-store.ts";

async function sendDecision(card: HTMLElement, controls: HTMLFieldSetElement, send: () => Promise<boolean>) {
  if (controls.disabled || !card.isConnected) return;
  const doc = card.ownerDocument;
  const focused = doc.activeElement;
  controls.disabled = true;
  card.setAttribute("aria-busy", "true");
  if (!await send() && card.isConnected) {
    controls.disabled = false;
    card.removeAttribute("aria-busy");
    if (doc.activeElement === doc.body && focused instanceof HTMLElement && controls.contains(focused)) focused.focus();
  }
}

function approvalCard(doc: Document, controller: WorkbenchController, approval: PendingApprovalItem, tool?: string) {
  const card = doc.createElement("div");
  card.className = "rsi-interaction-card";
  card.dataset.approvalId = approval.id;
  const title = doc.createElement("strong");
  const reason = doc.createElement("p");
  card.append(title, reason);
  if (approval.review) {
    const review = approval.review;
    const details = doc.createElement("dl");
    details.className = "rsi-approval-details rsi-review-document";
    details.tabIndex = 0;
    const row = (label: string) => {
      const term = doc.createElement("dt");
      term.dataset.label = label;
      const value = doc.createElement("dd");
      details.append(term, value);
      return value;
    };
    if (review.execution) {
      const location = review.execution.binding.location;
      const value = row("approval.location");
      if (location.kind === "local") value.dataset.label = "approval.local";
      else value.textContent = `SSH · ${location.target}`;
      if (review.execution.workspace !== review.cwd) row("approval.workspace").textContent = review.execution.workspace;
    }
    row("approval.cwd").textContent = review.cwd;
    row("approval.sandbox").dataset.label = sandboxLabels[review.sandbox];
    const code = (label: string, text: string) => {
      const pre = doc.createElement("pre");
      pre.textContent = text;
      row(label).append(pre);
    };
    const args = review.arguments;
    if ((tool === "bash" || tool === "pwsh") && args && typeof args === "object" &&
        "command" in args && typeof args.command === "string" && args.command) {
      const {command, ...options} = args;
      code("approval.command", command);
      if (Object.keys(options).length) code("approval.arguments", JSON.stringify(options, null, 2));
    } else {
      code("approval.arguments", JSON.stringify(args, null, 2));
    }
    card.append(details);
  }
  const bar = doc.createElement("fieldset");
  bar.className = "rsi-approval-actions rsi-composer-group";
  let remember: HTMLInputElement | undefined;
  if (tool && approval.review?.can_remember) {
    const label = doc.createElement("label");
    label.className = "rsi-approval-remember";
    remember = doc.createElement("input");
    remember.type = "checkbox";
    remember.dataset.action = "remember-tool";
    const caption = doc.createElement("span");
    caption.dataset.label = "approval.remember";
    label.append(remember, caption);
    bar.append(label);
  }
  function decision(allow:boolean) {
    const button = doc.createElement("button");
    button.type = "button";
    button.className = allow ? "rsi-btn rsi-btn-primary" : "rsi-btn rsi-btn-danger";
    button.dataset.action = allow ? "approve-tool" : "deny-tool";
    button.addEventListener("click", () => sendDecision(card, bar,
      () => controller.answerApproval(approval, allow, remember?.checked ? tool : undefined)));
    bar.append(button);
    return button;
  }
  const approve = decision(true);
  const deny = decision(false);
  function label() {
    if (remember) {
      const owner = controller.hostOwner.getSnapshot() === true;
      remember.parentElement!.hidden = !owner;
      if (!owner) remember.checked = false;
    }
    approve.textContent = t(remember?.checked ? "approval.rememberAllow" : "approval.approve");
    deny.textContent = t(remember?.checked ? "approval.rememberDeny" : "approval.deny");
  }
  remember?.addEventListener("change", label);
  card.append(bar);
  return {element:card, label};
}

function questionCard(doc: Document, controller: WorkbenchController, session:string, question: PendingQuestionItem) {
  const form = doc.createElement("form");
  form.className = "rsi-interaction-card";
  form.dataset.questionId = question.id;
  const title = doc.createElement("strong");
  const controls = doc.createElement("fieldset");
  controls.className = "rsi-review-controls";
  form.append(title, controls);
  const draft = controller.questionDrafts.restore(session, question);
  let page = draft?.page ?? 0;
  let dirty = false;
  const values = () => inputs.map(input => input.value);
  function save() {
    if (!dirty) return;
    dirty = false;
    controller.questionDrafts.save(session,question,page,values());
  }
  const inputs = question.questions.map((item,i) => {
    const field = doc.createElement("div");
    field.className = "rsi-field";
    const prompt = doc.createElement("p");
    prompt.textContent = item.prompt;
    field.append(prompt);
    const input = doc.createElement("input");
    input.type = "text";
    input.className = "rsi-input";
    input.setAttribute("aria-label", item.prompt);
    input.value = draft?.answers[i] ?? "";
    if (item.options.length) {
      const options = doc.createElement("div");
      options.className = "rsi-question-choices";
      const showChoice = () => {
        for (const button of options.children) {
          const pressed = String(button.textContent === input.value);
          if (button.ariaPressed !== pressed) button.ariaPressed = pressed;
        }
      };
      input.addEventListener("input", showChoice);
      for (const text of item.options) {
        const button = doc.createElement("button");
        button.type = "button";
        button.className = "rsi-question-choice";
        button.textContent = text;
        button.addEventListener("click", () => {
          input.value = text;
          showChoice();
          dirty = true;
          save();
        });
        options.append(button);
      }
      showChoice();
      field.append(options);
    }
    field.append(input);
    controls.append(field);
    return input;
  });
  const footer = doc.createElement("div");
  footer.className = "rsi-composer-group rsi-question-navigation";
  const back = doc.createElement("button");
  back.type = "button";
  back.className = "rsi-btn";
  const submit = doc.createElement("button");
  submit.type = "submit";
  submit.className = "rsi-btn rsi-btn-primary";
  footer.append(back, submit);
  controls.append(footer);

  function label() {
    title.textContent = inputs.length > 1 ? t("question.page", {page:page+1, count:inputs.length}) : t("question.title");
    submit.textContent = t(page === inputs.length-1 ? "question.submit" : "question.next");
    back.textContent = t("question.back");
    for (const input of inputs) input.placeholder = t("question.placeholder");
  }
  function show(index:number) {
    page = index;
    label();
    back.hidden = page === 0;
    inputs.forEach((input,i) => { input.parentElement!.hidden = i !== page; });
    if (form.isConnected) {
      dirty = true;
      save();
      inputs[page]!.focus();
    }
  }
  show(page);
  back.addEventListener("click", () => show(page-1));
  form.addEventListener("input", () => { dirty = true; });
  form.addEventListener("change", save);
  doc.defaultView?.addEventListener("pagehide",save);
  form.addEventListener("submit", event => {
    event.preventDefault();
    if (controls.disabled) return;
    const missing = inputs.findIndex((input,i) => i <= page && !input.value.trim());
    if (missing >= 0) {
      show(missing);
      inputs[missing]!.setCustomValidity(t("question.incomplete"));
      inputs[missing]!.reportValidity();
      inputs[missing]!.setCustomValidity("");
    } else if (page < inputs.length - 1) {
      show(page + 1);
    } else {
      save();
      void sendDecision(form, controls, () => controller.answerQuestion(question.id, {answers:values()}));
    }
  });
  return {element:form, label, release() {
    doc.defaultView?.removeEventListener("pagehide",save);
    if (controller.store.getSnapshot().activeSessionId !== session) save();
  }};
}

function reviewCard(doc: Document, controller: WorkbenchController, question: PendingQuestionItem,
  review: NonNullable<PendingQuestionItem["review"]>) {
  const card = doc.createElement("section");
  card.className = "rsi-interaction-card";
  card.dataset.questionId = question.id;
  const heading = doc.createElement("strong");
  const documentText = doc.createElement("div");
  documentText.className = "rsi-review-document rsi-entry-body";
  renderSafeMarkdown(documentText, question.questions[0]!.prompt);
  documentText.tabIndex = 0;
  const controls = doc.createElement("fieldset");
  controls.className = "rsi-review-controls";
  const label = doc.createElement("label");
  const feedback = doc.createElement("textarea");
  feedback.className = "rsi-input";
  feedback.rows = 2;
  feedback.maxLength = 4096;
  label.append(doc.createElement("span"), feedback);
  const choices = doc.createElement("div");
  choices.className = "rsi-composer-group";
  for (const choice of review.choices) {
    const button = doc.createElement("button");
    button.type = "button";
    button.className = "rsi-btn";
    button.addEventListener("click", () => sendDecision(card, controls, () =>
      controller.answerQuestion(question.id, {
        answers: [], review: {binding:review.binding, choice_id:choice.id, feedback:feedback.value.trim() ? feedback.value : null},
      })));
    choices.append(button);
  }
  controls.append(label, choices);
  card.append(heading, documentText, controls);
  return card;
}

interface Card {
  readonly element: HTMLElement;
  readonly requestKey: string;
  readonly revision?: string | undefined;
  outlet?: SlotOutletController | undefined;
  frame?: HTMLElement;
  release?(): void;
  label?(): void;
  wait?: {deadline:number; bar:HTMLElement; remaining:HTMLElement; hold:HTMLButtonElement} | undefined;
}

export function createInteractionCards(
  zone: HTMLElement, controller: WorkbenchController, slots: SlotRegistry,
  detail?: SlotAuthorityHandle, actions?: SlotAuthorityHandle,
) {
  const doc = zone.ownerDocument;
  let previous = new Map<string, Card>();
  let serial = 0;
  let timer:number | undefined;

  function countdown(card:Card, deadline:number | null, hold:()=>Promise<void>) {
    if (deadline == null) {
      card.wait?.bar.remove();
      card.wait = undefined;
      return;
    }
    if (!card.wait) {
      const bar = doc.createElement("div");
      bar.className = "rsi-interaction-deadline";
      const remaining = doc.createElement("span");
      remaining.setAttribute("role","timer");
      const button = doc.createElement("button");
      button.type = "button";
      button.className = "rsi-btn-ghost";
      button.dataset.action = "hold";
      button.addEventListener("click", async () => {
        if (!bar.isConnected) return;
        button.disabled = true;
        await hold();
        button.disabled = false;
      });
      bar.append(remaining,button);
      card.element.insertBefore(bar,card.element.lastElementChild);
      card.wait = {deadline,bar,remaining,hold:button};
    }
    card.wait.deadline = deadline;
    card.wait.hold.textContent = t("interaction.hold");
  }

  function tick() {
    const now = Date.now();
    let running = false;
    for (const {wait} of previous.values()) {
      if (!wait) continue;
      const seconds = Math.ceil((wait.deadline-now)/1000);
      const text = seconds > 0 ? t("interaction.remaining",{seconds}) : t("interaction.expiring");
      if (wait.remaining.textContent !== text) wait.remaining.textContent = text;
      running ||= seconds > 0;
    }
    if (running && timer === undefined) timer = doc.defaultView?.setTimeout(() => {
      timer = undefined;
      tick();
    },1000);
  }

  function supplement(card: Card, owner: SlotAuthorityHandle, props: Record<string, unknown>) {
    const el = card.element;
    el.tabIndex = -1;
    const host = doc.createElement("div");
    el.insertBefore(host, el.lastElementChild);
    card.outlet = owner.mountOutlet(host, {
      visible:false, props, instanceId:owner.name + ":" + card.requestKey,
      focusOnRemoval: () => el.focus({preventScroll:true}),
    });
  }

  function retire(card: Card) {
    (card.frame ?? card.element).remove();
    card.release?.();
    card.outlet?.dispose();
  }

  function clear() {
    doc.defaultView?.clearTimeout(timer);
    timer = undefined;
    for (const card of previous.values()) retire(card);
    previous.clear();
    zone.hidden = true;
  }

  function render(localeChanged = false) {
    const { approvals, questions, activeSessionId } = controller.store.getSnapshot();
    if (!approvals.length && !questions.length) {
      if (previous.size) clear();
      return;
    }
    if (zone.hidden) zone.hidden = false;
    const next = new Map<string, Card>();
    for (const approval of approvals) {
      const key = `a/${approval.subject.session_id}/${approval.id}`;
      const revision = approval.review?.request_sha256;
      const existing = previous.get(key);
      const tool = /^run tool ([A-Za-z0-9][\w.-]*)$/.exec(approval.action)?.[1];
      let card = existing;
      if (!card || card.revision !== revision) {
        if (approval.review?.can_remember) controller.requestHostOwner(activeSessionId!);
        const {element, label} = approvalCard(doc, controller, approval, tool);
        const requestKey = String(++serial);
        const frame = doc.createElement("div");
        const callId = approval.id;
        const ownerSessionId = approval.subject.session_id;
        element.tabIndex = -1;
        card = {element, label, frame, requestKey, revision};
        if (detail && approval.review) supplement(card, detail, {callId, ownerSessionId});
        card.release = slots.mountFactory("conversation.approval.card", frame, valid => ({
          requestKey, callId, ownerSessionId,
          placeContent(host: HTMLElement) { if (valid()) host.append(element); },
        }), {
          instanceId:"approval:" + requestKey, requiredContent:element,
          focusOnRemoval:() => element.focus({preventScroll:true}),
        });
      }
      countdown(card, approval.deadline_ms, () => controller.holdInteraction({
        kind:"approval",owner:approval.subject.session_id,id:approval.id,
      }));
      const el = card.element;
      const title = tool ? t("approval.runTool", {tool}) : approval.action;
      if (el.firstChild!.textContent !== title) {
        el.firstChild!.textContent = title;
        el.lastElementChild!.setAttribute("aria-label", title);
      }
      const reason = el.children[1]!;
      const explanation = approval.reason === "Required by the execution policy" ? t("approval.executionPolicy") : approval.reason;
      if (reason.textContent !== explanation) reason.textContent = explanation;
      if (card !== existing || localeChanged) {
        card.label?.();
        for (const label of el.querySelectorAll<HTMLElement>(":scope > dl [data-label], :scope > fieldset [data-label]")) {
          label.textContent = t(label.dataset.label!);
        }
      }
      next.set(key, card);
    }
    for (const question of questions) {
      const key = `q/${activeSessionId}/${question.turn_id}/${question.id}`;
      const revision = question.review?.binding;
      const existing = previous.get(key);
      let card = existing;
      if (!card || card.revision !== revision) {
        const content = question.review
          ? {element:reviewCard(doc,controller,question,question.review)}
          : questionCard(doc,controller,activeSessionId!,question);
        card = {...content, revision, requestKey:String(++serial)};
        if (actions && question.review) supplement(card, actions, {
          requestKey:card.requestKey, review:{id:question.id, plan:question.questions[0]!.prompt},
        });
      }
      countdown(card, question.deadline_ms, () => controller.holdInteraction({kind:"question", id:question.id}));
      if (card !== existing || localeChanged) {
        const controls = card.element.lastElementChild!;
        if (question.review) {
          card.element.firstChild!.textContent = t("question.review");
          controls.querySelector("label span")!.textContent = t("question.feedback");
          const buttons = controls.querySelectorAll("button");
          question.review.choices.forEach((choice, index) => { buttons[index]!.textContent = reviewChoiceLabel(choice); });
        } else {
          card.label?.();
        }
      }
      next.set(key, card);
    }
    for (const [key, card] of previous) if (next.get(key) !== card) retire(card);
    let cursor = zone.firstElementChild;
    for (const card of next.values()) {
      const root = card.frame ?? card.element;
      if (root === cursor) cursor = cursor.nextElementSibling;
      else {
        zone.insertBefore(root, cursor);
        card.outlet?.show(true);
      }
    }
    previous = next;
    tick();
    return next.values().next().value?.requestKey;
  }
  return {render, dispose:clear};
}
