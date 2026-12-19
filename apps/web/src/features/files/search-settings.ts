import { t } from "../../kernel/i18n.ts";
import { icon } from "../../primitives/icon.ts";
import { defaultSearch, exclusion, readSearch, ruleLimit, searchOptions, searchOverrides, type SearchSettings } from "./file-search.ts";

export function searchSettings(trigger:HTMLButtonElement, workspace:string | null, refresh:()=>void) {
  const doc = trigger.ownerDocument;
  const key = workspace && "rsi.files.search.v1." + workspace;
  const panel = doc.createElement("div");
  panel.className = "rsi-search-settings";
  panel.setAttribute("role","dialog");
  panel.setAttribute("aria-label",t("files.searchSettings"));
  panel.popover = "auto";
  trigger.popoverTargetElement = panel;
  trigger.setAttribute("aria-haspopup","dialog");
  let current:SearchSettings | undefined;

  function settings() {
    if (!current) {
      let stored = null;
      try { if (key) stored = doc.defaultView!.localStorage.getItem(key); } catch {}
      current = readSearch(stored);
    }
    return current;
  }

  function changed() {
    if (key) {
      const value = searchOverrides(settings());
      try {
        if (value) doc.defaultView!.localStorage.setItem(key,value);
        else doc.defaultView!.localStorage.removeItem(key);
      } catch { /* Keep edits for the life of this pane when storage is unavailable. */ }
    }
    refresh();
  }

  function action(name:string, glyph:"plus"|"close"|"restore", run?:()=>void) {
    const button = doc.createElement("button");
    button.className = "rsi-btn-ghost";
    button.type = run ? "button" : "submit";
    button.setAttribute("aria-label",name);
    button.title = name;
    button.append(icon(doc,glyph));
    if (run) button.onclick = run;
    return button;
  }

  function choice(name:string,checked:boolean,update:(value:boolean)=>void) {
    const label = doc.createElement("label");
    const input = doc.createElement("input");
    input.type = "checkbox";
    input.checked = checked;
    input.onchange = () => { update(input.checked); changed(); };
    label.append(input,name);
    return label;
  }

  function render() {
    const state = settings();
    const header = doc.createElement("header");
    const heading = doc.createElement("strong");
    heading.textContent = t("files.searchSettings");
    const reset = action(t("files.searchReset"),"restore",()=>{
      current = defaultSearch();
      changed();
      render();
      panel.querySelector("button")!.focus();
    });
    header.append(heading,reset,action(t("files.searchClose"),"close",()=>panel.hidePopover()));
    const form = doc.createElement("form");
    const field = doc.createElement("input");
    field.type = "text";
    field.className = "rsi-input";
    field.autocomplete = "off";
    field.placeholder = t("files.excludeHint");
    field.setAttribute("aria-label",t("files.exclude"));
    form.append(field,action(t("files.excludeAdd"),"plus"));
    const error = doc.createElement("div");
    error.setAttribute("role","alert");
    const list = doc.createElement("ul");
    function renderRules() {
      list.replaceChildren();
      for (const rule of state.rules) {
        const li = doc.createElement("li");
        li.append(choice(rule.path,rule.enabled,value=>rule.enabled=value),
          action(t("files.excludeRemove")+" "+rule.path,"close",()=>{
            state.rules.splice(state.rules.indexOf(rule),1);
            changed();
            const next = li.nextElementSibling ?? li.previousElementSibling;
            li.remove();
            error.textContent = "";
            (next?.querySelector("button") ?? field).focus();
          }));
        list.append(li);
      }
    }
    form.onsubmit = event => {
      event.preventDefault();
      const path = exclusion(field.value);
      const index = state.rules.findIndex(item=>item.path===path);
      if (!path || index < 0 && state.rules.length === ruleLimit) {
        error.textContent = t(path ? "files.excludeLimit" : "files.excludeInvalid");
        field.focus();
        return;
      }
      if (index >= 0) state.rules.splice(index,1);
      state.rules.unshift({path,enabled:true});
      field.value = error.textContent = "";
      changed();
      renderRules();
      field.focus();
    };
    renderRules();
    const hidden = choice(t("files.hidden"),state.hidden,value=>state.hidden=value);
    hidden.firstElementChild!.setAttribute("autofocus","");
    panel.replaceChildren(header,hidden,choice(t("files.ignore"),state.ignore,value=>state.ignore=value),form,error,list);
  }

  panel.addEventListener("beforetoggle",event=>{
    if (event.newState === "closed") {
      panel.replaceChildren();
      return;
    }
    const {right,bottom} = trigger.getBoundingClientRect();
    panel.style.setProperty("--menu-x",(right-320)+"px");
    panel.style.setProperty("--menu-y",bottom+4+"px");
    render();
  });
  panel.addEventListener("keydown",event=>{
    if (event.key === "Escape" && !event.isComposing) {
      event.stopPropagation();
      event.preventDefault();
      panel.hidePopover();
      trigger.focus();
    }
  });
  return {panel,options:()=>searchOptions(settings())};
}
