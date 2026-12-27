import { showConfirmation } from "../features/composer/confirmation.ts";
import { t } from "../kernel/i18n.ts";
import type { ReleaseChange } from "../kernel/module-loader.ts";
import type { WorkbenchController } from "../models/session-store.ts";
import { icon } from "../primitives/icon.ts";

export function hostReleasePrompt(doc: Document, hasDrafts: () => boolean) {
  let previous: string | null | undefined;
  let active: HTMLDialogElement | undefined;
  return ({ page, host }: ReleaseChange) => {
    if (previous === host) return;
    previous = host;
    active?.close();
    const dialog = showConfirmation(doc, {
      action: "reload-host-release",
      title: t("release.title"),
      message: t(hasDrafts() ? "release.drafts" : "release.description"),
      items: [
        t("release.page", { revision: page?.slice(0, 12) ?? t("release.unknown") }),
        t("release.host", { revision: host?.slice(0, 12) ?? t("release.unknown") }),
      ],
      confirm: t("release.reload"),
      cancel: t("release.later"),
    }, confirmed => {
      if (active !== dialog) return;
      active = undefined;
      if (confirmed) doc.defaultView?.location.reload();
    });
    active = dialog;
  };
}

export type DesktopUpdatePhase = "checking" | "available" | "installing" | "ready" | "failed";

export function serviceIndicators(
  controller: WorkbenchController, sidebar: HTMLElement, settings: HTMLElement,
  fallback: HTMLElement, focusMain: () => void, openUpdates: (button: HTMLElement) => void,
) {
  const doc = sidebar.ownerDocument;
  let indicator: HTMLElement | undefined;
  let update: HTMLButtonElement | undefined;
  let timer: ReturnType<typeof setTimeout> | undefined;

  function place() {
    const hidden = sidebar.hidden || sidebar.inert;
    if (update) {
      if (indicator || hidden || sidebar.classList.contains("is-rail")) update.remove();
      else if (settings.nextSibling !== update) settings.after(update);
    }
    if (!indicator) return;
    if (hidden) {
      if (indicator.nextSibling !== fallback) fallback.before(indicator);
    } else if (settings.nextSibling !== indicator) settings.after(indicator);
  }

  function desktopUpdate(phase?: DesktopUpdatePhase) {
    if (!phase) {
      update?.remove();
      update = undefined;
      return;
    }
    if (!update) {
      const button = doc.createElement("button");
      button.className = "rsi-connection";
      button.type = "button";
      button.dataset.action = "desktop-update-indicator";
      button.onclick = () => openUpdates(button);
      update = button;
    }
    update.dataset.phase = phase;
    update.ariaBusy = phase === "installing" || phase === "checking" ? "true" : null;
    const glyph = phase === "failed" ? "alert" : phase === "available" ? "arrow-up" :
      phase === "ready" ? "check" : "refresh-sm";
    update.replaceChildren(icon(doc, glyph), doc.createElement("span"));
    localize();
    place();
  }

  function localize() {
    if (update) update.title = update.lastElementChild!.textContent = t("update.status." + update.dataset.phase);
    if (!indicator) return;
    const text = t(indicator.tagName !== "BUTTON" ? "status.connected" :
      indicator.ariaBusy ? "status.reconnecting" : "status.reconnect");
    indicator.lastElementChild!.textContent = text;
    indicator.ariaLabel = text;
    indicator.title = text;
  }

  function remove() {
    if (!indicator) return;
    if (indicator.contains(doc.activeElement)) focusMain();
    indicator.remove();
    indicator = undefined;
  }

  function sync() {
    clearTimeout(timer);
    const { connected, signInRequired } = controller.store.getSnapshot();
    if (connected && !indicator) return;
    remove();
    if (signInRequired) return;
    if (connected) {
      indicator = doc.createElement("span");
      indicator.setAttribute("role", "status");
      timer = setTimeout(() => { remove(); place(); }, 1800);
    } else {
      const retry = doc.createElement("button");
      retry.type = "button";
      retry.dataset.action = "reconnect";
      retry.onclick = async () => {
        if (retry.ariaBusy) return;
        retry.ariaBusy = "true";
        localize();
        try {
          await controller.mux.connect();
        } catch {
          // The transport owns backoff and sign-in state.
        } finally {
          if (indicator === retry) {
            retry.ariaBusy = null;
            localize();
          }
        }
      };
      indicator = retry;
    }
    indicator.className = "rsi-connection";
    indicator.append(icon(doc, connected ? "check" : "refresh-sm"), doc.createElement("span"));
    localize();
    place();
  }

  if (!controller.store.getSnapshot().connected) timer = setTimeout(sync, 1000);
  return { sync, localize, place, desktopUpdate, dispose() { clearTimeout(timer); remove(); update?.remove(); } };
}
