import { showConfirmation } from "../features/composer/confirmation.ts";
import { t } from "../kernel/i18n.ts";
import type { MuxClient } from "../kernel/mux-client.ts";
import { marketCall, type Listing, type Package, type Review } from "../models/package-market.ts";

export function pluginControls(doc: Document) {
  function element<K extends keyof HTMLElementTagNameMap>(tag: K, text = "", style = "") {
    const node = doc.createElement(tag);
    if (text) node.textContent = text;
    if (style) node.className = style;
    return node;
  }
  function button(label: string, onClick: () => void, style = "") {
    const node = element("button", label, "rsi-btn " + style);
    node.type = "button";
    node.addEventListener("click", () => {
      if (node.isConnected) onClick();
    });
    return node;
  }
  function requestButton(label: string, run: () => Promise<void>, style = "") {
    const node = button(label, async () => {
      if (node.ariaDisabled === "true") return;
      node.ariaDisabled = "true";
      try { await run(); }
      finally { node.ariaDisabled = null; }
    }, style);
    return node;
  }
  function field(name: string, label: string, type = "text") {
    const row = element("label");
    const input = element("input");
    input.type = type;
    input.name = name;
    if (type === "checkbox") {
      row.className = "rsi-plugin-toggle";
      row.append(input, label);
    } else {
      row.className = "rsi-plugin-field";
      input.className = "rsi-input";
      row.append(element("span", label), input);
    }
    return {row, input};
  }
  return {element, button, requestButton, field};
}

export function requiresExternalRuntime(leaf: string, plugin: string) {
  return plugin === "rsi.plugin.host" || plugin === "rsi.node.runtime" ||
    leaf === "rsi-plugin-host" || leaf === "node-runtime";
}

export function confirmExternalRuntime(doc: Document, signal: AbortSignal) {
  return new Promise<boolean>(resolve => {
    const dialog = showConfirmation(doc, {
      action: "confirm-external-runtime",
      title: t("plugins.runtimeTrustTitle"),
      message: t("plugins.runtimeTrustMessage"),
      items: [
        t("plugins.runtimeTrustCreds"),
        t("plugins.runtimeTrustFs"),
        t("plugins.runtimeTrustExec"),
      ],
      confirm: t("plugins.runtimeTrustConfirm"),
      danger: true,
    }, confirmed => {
      signal.removeEventListener("abort", close);
      resolve(confirmed && !signal.aborted);
    });
    const close = () => dialog.close("cancel");
    signal.addEventListener("abort", close, {once:true});
  });
}

export async function reviewPackage(panel:HTMLElement, mux:MuxClient, signal:AbortSignal,
    item:Package, listing?:Pick<Listing,"id"|"source">, previous?:string|null,
    scope = listing ? "market.scope" : "market.unselect"):Promise<Package|Review|undefined> {
  const plan = listing ? await marketCall<Review>(mux,"review",{listing:listing.id,name:item.name},signal) : undefined;
  const cancelReview = () => {
    if (plan) void marketCall(mux,"cancel",{operation_id:plan.operation_id}).catch(()=>{});
  };
  if (signal.aborted || !panel.isConnected || panel.closest("[hidden]")) {cancelReview();return;}
  const {element,button} = pluginControls(panel.ownerDocument);
  const action = t(!listing ? "market.remove" : previous ? "market.replace" : "market.install");
  const dialog = element("dialog", "", "rsi-market-review");
  const heading = element("h2", t("market.review", {action,name:item.name}));
  heading.id = "rsi-market-review-title";
  dialog.setAttribute("aria-labelledby",heading.id);
  const facts = element("dl");
  function fact(label:string,value:string,dependency?:string) {
    facts.append(element("dt",dependency ? t(label,{name:dependency}) : t(label)),element("dd",value,
      label === "market.url" || label === "market.name" ? "" : "rsi-market-digest"));
  }
  if (listing) {
    fact("market.name",listing.source.name);
    fact("market.url",listing.source.url);
    fact("market.key",listing.source.public_key);
  }
  if (previous) fact("market.existing",previous);
  fact("market.manifest",item.digest);
  for (const [dependency,digest] of Object.entries(plan?.dependency_closure_digests ?? {})) {
    fact("market.dependency",digest,dependency);
  }
  const actions = element("footer");
  const close = () => dialog.close();
  const cancel = button(t("common.cancel"),close);
  const confirm = button(action,()=>dialog.close("confirm"),listing ? "rsi-btn-primary" : "rsi-btn-danger");
  confirm.dataset.action = "confirm-card";
  actions.append(cancel,confirm);
  dialog.append(heading,facts,element("p",t(scope)),actions);
  panel.append(dialog);
  signal.addEventListener("abort",close,{once:true});
  dialog.showModal();
  cancel.focus();
  return new Promise(resolve=>{
    dialog.addEventListener("close",()=>{
      signal.removeEventListener("abort",close);
      const accepted = !signal.aborted && dialog.returnValue === "confirm";
      if (!accepted) cancelReview();
      dialog.remove();
      resolve(accepted ? plan ?? item : undefined);
    },{once:true});
  });
}
