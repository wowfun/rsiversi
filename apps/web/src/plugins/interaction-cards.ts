import type { ChatDockTab, PendingPlan } from "../kernel/dockkit.ts";
import { reviewChoiceLabel, sandboxLabels, t } from "../kernel/i18n.ts";
import type { SlotAuthorityHandle, SlotOutletController, SlotRegistry } from "../kernel/slots.ts";
import { icon } from "../primitives/icon.ts";
import { createTerminalPreview } from "../primitives/terminal-block.ts";
import { recordedCode } from "../primitives/syntax-highlight.ts";
import { renderSafeMarkdown } from "./markdown.ts";
import type { SubagentCatalog } from "../models/session-observations.ts";
import { hasPendingInteraction, type ResponseApproval, type PendingApprovalItem, type PendingQuestionItem, type WorkbenchController, type WorkbenchModelState, type SessionViewController } from "../models/session-store.ts";

const RECOMMENDED_SUFFIX = /\s*(?:\((?:recommended|推荐)\)|（(?:recommended|推荐)）)\s*$/i;

function parseRecommendedOption(raw: string): { label: string; recommended: boolean } {
  return RECOMMENDED_SUFFIX.test(raw)
    ? { label: raw.replace(RECOMMENDED_SUFFIX, ""), recommended: true }
    : { label: raw, recommended: false };
}

async function sendDecision(card: HTMLElement, controls: HTMLFieldSetElement, send: () => Promise<boolean>,
  pendingFocus?: HTMLElement) {
  if (controls.disabled || !card.isConnected) return;
  const doc = card.ownerDocument;
  const focused = doc.activeElement;
  if (pendingFocus && controls.contains(focused)) pendingFocus.focus({preventScroll:true});
  controls.disabled = true;
  card.setAttribute("aria-busy", "true");
  if (!await send() && card.isConnected) {
    controls.disabled = false;
    card.removeAttribute("aria-busy");
    if ((doc.activeElement === doc.body || doc.activeElement === pendingFocus) &&
        focused instanceof HTMLElement && controls.contains(focused)) focused.focus();
  }
}

function childIdentity(owner: string, roster?: SubagentCatalog["byParent"], tabs?: readonly ChatDockTab[]) {
  if (roster) for (const branch of roster.values()) {
    const child = branch.find(agent => agent.sessionId === owner);
    if (child?.taskName) return `${child.taskName} (${owner})`;
  }
  const title = tabs?.find(tab => tab.id === owner && tab.parentId)?.title;
  return title && title !== owner ? `${title} (${owner})` : owner;
}

function approvalDetails(doc: Document, tool: string | undefined,
  review: NonNullable<PendingApprovalItem["review"]> | ResponseApproval["request"]["calls"][number]) {
  const details = doc.createElement("dl");
  details.className = "rsi-approval-details";
  const row = (label: string) => {
    const term = doc.createElement("dt");
    term.dataset.label = label;
    const value = doc.createElement("dd");
    details.append(term, value);
    return value;
  };
  const prepared = "cwd" in review;
  if (prepared) {
    details.tabIndex = 0;
    details.classList.add("rsi-review-document");
    if (review.execution) {
      const location = review.execution.binding.location;
      const value = row("approval.location");
      if (location.kind === "local") value.dataset.label = "approval.local";
      else value.textContent = `SSH · ${location.target}`;
      if (review.execution.workspace !== review.cwd) row("approval.workspace").textContent = review.execution.workspace;
    }
    row("approval.cwd").textContent = review.cwd;
    row("approval.sandbox").dataset.label = sandboxLabels[review.sandbox];
  }
  function code(label: string, block: HTMLElement) {
    const value = row(label);
    value.className = "rsi-approval-code";
    value.append(block);
  }
  function literal(label: string, text: string) {
    const pre = doc.createElement("pre");
    pre.textContent = text;
    code(label,pre);
  }
  function extra(options: object) {
    if (Object.keys(options).length) literal("approval.otherArguments",JSON.stringify(options,null,2));
  }
  function shellTime(options: Record<string, unknown>, key: string, label: string) {
    const ms = options[key];
    if (key === "hard_execution_limit_ms" && ms === null) {
      row(label).dataset.label = "approval.untilExit";
    } else if (typeof ms === "number" && Number.isSafeInteger(ms) && ms >= 0) {
      const seconds = ms % 1000 === 0;
      const unit = doc.createElement("span");
      unit.dataset.label = seconds ? "duration.s" : "duration.ms";
      row(label).append(String(seconds ? ms / 1000 : ms),unit);
    } else return;
    delete options[key];
  }
  const args = review.arguments && typeof review.arguments === "object"
    ? review.arguments as Record<string, unknown> : undefined;
  const pathKey = prepared ? "path" : "file_path";
  if ((tool === "bash" || tool === "pwsh") && typeof args?.command === "string") {
    const {command,...options} = args;
    code("approval.command",createTerminalPreview(doc,command));
    if (prepared) {
      shellTime(options,"foreground_wait_ms","approval.foregroundWait");
      shellTime(options,"hard_execution_limit_ms","approval.executionLimit");
    }
    extra(options);
  } else if (tool === "run_code" && typeof args?.code === "string") {
    const {code:source,...options} = args;
    if (typeof options.description === "string") {
      row("approval.description").textContent = options.description;
      delete options.description;
    }
    code("trajectory.code",recordedCode(doc,source,"ts","parent"));
    extra(options);
  } else if (tool === "read" && typeof args?.[pathKey] === "string") {
    const {[pathKey]:path,...options} = args;
    row("approval.path").textContent = JSON.stringify(path);
    extra(options);
  } else if (tool === "apply_patch" && typeof args?.patch === "string") {
    const {patch,...options} = args;
    code("approval.patch",recordedCode(doc,patch,"diff","parent"));
    extra(options);
  } else if (tool === "edit" && typeof args?.old_string === "string" && typeof args.new_string === "string") {
    const {old_string,new_string,...options} = args;
    extra(options);
    literal("approval.remove",old_string);
    literal("approval.insert",new_string);
  } else literal(prepared ? "approval.arguments" : "trajectory.arguments",JSON.stringify(review.arguments,null,2));
  return details;
}

function labelApproval(element: HTMLElement) {
  for (const label of element.querySelectorAll<HTMLElement>(":scope > :is(dl, .rsi-response-calls, fieldset, aside) [data-label]")) {
    label.textContent = t(label.dataset.label!);
  }
}

function responseCard(doc:Document, controller:WorkbenchController | SessionViewController, response:ResponseApproval) {
  const element = doc.createElement("div");
  element.className = "rsi-interaction-card";
  element.dataset.responseApproval = response.request.source_model_effect_id;
  const title = doc.createElement("strong");
  const reason = doc.createElement("p");
  const details = doc.createElement("div");
  details.className = "rsi-response-calls rsi-review-document";
  details.tabIndex = 0;
  details.setAttribute("role","region");
  const calls = doc.createElement("ol");
  details.append(reason,calls);
  for (const call of response.request.calls) {
    const item = doc.createElement("li");
    const name = doc.createElement("strong");
    name.textContent = call.name;
    item.append(name, approvalDetails(doc, call.name, call));
    calls.append(item);
  }
  const actions = doc.createElement("fieldset");
  actions.className = "rsi-approval-actions rsi-composer-group";
  function decision(allow:boolean) {
    const button = doc.createElement("button");
    button.type = "button";
    button.className = allow ? "rsi-btn rsi-btn-primary" : "rsi-btn rsi-btn-ghost";
    button.dataset.action = allow ? "allow-response" : "reject-response";
    button.onclick = event => sendDecision(element, actions,
      () => controller.answerResponse(response,allow), event.detail === 0 ? details : undefined);
    actions.append(button);
    return button;
  }
  const deny = decision(false);
  const approve = decision(true);
  element.append(title,details,actions);
  function label() {
    title.textContent = t("approval.batchTitle",{count:response.request.calls.length});
    reason.textContent = t("approval.batchReason");
    details.setAttribute("aria-label",title.textContent);
    labelApproval(element);
    actions.setAttribute("aria-label",title.textContent);
    actions.setAttribute("aria-description",reason.textContent);
    deny.textContent = t("approval.rejectBatch");
    approve.textContent = t("approval.allowBatch");
  }
  return {element,label,requestKey:String(++serial)};
}

function approvalCard(doc: Document, controller: WorkbenchController | SessionViewController, approval: PendingApprovalItem, tool?: string, child?: string) {
  const card = doc.createElement("div");
  card.className = "rsi-interaction-card";
  card.dataset.approvalId = approval.id;
  const title = doc.createElement("strong");
  const reason = doc.createElement("p");
  card.append(title, reason);
  const actor = child ? doc.createElement("span") : undefined;
  if (actor) card.append(actor);
  if (approval.review) {
    const review = approval.review;
    card.append(approvalDetails(doc, tool, review));
    if (review.sandbox === "danger-full-access") {
      const warning = doc.createElement("aside");
      warning.className = "rsi-approval-warning";
      const notice = doc.createElement("span");
      notice.dataset.label = "approval.unrestricted";
      warning.append(icon(doc,"shield-alert"),notice);
      card.append(warning);
    }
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
    caption.dataset.label = child ? "approval.rememberChild" : "approval.remember";
    label.append(remember, caption);
    bar.append(label);
  }
  function decision(allow:boolean) {
    const button = doc.createElement("button");
    button.type = "button";
    button.className = allow ? "rsi-btn rsi-btn-primary" : "rsi-btn rsi-btn-danger";
    button.dataset.action = allow ? "approve-tool" : "deny-tool";
    button.addEventListener("click", () => sendDecision(card, bar,
      () => controller.answerApproval(approval, allow, remember?.checked)));
    bar.append(button);
    return button;
  }
  const approve = decision(true);
  const deny = decision(false);
  approve.setAttribute("aria-keyshortcuts","Enter");
  deny.setAttribute("aria-keyshortcuts","Escape");
  card.onkeydown = event => {
    if ((event.key !== "Enter" && event.key !== "Escape") || event.defaultPrevented ||
        event.ctrlKey || event.metaKey || event.shiftKey || event.altKey || !card.contains(doc.activeElement)) return;
    const target = event.target as Element;
    if (target.closest("input, textarea, select, [contenteditable], [role=menu], [role=dialog]")) return;
    const guarded = event.repeat || event.isComposing || event.keyCode === 229;
    if (!guarded && event.key === "Enter" && target.closest("button,a[href],[role=button]")) return;
    event.preventDefault();
    event.stopPropagation();
    if (!guarded) (event.key === "Enter" ? approve : deny).click();
  };
  function label() {
    if (actor && child) actor.textContent = t("approval.child", {agent:child});
    bar.setAttribute("aria-label", actor ? `${title.textContent} · ${actor.textContent}` : title.textContent!);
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

export function interactionTakesComposer({questions, responseApproval}: Pick<WorkbenchModelState, "questions" | "responseApproval">) {
  return !!responseApproval || (!!questions[0] && !questions[0].review);
}

export function focusInteraction(zone: HTMLElement) {
  zone.querySelector<HTMLElement>(".rsi-response-calls, form[data-question-id]")?.focus({preventScroll:true});
}

function questionCard(doc: Document, controller: WorkbenchController | SessionViewController, session: string, question: PendingQuestionItem) {
  const form = doc.createElement("form");
  form.className = "rsi-interaction-card";
  form.dataset.questionId = question.id;
  form.tabIndex = -1;
  const controls = doc.createElement("fieldset");
  controls.className = "rsi-review-controls";
  form.append(controls);
  const header = doc.createElement("header");
  header.className = "rsi-question-header";
  const title = doc.createElement("strong");
  const toggle = doc.createElement("button");
  toggle.type = "button";
  toggle.className = "rsi-question-icon-btn";
  toggle.append(icon(doc,"chevron-down"));
  toggle.setAttribute("aria-expanded","true");
  header.append(title,toggle);
  const body = doc.createElement("div");
  body.className = "rsi-question-body";
  controls.append(header,body);

  const draft = controller.questionDrafts.restore(session,question);
  let page = draft?.page ?? 0;
  let dirty = false;
  const badges: HTMLElement[] = [];
  const fields = question.questions.map((item, index) => {
    const field = doc.createElement("div");
    field.className = "rsi-field";
    field.hidden = index !== page;
    const prompt = doc.createElement("p");
    prompt.className = "rsi-question-prompt";
    prompt.textContent = item.prompt;
    const input = doc.createElement("textarea");
    input.rows = 1;
    input.className = "rsi-input";
    input.setAttribute("aria-label",item.prompt);
    const options = doc.createElement("div");
    options.className = "rsi-question-choices";
    const custom = doc.createElement("div");
    custom.className = item.options.length ? "rsi-question-custom-row" : "rsi-question-custom-block";
    if (item.options.length) {
      const marker = doc.createElement("span");
      marker.className = "rsi-question-custom-icon";
      marker.setAttribute("aria-hidden","true");
      marker.append(icon(doc,"edit-outline"));
      custom.append(marker);
    }
    custom.append(input);
    const choices = item.options.map((raw,i) => {
      const {label,recommended} = parseRecommendedOption(raw);
      const button = doc.createElement("button");
      button.type = "button";
      button.className = "rsi-question-choice";
      const text = doc.createElement("span");
      text.textContent = label;
      button.append(text);
      if (recommended) {
        const badge = doc.createElement("span");
        badge.className = "rsi-question-badge";
        button.append(badge);
        badges.push(badge);
      }
      const value = recommended && !item.options.includes(label) ? label : raw;
      if (item.multi_select) {
        button.setAttribute("role","checkbox");
        button.ariaChecked = String(draft ? draft.selected?.[index]?.includes(i) ?? false : recommended);
      } else if (!draft && recommended && !input.value) input.value = value;
      button.onclick = () => {
        dirty = true;
        if (item.multi_select) button.ariaChecked = String(button.ariaChecked !== "true");
        else {
          input.value = value;
          highlight();
          if (index < fields.length - 1) return show(index + 1);
        }
        syncSubmit();
        save();
      };
      options.append(button);
      return {button,value};
    });
    if (draft) input.value = draft.answers[index]!;
    function highlight() {
      const match = !item.multi_select && input.value ? choices.find(c => c.value === input.value) : undefined;
      if (!item.multi_select) for (const {button} of choices) {
        const pressed = String(button === match?.button);
        if (button.ariaPressed !== pressed) button.ariaPressed = pressed;
      }
      custom.classList.toggle("is-active", !!input.value && !match);
    }
    input.onkeydown = event => {
      if (event.key !== "Enter" || event.shiftKey || event.isComposing || event.keyCode === 229) return;
      event.preventDefault();
      if (!event.repeat) submit.click();
    };
    input.oninput = () => {
      dirty = true;
      highlight();
      syncSubmit();
    };
    highlight();
    if (choices.length) options.append(custom);
    field.append(prompt, choices.length ? options : custom);
    body.append(field);
    const selected = () => choices.flatMap(({button},i) => button.ariaChecked === "true" ? [i] : []);
    const complete = () => !!input.value.trim() || choices.some(({button}) => button.ariaChecked === "true");
    function answer() {
      if (!item.multi_select) return input.value;
      const values = selected().map(i => choices[i]!.value);
      if (input.value.trim()) values.push(input.value);
      return values.join("\n");
    }
    return {field,input,selected,complete,answer};
  });

  const footer = doc.createElement("div");
  footer.className = "rsi-composer-group rsi-question-navigation";
  const pager = doc.createElement("div");
  pager.className = "rsi-question-pager";
  pager.hidden = fields.length < 2;
  const back = doc.createElement("button");
  back.type = "button";
  back.className = "rsi-question-icon-btn";
  back.append(icon(doc,"back"));
  const progress = doc.createElement("span");
  progress.className = "rsi-question-progress";
  const forward = doc.createElement("button");
  forward.type = "button";
  forward.className = "rsi-question-icon-btn";
  forward.append(icon(doc,"chevron-right"));
  pager.append(back,progress,forward);
  const submit = doc.createElement("button");
  submit.type = "submit";
  submit.className = "rsi-btn rsi-btn-primary";
  footer.append(pager,submit);
  controls.append(footer);

  function save() {
    if (!dirty) return;
    dirty = false;
    // A withdrawn card can still have an unsaved edit when it is released.
    const current = controller.store.getSnapshot();
    if (current.historyLoaded && current.activeSessionId === session &&
        !current.questions.some(q => !q.review && q.turn_id === question.turn_id && q.id === question.id)) return;
    const selected = question.questions.some(item => item.multi_select) ? fields.map(f => f.selected()) : undefined;
    controller.questionDrafts.save(session,question,page,fields.map(f => f.input.value),selected);
  }
  function destination(answered: boolean) {
    if (answered && page + 1 < fields.length) return page + 1;
    for (let step = 1; step < fields.length; step++) {
      const index = (page + step) % fields.length;
      if (!fields[index]!.complete()) return index;
    }
  }
  function syncSubmit() {
    const answered = fields[page]!.complete();
    const next = destination(answered);
    const disabled = !answered && next === undefined;
    const last = page === fields.length - 1 && next === undefined;
    const label = t(!answered && next !== undefined ? "question.skip" : last ? "question.submit" : "question.next");
    if (submit.disabled !== disabled) submit.disabled = disabled;
    if (submit.textContent !== label) submit.textContent = label;
  }
  function syncHeader() {
    const item = question.questions[page]!;
    title.textContent = body.hidden ? item.prompt : item.multi_select && item.options.length ? t("question.multiple") : "";
    toggle.title = t(body.hidden ? "question.maximize" : "question.minimize");
    toggle.ariaLabel = toggle.title;
  }
  function syncPage() {
    form.ariaLabel = pager.hidden ? t("question.title") : t("question.page",{page:page + 1,count:fields.length});
    progress.textContent = String(page + 1) + " / " + fields.length;
    back.disabled = page === 0;
    forward.disabled = page === fields.length - 1;
    syncHeader();
    syncSubmit();
  }
  function label() {
    for (const [button,key] of [[back,"question.back"],[forward,"page.next"]] as const) {
      button.title = t(key);
      button.ariaLabel = button.title;
    }
    for (const badge of badges) badge.textContent = t("question.recommended");
    for (const {input} of fields) input.placeholder = t("question.placeholder");
    syncPage();
  }
  function show(index: number) {
    fields[page]!.field.hidden = true;
    page = index;
    fields[page]!.field.hidden = false;
    syncPage();
    dirty = true;
    save();
    fields[page]!.input.focus();
  }
  toggle.onclick = () => {
    body.hidden = footer.hidden = !body.hidden;
    form.classList.toggle("is-minimized",body.hidden);
    toggle.setAttribute("aria-expanded",String(!body.hidden));
    syncHeader();
  };
  back.onclick = () => show(page - 1);
  forward.onclick = () => show(page + 1);
  doc.defaultView?.addEventListener("pagehide",save);
  form.onsubmit = event => {
    event.preventDefault();
    if (controls.disabled || submit.disabled) return;
    const next = destination(fields[page]!.complete());
    if (next !== undefined) return show(next);
    save();
    void sendDecision(form,controls,() => controller.answerQuestion(question.id,{answers:fields.map(f => f.answer())}));
  };
  return {
    element:form, label,
    release() {
      doc.defaultView?.removeEventListener("pagehide",save);
      save();
    },
  };
}

function reviewCard(doc: Document, controller: WorkbenchController | SessionViewController, question: PendingQuestionItem,
  review: NonNullable<PendingQuestionItem["review"]>, openPlan: () => void) {
  const card = doc.createElement("section");
  card.className = "rsi-interaction-card";
  card.dataset.questionId = question.id;
  const heading = doc.createElement("header");
  heading.className = "rsi-review-heading";
  const chip = doc.createElement("button");
  chip.type = "button";
  chip.className = "rsi-plan-chip rsi-btn-ghost";
  chip.dataset.action = "open-plan";
  chip.onclick = openPlan;
  chip.append(icon(doc,"file"),doc.createElement("span"),icon(doc,"chevron-right"));
  heading.append(doc.createElement("strong"),chip);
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
    button.className = choice.id === "approve_execute" ? "rsi-btn rsi-btn-primary" : "rsi-btn";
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
  wait?: {deadline:number; bar:HTMLElement; remaining:HTMLElement; hold?:HTMLButtonElement | undefined} | undefined;
}

let serial = 0;

export function createInteractionCards(
  zone: HTMLElement, controller: WorkbenchController | SessionViewController, slots: SlotRegistry,
  openPlan: (plan: PendingPlan) => void,
  detail?: SlotAuthorityHandle, actions?: SlotAuthorityHandle,
) {
  const doc = zone.ownerDocument;
  let previous = new Map<string, Card>();
  let timer:number | undefined;
  let visible = true;

  function countdown(card:Card, deadline:number | null, hold?:()=>Promise<void>) {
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
      bar.append(remaining);
      let button;
      if (hold) {
        const pause = doc.createElement("button");
        pause.type = "button";
        pause.className = "rsi-btn-ghost";
        pause.dataset.action = "hold";
        pause.onclick = async () => {
          pause.disabled = true;
          await hold();
          pause.disabled = false;
        };
        bar.append(pause);
        button = pause;
      }
      const header = card.element.querySelector(".rsi-question-header");
      if (header) header.insertBefore(bar, header.lastElementChild);
      else card.element.insertBefore(bar, card.element.lastElementChild);
      card.wait = {deadline,bar,remaining,hold:button};
    }
    card.wait.deadline = deadline;
    if (card.wait.hold) card.wait.hold.textContent = t("interaction.hold");
  }

  function tick() {
    if (!visible || !previous.size) return;
    const now = Date.now();
    let running = false;
    for (const {wait} of previous.values()) {
      if (!wait) continue;
      const seconds = Math.ceil((wait.deadline-now)/1000);
      const text = seconds > 0 ? t("interaction.remaining",{seconds}) : t("interaction.expiring");
      if (wait.remaining.textContent !== text) wait.remaining.textContent = text;
      running ||= seconds > 0;
    }
    if (!running) stopCountdown();
    else if (timer === undefined) timer = doc.defaultView?.setTimeout(() => {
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

  function stopCountdown() {
    if (timer === undefined) return;
    doc.defaultView?.clearTimeout(timer);
    timer = undefined;
  }

  function clear() {
    stopCountdown();
    for (const card of previous.values()) retire(card);
    previous.clear();
    zone.hidden = true;
  }

  function render(localeChanged = false, roster?: SubagentCatalog["byParent"], tabs?: readonly ChatDockTab[]) {
    const state = controller.store.getSnapshot();
    const { approvals, questions, responseApproval, activeSessionId } = state;
    if (!hasPendingInteraction(state)) {
      if (previous.size) clear();
      return;
    }
    if (zone.hidden) zone.hidden = false;
    const next = new Map<string, Card>();
    if (responseApproval) {
      const {claim_id, source_model_effect_id} = responseApproval.request;
      const key = `r/${activeSessionId}/${claim_id}/${source_model_effect_id}`;
      const existing = previous.get(key);
      const card = existing ?? responseCard(doc, controller, responseApproval);
      if (!existing || localeChanged) card.label?.();
      countdown(card, responseApproval.deadline_ms);
      next.set(key,card);
    }
    for (const approval of approvals) {
      const key = `a/${approval.subject.session_id}/${approval.id}`;
      const revision = approval.review?.request_sha256;
      const existing = previous.get(key);
      const tool = /^run tool ([A-Za-z0-9][\w.-]*)$/.exec(approval.action)?.[1];
      let card = existing;
      if (!card || card.revision !== revision) {
        if (approval.review?.can_remember) controller.requestHostOwner(activeSessionId!);
        const ownerSessionId = approval.subject.session_id;
        const child = ownerSessionId === activeSessionId ? undefined
          : childIdentity(ownerSessionId, roster ?? ("lineage" in state ? state.lineage?.tree : undefined), tabs);
        const {element, label} = approvalCard(doc, controller, approval, tool, child);
        const requestKey = String(++serial);
        const frame = doc.createElement("div");
        const callId = approval.id;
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
      const title = tool === "run_code" ? `${t("tool.activity.program")} (run_code)`
        : tool === "read" ? `${t("tool.activity.read")} (read)`
        : tool ? t("approval.runTool", {tool}) : approval.action;
      const renamed = el.firstChild!.textContent !== title;
      if (renamed) el.firstChild!.textContent = title;
      const reason = el.children[1]!;
      const explanation = approval.reason === "Required by the execution policy" ? t("approval.executionPolicy") : approval.reason;
      if (reason.textContent !== explanation) reason.textContent = explanation;
      if (card !== existing || localeChanged || renamed) {
        card.label?.();
        labelApproval(el);
      }
      next.set(key, card);
    }
    for (const question of questions) {
      const key = `q/${activeSessionId}/${question.turn_id}/${question.id}`;
      const revision = question.review?.binding;
      const existing = previous.get(key);
      let card = existing;
      if (!card || card.revision !== revision) {
        const requestKey = String(++serial);
        const content = question.review
          ? {element:reviewCard(doc,controller,question,question.review,() => openPlan({
              id:"pending-plan-" + requestKey, type:"pending_plan", text:question.questions[0]!.prompt,
            }))}
          : questionCard(doc,controller,activeSessionId!,question);
        card = {...content, revision, requestKey};
        if (actions && question.review) supplement(card, actions, {
          requestKey:card.requestKey, review:{id:question.id, plan:question.questions[0]!.prompt},
        });
      }
      countdown(card, question.deadline_ms, () => controller.holdInteraction({kind:"question", id:question.id}));
      if (card !== existing || localeChanged) {
        const controls = card.element.lastElementChild!;
        if (question.review) {
          const heading = card.element.firstElementChild!;
          heading.firstElementChild!.textContent = t("question.review");
          const chip = heading.querySelector("button")!;
          chip.querySelector("span")!.textContent = t("history.plan");
          chip.setAttribute("aria-label", t("history.preview",{title:t("history.plan")}));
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
  return {render, dispose:clear, setVisible(shown:boolean) {
    if (visible === shown) return;
    visible = shown;
    if (shown) tick();
    else stopCountdown();
  }};
}
