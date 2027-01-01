import { buttonTip } from "../../primitives/button-tip.ts";
import { t } from "../../kernel/i18n.ts";
import { icon, type WorkbenchIcon } from "../../primitives/icon.ts";
import type { SlotAuthorityHandle, SlotOutletController } from "../../kernel/slots.ts";
import type { ConversationEntry } from "../../models/session-store.ts";

const activities:Record<string,WorkbenchIcon> = {
  question:"question", read:"browse-outline", edit:"edit-outline", search:"search", command:"terminal",
  browse:"globe", todo:"list", agent:"agents-outline", program:"code-outline",
  present:"browse-outline", skill:"cube", office:"edit-outline", call:"cube",
};

export function toolActivity(name?:string) {
  switch (name) {
    case "ask_user": return "question";
    case "read": case "file_read": return "read";
    case "edit": case "write": case "apply_patch": return "edit";
    case "grep": case "glob": return "search";
    case "bash": case "pwsh": return "command";
    case "web_fetch": case "web_search": return "browse";
    case "todo_write": return "todo";
    case "run_code": return "program";
    case "subagent": case "subagent_fork": case "list_agents": case "list_subagent_models":
    case "send_message": case "interrupt_agent": case "wait_agent": return "agent";
    case "present": return "present";
    case "skill": return "skill";
    case "document_render": case "document_convert": case "document_recalculate": return "office";
    default: return "call";
  }
}

export function groupActivity(children:readonly ConversationEntry[]) {
  const first = toolActivity(children[0]?.toolName);
  return children.every(item => toolActivity(item.toolName) === first) ? first : "call";
}

export function activityIcon(doc:Document, activity:string) {
  return icon(doc, activities[activity] ?? "cube");
}

function inspectButton(doc:Document) {
  const button = doc.createElement("button");
  button.type = "button";
  button.className = "rsi-tool-inspect";
  button.dataset.action = "inspect-tool";
  button.append(icon(doc,"code-outline"));
  return button;
}

type Review = NonNullable<ConversationEntry["review"]>;

const marks: Record<Review, [title:string, icon:WorkbenchIcon, label?:string]> = {
  exempt:["exempt","shield-check"],
  allowed:["allowed","shield-auto"],
  user_allowed:["user_allowed","shield-off"],
  denied:["denied","shield-auto","markDenied"],
  failed:["failed","shield-off","markFailed"],
  user_rejected:["user_rejected","shield-off","markRejected"],
  AUTO_REVIEW_DENIED:["denied","shield-auto","markDenied"],
  AUTO_REVIEW_STOPPED:["stopped","shield-auto","markStopped"],
  AUTO_REVIEW_USER_REJECTED:["user_rejected","shield-off","markRejected"],
  AUTO_REVIEW_FAILED:["failed","shield-off","markFailed"],
  AUTO_REVIEW_STORAGE_EXHAUSTED:["exhausted","shield-off","markExhausted"],
};

function reviewBadge(doc: Document) {
  const button = doc.createElement("button");
  button.type = "button";
  button.className = "rsi-review-badge";
  const tip = buttonTip(button, "rsi-message-tip", 200);
  const mark = button.appendChild(doc.createElement("span"));
  return {button, tip, update(review: Review) {
    const [title, symbol, label] = marks[review];
    const text = t("tool.review." + title);
    tip.textContent = text;
    button.dataset.review = review;
    mark.replaceChildren(icon(doc, symbol));
    if (label) {
      button.dataset.tone = title === "stopped" ? "warning" : "danger";
      const status = t("tool.review." + label);
      mark.append(status);
      button.setAttribute("aria-label",status);
      button.setAttribute("aria-description",text);
    } else {
      delete button.dataset.tone;
      button.setAttribute("aria-label",text);
      button.removeAttribute("aria-description");
    }
  }};
}

/** One accessory group per call, separate from both the toggle and its lazy output. */
export function toolSeat(
  doc:Document, entry:ConversationEntry, toggle:HTMLElement,
  annotation?:SlotAuthorityHandle, inspect?:()=>void,
) {
  const {id,turnId,effectId,toolName:name} = entry;
  const owner = turnId && effectId && name && annotation;
  if (!owner && !inspect && !entry.review) return;
  const element = doc.createElement("span");
  element.className = "rsi-tool-seat";
  const host = owner && doc.createElement("span");
  if (host) element.append(host);
  let badge: ReturnType<typeof reviewBadge> | undefined;
  let button: HTMLButtonElement | undefined;
  function update(review: Review | undefined, open?: () => void) {
    if (review) {
      if (!badge) {
        badge = reviewBadge(doc);
        element.prepend(badge.button, badge.tip);
      }
      badge.update(review);
    } else if (badge) {
      if (badge.button === doc.activeElement) toggle.focus({preventScroll:true});
      badge.button.remove();
      badge.tip.remove();
      badge = undefined;
    }
    if (open) {
      if (!button) {
        button = inspectButton(doc);
        element.append(button);
      }
      button.title = t("tool.inspect");
      button.setAttribute("aria-label",button.title);
      button.onclick = open;
    } else if (button) {
      if (button === doc.activeElement) toggle.focus({preventScroll:true});
      button.remove();
      button = undefined;
    }
  }
  update(entry.review, inspect);
  let outlet:SlotOutletController | undefined;
  return {
    element, update,
    get button() { return button; },
    setMounted(visible:boolean) {
      if (!owner || !host) return;
      if (visible) {
        outlet ??= owner.mountOutlet(host, {
          instanceId:owner.name + ":" + id,
          props:{turnId,effectId,name},
          focusOnRemoval:() => toggle.focus({preventScroll:true}),
        });
      } else {
        outlet?.dispose();
        outlet = undefined;
      }
    },
  };
}
