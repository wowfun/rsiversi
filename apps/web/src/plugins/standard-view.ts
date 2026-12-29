import { t } from "../kernel/i18n.ts";
import type { HistoricalSurfaceSummary, UiElementWire, UiViewWire } from "../models/session-store.ts";

interface DeclarativeRenderOptions {
  fieldsState?: Map<string, string>;
  action?: (button: Extract<UiElementWire, {kind: "button"}>) =>
    ((fields: ReadonlyMap<string, string>) => void) | undefined;
}

export function renderDeclarativeViewBody(
  doc: Document,
  view: UiViewWire,
  options: DeclarativeRenderOptions = {},
): HTMLElement {
  const readOnly = !options.action;
  const fields = options.fieldsState ?? new Map<string, string>();
  const body = doc.createElement("div");
  body.className = "rsi-surface-body";

  let pendingButtonBar: HTMLElement | null = null;
  const flushButtons = () => {
    if (pendingButtonBar) {
      body.appendChild(pendingButtonBar);
      pendingButtonBar = null;
    }
  };

  for (const el of view.elements) {
    if (el.kind === "button") {
      if (!pendingButtonBar) {
        pendingButtonBar = doc.createElement("div");
        pendingButtonBar.className = "rsi-surface-actions";
      }
      const btn = doc.createElement("button");
      btn.type = "button";
      btn.className = "rsi-btn";
      btn.dataset.surfaceAction = el.action;
      btn.textContent = el.label;
      const onClick = options.action?.(el);
      btn.disabled = !onClick;
      if (onClick) btn.onclick = () => onClick(fields);
      pendingButtonBar.appendChild(btn);
      continue;
    }

    flushButtons();

    if (el.kind === "text") {
      const p = doc.createElement("p");
      p.className = "rsi-surface-text";
      p.textContent = el.text;
      body.appendChild(p);
    } else if (el.kind === "code") {
      const pre = doc.createElement("pre");
      pre.className = "rsi-surface-code";
      const code = doc.createElement("code");
      code.textContent = el.text;
      pre.appendChild(code);
      body.appendChild(pre);
    } else if (el.kind === "field") {
      const row = doc.createElement("div");
      row.className = "rsi-surface-field-row";
      const label = doc.createElement("span");
      label.className = "rsi-surface-field-label";
      label.textContent = el.label;
      const val = doc.createElement("span");
      val.className = "rsi-surface-field-value";
      val.textContent = el.value;
      row.append(label, val);
      body.appendChild(row);
    } else if (el.kind === "input") {
      const wrapper = doc.createElement("label");
      wrapper.className = "rsi-field";
      const label = doc.createElement("span");
      label.textContent = el.label;
      const input = el.multiline ? doc.createElement("textarea") : doc.createElement("input");
      if ("rows" in input) input.rows = 3;
      input.className = "rsi-input";
      input.name = el.name;
      input.value = fields.get(el.name) ?? el.value;
      input.disabled = readOnly;
      if (!readOnly) {
        fields.set(el.name, input.value);
        input.oninput = () => {
          if (input.isConnected) fields.set(el.name, input.value);
        };
      }
      wrapper.append(label, input);
      body.appendChild(wrapper);
    }
  }

  flushButtons();
  return body;
}

export function renderHistoricalSurfaceEntry(
  doc: Document,
  summary: HistoricalSurfaceSummary,
): HTMLElement {
  const card = doc.createElement("div");
  card.className = "rsi-surface-card is-historical";
  card.dataset.historicalSurfaceId = summary.surfaceId;
  card.dataset.historicalSurfaceKind = summary.kind;

  const header = doc.createElement("div");
  header.className = "rsi-surface-header";
  const titleGroup = doc.createElement("div");
  titleGroup.className = "rsi-surface-title-group";
  const title = doc.createElement("span");
  title.className = "rsi-surface-title";
  title.textContent =
    summary.kind === "declarative" ? summary.view.title || summary.surfaceId : summary.title;
  const badge = doc.createElement("span");
  badge.className = "rsi-surface-badge";
  badge.textContent =
    summary.kind === "declarative" ? t("surface.historicalView") : t("surface.historicalSandbox");
  titleGroup.append(title, badge);
  header.appendChild(titleGroup);
  card.appendChild(header);

  if (summary.kind === "declarative") {
    card.appendChild(renderDeclarativeViewBody(doc, summary.view));
  } else {
    const note = doc.createElement("p");
    note.className = "rsi-muted-note";
    note.textContent = t("surface.historicalSandbox");
    card.appendChild(note);
  }
  return card;
}
