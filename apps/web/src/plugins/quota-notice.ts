import { t } from "../kernel/i18n.ts";
import type { SlotAuthorityHandle, SlotOutletController } from "../kernel/slots.ts";

export function createQuotaNotice(bottom: HTMLElement, owner: SlotAuthorityHandle | undefined,
    openModels: () => void, focusMain: () => void) {
  const doc = bottom.ownerDocument;
  const bar = doc.createElement("div");
  bar.className = "rsi-quota-notice";
  let outlet: SlotOutletController | undefined;

  function dismiss() {
    if (!bar.parentNode) return;
    const focused = bar.contains(doc.activeElement);
    outlet?.dispose();
    outlet = undefined;
    bar.remove();
    if (focused && doc.activeElement === doc.body) focusMain();
  }

  function refresh(allowed: boolean) {
    if (!bar.parentNode) return;
    const message = t("failure.provider.quota");
    const fallback = () => {
      const controls = doc.createElement("div");
      const status = doc.createElement("span");
      status.setAttribute("role", "status");
      status.textContent = message;
      controls.append(status);
      if (allowed) {
        const models = doc.createElement("button");
        models.type = "button";
        models.className = "rsi-btn";
        models.textContent = t("settings.tab.models");
        models.onclick = () => {
          if (!controls.isConnected) return;
          dismiss();
          openModels();
        };
        controls.append(models);
      }
      const close = doc.createElement("button");
      close.type = "button";
      close.className = "rsi-btn-ghost";
      close.dataset.action = "dismiss-quota";
      close.textContent = t("status.dismissError");
      close.onclick = () => { if (controls.isConnected) dismiss(); };
      controls.append(close);
      return controls;
    };
    if (outlet) {
      outlet.update({visible:true, fallback, props:(valid) => ({
        code:"provider.quota", message, dismiss() { if (valid()) dismiss(); },
      })});
    } else bar.replaceChildren(fallback());
  }

  function show(allowed: boolean) {
    if (bar.parentNode) return;
    bottom.before(bar);
    outlet = owner?.mountOutlet(bar, {visible:false});
    refresh(allowed);
  }
  return {element:bar, show, refresh, dismiss};
}
