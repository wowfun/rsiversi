import { t } from "../../kernel/i18n.ts";
import { icon, type WorkbenchIcon } from "../../primitives/icon.ts";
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

export function inspectButton(doc:Document, inspect:()=>void) {
  const button = doc.createElement("button");
  button.type = "button";
  button.className = "rsi-tool-inspect";
  button.dataset.action = "inspect-tool";
  button.title = t("tool.inspect");
  button.setAttribute("aria-label",button.title);
  button.append(icon(doc,"code-outline"));
  button.onclick = event => {
    event.preventDefault();
    event.stopPropagation();
    inspect();
  };
  return button;
}
