import { icon } from "../primitives/icon.ts";
import { createUserText } from "../features/secret-mask/user-message.ts";
import {
  ALL_SLOT_CATALOG,
  CLIENT_FACTORY_CATALOG,
  type FactoryName,
  type FactoryRenderContext,
  type FactoryRenderer,
  type SlotAuthorityHandle,
  type SlotName,
  type SlotRegistry,
} from "../kernel/slots.ts";
import { createMountScope, type MountScope } from "../kernel/store.ts";

const userText = createUserText();

function asString(value: unknown, fallback = ""): string {
  return typeof value === "string" ? value : fallback;
}

function asBoolean(value: unknown, fallback = false): boolean {
  return typeof value === "boolean" ? value : fallback;
}

function asCallback<A extends unknown[]>(
  value: unknown,
): ((...args: A) => void) | undefined {
  return typeof value === "function" ? (value as (...args: A) => void) : undefined;
}

function mountLocalSlot(
  ctx: FactoryRenderContext,
  key: string,
  host: HTMLElement,
  disposers: (() => void)[],
): boolean {
  const fn = ctx.localSlots?.[key];
  if (!fn) return false;
  const cleanup = fn(host, {
    sessionId: ctx.sessionId,
    instanceId: `${ctx.instanceId}:${key}`,
    isActionValid: ctx.isActionValid,
    props: ctx.props,
  });
  if (typeof cleanup === "function") disposers.push(cleanup);
  return true;
}

function withCleanup(disposers: (() => void)[]): () => void {
  return () => {
    for (let i = disposers.length - 1; i >= 0; i -= 1) {
      try {
        disposers[i]!();
      } catch {
        // Isolate factory child cleanup failures.
      }
    }
    disposers.length = 0;
  };
}

function createDirectoryBrowserRenderer(mode: "auto" | "native" | "web" | "dialog"): FactoryRenderer {
  return (container, ctx) => {
    const doc = container.ownerDocument ?? document;
    const disposers: (() => void)[] = [];
    const form = doc.createElement("form");
    form.className = `rsi-factory-directory rsi-factory-directory-${mode}`;
    form.dataset.factory = mode === "auto" ? "directory.browser" : `directory.browser.${mode}`;

    const input = doc.createElement("input");
    input.type = "text";
    input.name = "directory";
    input.value = asString(ctx.props?.initialPath);
    input.placeholder = asString(ctx.props?.placeholder, "/path/to/workspace");
    input.setAttribute("aria-label", asString(ctx.props?.label, "Directory path"));

    const submit = doc.createElement("button");
    submit.type = "submit";
    submit.textContent = asString(ctx.props?.submitLabel, mode === "native" ? "Browse…" : "Select");

    const onSelect = asCallback<[string]>(ctx.props?.onSelect);
    const onSubmit = (ev: Event) => {
      ev.preventDefault();
      if (!ctx.isActionValid()) return;
      const value = input.value.trim();
      if (value) onSelect?.(value);
    };
    form.addEventListener("submit", onSubmit);
    disposers.push(() => form.removeEventListener("submit", onSubmit));

    form.append(input, submit);
    if (ctx.localSlots?.footer) {
      const footer = doc.createElement("div");
      mountLocalSlot(ctx, "footer", footer, disposers);
      form.append(footer);
    }
    container.replaceChildren(form);
    return withCleanup(disposers);
  };
}

type PluginDetail = {
  title: string;
  iconSrc?: string;
  statusTag?: string;
  description?: string;
  notice?: {message: string; actionLabel?: string; onAction?: () => void};
  primaryAction?: {label: string; ariaLabel?: string; onClick: () => void};
  preview?: {src: string; alt?: string};
  facts?: {title: string; items: readonly {label: string; value: string; mono?: boolean; packageName?: boolean}[]};
};

export const CORE_FACTORY_RENDERERS: Readonly<Record<FactoryName, FactoryRenderer>> = Object.freeze({
  "connector.account": (container, ctx) => {
    const doc = container.ownerDocument ?? document;
    const disposers: (() => void)[] = [];
    const card = doc.createElement("section");
    card.className = "rsi-factory-connector-account";
    card.dataset.factory = "connector.account";
    const status = doc.createElement("span");
    status.className = "rsi-connector-status";
    status.textContent = asString(ctx.props?.label, asString(ctx.props?.status, "Disconnected"));
    const action = doc.createElement("button");
    action.type = "button";
    const connected = asBoolean(ctx.props?.connected);
    action.textContent = asString(ctx.props?.actionLabel, connected ? "Disconnect" : "Connect");
    const onToggle = asCallback<[boolean]>(ctx.props?.onToggle);
    const onClick = () => {
      if (!ctx.isActionValid()) return;
      onToggle?.(!connected);
    };
    action.addEventListener("click", onClick);
    disposers.push(() => action.removeEventListener("click", onClick));
    card.append(status, action);
    container.replaceChildren(card);
    return withCleanup(disposers);
  },

  "contextMenu.button": (container, ctx) => {
    const doc = container.ownerDocument ?? document;
    const disposers: (() => void)[] = [];
    const btn = doc.createElement("button");
    btn.type = "button";
    btn.className = "rsi-context-menu-btn";
    btn.setAttribute("role", "menuitem");
    btn.dataset.factory = "contextMenu.button";
    btn.disabled = asBoolean(ctx.props?.disabled);
    btn.textContent = asString(ctx.props?.label, "Action");
    const onSelect = asCallback<[]>(ctx.props?.onSelect);
    const onClick = () => {
      if (!ctx.isActionValid() || btn.disabled) return;
      onSelect?.();
    };
    btn.addEventListener("click", onClick);
    disposers.push(() => btn.removeEventListener("click", onClick));
    container.replaceChildren(btn);
    return withCleanup(disposers);
  },

  "conversation.approval.card": (container, ctx) => {
    const doc = container.ownerDocument ?? document;
    const disposers: (() => void)[] = [];
    const card = doc.createElement("section");
    card.className = "rsi-approval-card";
    card.dataset.factory = "conversation.approval.card";
    card.dataset.sessionId = ctx.sessionId ?? "";
    const title = doc.createElement("h4");
    title.textContent = asString(ctx.props?.title, "Approval required");
    const detailHost = doc.createElement("div");
    detailHost.className = "rsi-approval-detail";
    if (!mountLocalSlot(ctx, "detail", detailHost, disposers)) {
      detailHost.textContent = asString(ctx.props?.summary);
    }
    const actions = doc.createElement("div");
    actions.className = "rsi-approval-actions";
    const approve = doc.createElement("button");
    approve.type = "button";
    approve.dataset.decision = "approve";
    approve.textContent = asString(ctx.props?.approveLabel, "Approve");
    const deny = doc.createElement("button");
    deny.type = "button";
    deny.dataset.decision = "deny";
    deny.textContent = asString(ctx.props?.denyLabel, "Deny");
    const onDecision = asCallback<["approve" | "deny"]>(ctx.props?.onDecision);
    const onApprove = () => {
      if (ctx.isActionValid()) onDecision?.("approve");
    };
    const onDeny = () => {
      if (ctx.isActionValid()) onDecision?.("deny");
    };
    approve.addEventListener("click", onApprove);
    deny.addEventListener("click", onDeny);
    disposers.push(
      () => approve.removeEventListener("click", onApprove),
      () => deny.removeEventListener("click", onDeny),
    );
    actions.append(approve, deny);
    card.append(title, detailHost, actions);
    container.replaceChildren(card);
    return withCleanup(disposers);
  },

  "conversation.chat.reasoning.content": (container, ctx) => {
    const doc = container.ownerDocument ?? document;
    const disposers: (() => void)[] = [];
    const details = doc.createElement("details");
    details.className = "rsi-reasoning-fold";
    details.dataset.factory = "conversation.chat.reasoning.content";
    details.open = asBoolean(ctx.props?.open);
    const summary = doc.createElement("summary");
    summary.textContent = asString(ctx.props?.title, "Reasoning");
    const body = doc.createElement("div");
    body.className = "rsi-reasoning-body";
    if (!mountLocalSlot(ctx, "body", body, disposers)) {
      body.textContent = asString(ctx.props?.text);
    }
    details.append(summary, body);
    container.replaceChildren(details);
    return withCleanup(disposers);
  },

  "conversation.chat.user.content": (container, ctx) => {
    const doc = container.ownerDocument ?? document;
    const disposers: (() => void)[] = [];
    const wrap = doc.createElement("div");
    wrap.className = "rsi-chat-user-content";
    wrap.dataset.factory = "conversation.chat.user.content";
    wrap.dataset.sessionId = ctx.sessionId ?? "";
    if (!mountLocalSlot(ctx, "text", wrap, disposers)) {
      wrap.textContent = asString(ctx.props?.text);
    }
    container.replaceChildren(wrap);
    return withCleanup(disposers);
  },

  "conversation.content": (container, ctx) => {
    const doc = container.ownerDocument ?? document;
    const disposers: (() => void)[] = [];
    const section = doc.createElement("section");
    section.className = "rsi-conversation-content-shell";
    section.dataset.factory = "conversation.content";
    section.dataset.sessionId = ctx.sessionId ?? "";
    const header = doc.createElement("div");
    header.className = "rsi-conversation-content-header";
    mountLocalSlot(ctx, "header", header, disposers);
    const body = doc.createElement("div");
    body.className = "rsi-conversation-content-body";
    if (!mountLocalSlot(ctx, "body", body, disposers)) {
      body.textContent = asString(ctx.props?.emptyText);
    }
    section.append(header, body);
    container.replaceChildren(section);
    return withCleanup(disposers);
  },

  "conversation.images.content": (container, ctx) => {
    const doc = container.ownerDocument ?? document;
    const disposers: (() => void)[] = [];
    const gallery = doc.createElement("div");
    gallery.className = "rsi-image-gallery";
    gallery.dataset.factory = "conversation.images.content";
    const items = Array.isArray(ctx.props?.images) ? ctx.props.images : [];
    const onOpen = asCallback<[number]>(ctx.props?.onOpen);
    for (let i = 0; i < items.length; i += 1) {
      const item = items[i] as { src?: unknown; alt?: unknown } | undefined;
      const btn = doc.createElement("button");
      btn.type = "button";
      btn.className = "rsi-image-thumb";
      const img = doc.createElement("img");
      img.src = asString(item?.src);
      img.alt = asString(item?.alt, `Attachment ${i + 1}`);
      btn.append(img);
      const index = i;
      const onClick = () => {
        if (ctx.isActionValid()) onOpen?.(index);
      };
      btn.addEventListener("click", onClick);
      disposers.push(() => btn.removeEventListener("click", onClick));
      gallery.append(btn);
    }
    container.replaceChildren(gallery);
    return withCleanup(disposers);
  },

  "conversation.session.panel.details": (container, ctx) => {
    const doc = container.ownerDocument ?? document;
    const dl = doc.createElement("dl");
    dl.className = "rsi-session-panel-details";
    dl.dataset.factory = "conversation.session.panel.details";
    const rows = Array.isArray(ctx.props?.rows) ? ctx.props.rows : [];
    for (const row of rows as { label?: unknown; value?: unknown }[]) {
      const dt = doc.createElement("dt");
      dt.textContent = asString(row?.label);
      const dd = doc.createElement("dd");
      dd.textContent = asString(row?.value);
      dl.append(dt, dd);
    }
    container.replaceChildren(dl);
  },

  "conversation.session.panel.fold": (container, ctx) => {
    const doc = container.ownerDocument ?? document;
    const disposers: (() => void)[] = [];
    const details = doc.createElement("details");
    details.className = "rsi-session-panel-fold";
    details.dataset.factory = "conversation.session.panel.fold";
    details.open = asBoolean(ctx.props?.open, true);
    const summary = doc.createElement("summary");
    summary.textContent = asString(ctx.props?.title, "Section");
    const body = doc.createElement("div");
    if (!mountLocalSlot(ctx, "body", body, disposers)) {
      body.textContent = asString(ctx.props?.description);
    }
    details.append(summary, body);
    container.replaceChildren(details);
    return withCleanup(disposers);
  },

  "conversation.user.text": (container, ctx) => {
    const doc = container.ownerDocument ?? document;
    const disposers: (() => void)[] = [];
    const span = doc.createElement("span");
    span.className = "rsi-user-text";
    span.dataset.factory = "conversation.user.text";
    const text = asString(ctx.props?.text);
    const interactive = asBoolean(ctx.props?.interactive, true);
    userText.render(span, text, interactive ? (button, action) => {
      const toggle = () => { if (ctx.isActionValid()) action(); };
      button.addEventListener("click", toggle);
      disposers.push(() => button.removeEventListener("click", toggle));
    } : null);
    container.replaceChildren(span);
    return withCleanup(disposers);
  },

  "directory.browser": createDirectoryBrowserRenderer("auto"),
  "directory.browser.dialog": createDirectoryBrowserRenderer("dialog"),
  "directory.browser.native": createDirectoryBrowserRenderer("native"),
  "directory.browser.web": createDirectoryBrowserRenderer("web"),

  "plugins.detail.shell": (container, ctx) => {
    const doc = container.ownerDocument;
    const props = ctx.props as PluginDetail;
    const section = doc.createElement("section");
    section.className = "rsi-plugin-summary";
    section.dataset.factory = "plugins.detail.shell";
    const cleanups: (() => void)[] = [];
    function action(parent: HTMLElement, label: string, run: () => void, ariaLabel?: string) {
      const button = doc.createElement("button");
      button.type = "button";
      button.className = "rsi-btn";
      button.textContent = label;
      if (ariaLabel) button.setAttribute("aria-label", ariaLabel);
      const click = () => { if (ctx.isActionValid()) run(); };
      button.addEventListener("click", click);
      cleanups.push(() => button.removeEventListener("click", click));
      parent.append(button);
    }
    function artwork(src: string | undefined, alt = "") {
      const url = src && URL.parse(src, doc.baseURI);
      if (!url || url.origin !== doc.location.origin) return;
      const img = doc.createElement("img");
      img.alt = alt;
      img.src = url.href;
      return img;
    }
    if (props.notice) {
      const {message, actionLabel, onAction} = props.notice;
      const notice = doc.createElement("p");
      notice.setAttribute("role", "status");
      notice.textContent = message;
      if (actionLabel && onAction) action(notice, actionLabel, onAction);
      section.append(notice);
    }
    const heading = doc.createElement("div");
    heading.className = "rsi-plugin-heading";
    const logo = artwork(props.iconSrc);
    if (logo) logo.onerror = () => logo.replaceWith(icon(doc, "plugins"));
    const title = doc.createElement("h2");
    title.textContent = props.title;
    heading.append(logo ?? icon(doc, "plugins"), title);
    if (props.statusTag) {
      const tag = doc.createElement("span");
      tag.className = "rsi-pill";
      tag.textContent = props.statusTag;
      heading.append(tag);
    }
    section.append(heading);
    if (props.description) {
      const description = doc.createElement("p");
      description.textContent = props.description;
      section.append(description);
    }
    const primary = props.primaryAction;
    if (primary) action(section, primary.label, primary.onClick, primary.ariaLabel);
    const preview = props.preview && artwork(props.preview.src, props.preview.alt);
    if (preview) {
      preview.onerror = () => preview.remove();
      section.append(preview);
    }
    if (props.facts?.items.length) {
      const name = doc.createElement("h3");
      name.textContent = props.facts.title;
      const facts = doc.createElement("dl");
      for (const fact of props.facts.items) {
        const label = doc.createElement("dt");
        const value = doc.createElement("dd");
        label.textContent = fact.label;
        const text = doc.createElement(fact.mono ? "code" : "span");
        text.textContent = fact.value;
        if (fact.packageName) text.dataset.pluginName = fact.value;
        value.append(text);
        facts.append(label, value);
      }
      section.append(name, facts);
    }
    container.replaceChildren(section);
    return withCleanup(cleanups);
  },

  "settings.section.view": (container, ctx) => {
    const doc = container.ownerDocument ?? document;
    const disposers: (() => void)[] = [];
    const section = doc.createElement("section");
    section.className = "rsi-settings-section-view";
    section.dataset.factory = "settings.section.view";
    const heading = doc.createElement("h2");
    heading.textContent = asString(ctx.props?.title, "Settings");
    const body = doc.createElement("div");
    body.className = "rsi-settings-section-body";
    if (!mountLocalSlot(ctx, "body", body, disposers)) {
      body.textContent = asString(ctx.props?.description);
    }
    section.append(heading, body);
    container.replaceChildren(section);
    return withCleanup(disposers);
  },

  "sidebar.files.navigator": (container, ctx) => {
    const doc = container.ownerDocument ?? document;
    const disposers: (() => void)[] = [];
    const nav = doc.createElement("nav");
    nav.className = "rsi-files-navigator";
    nav.dataset.factory = "sidebar.files.navigator";
    nav.setAttribute("aria-label", asString(ctx.props?.label, "Files navigator"));
    const list = doc.createElement("ul");
    const entries = Array.isArray(ctx.props?.entries) ? ctx.props.entries : [];
    const onOpen = asCallback<[string]>(ctx.props?.onOpen);
    for (const entry of entries as { path?: unknown; name?: unknown }[]) {
      const li = doc.createElement("li");
      const btn = doc.createElement("button");
      btn.type = "button";
      const filePath = asString(entry?.path);
      btn.textContent = asString(entry?.name, filePath);
      const onClick = () => {
        if (ctx.isActionValid()) onOpen?.(filePath);
      };
      btn.addEventListener("click", onClick);
      disposers.push(() => btn.removeEventListener("click", onClick));
      li.append(btn);
      list.append(li);
    }
    nav.append(list);
    container.replaceChildren(nav);
    return withCleanup(disposers);
  },

  "sidebar.files.navigator.toggle": (container, ctx) => {
    const doc = container.ownerDocument ?? document;
    const disposers: (() => void)[] = [];
    const btn = doc.createElement("button");
    btn.type = "button";
    btn.className = "rsi-files-navigator-toggle";
    btn.dataset.factory = "sidebar.files.navigator.toggle";
    let expanded = asBoolean(ctx.props?.expanded);
    btn.setAttribute("aria-expanded", String(expanded));
    btn.textContent = asString(ctx.props?.label, "Files");
    const onToggle = asCallback<[boolean]>(ctx.props?.onToggle);
    const onClick = () => {
      if (!ctx.isActionValid()) return;
      expanded = !expanded;
      btn.setAttribute("aria-expanded", String(expanded));
      onToggle?.(expanded);
    };
    btn.addEventListener("click", onClick);
    disposers.push(() => btn.removeEventListener("click", onClick));
    container.replaceChildren(btn);
    return withCleanup(disposers);
  },

  "sidebar.files.tree": (container, ctx) => {
    const doc = container.ownerDocument ?? document;
    const disposers: (() => void)[] = [];
    const tree = doc.createElement("ul");
    tree.className = "rsi-files-tree";
    tree.setAttribute("role", "tree");
    tree.dataset.factory = "sidebar.files.tree";
    const nodes = Array.isArray(ctx.props?.nodes) ? ctx.props.nodes : [];
    const onSelect = asCallback<[string]>(ctx.props?.onSelect);
    for (const node of nodes as { path?: unknown; name?: unknown }[]) {
      const li = doc.createElement("li");
      li.setAttribute("role", "treeitem");
      const btn = doc.createElement("button");
      btn.type = "button";
      const filePath = asString(node?.path);
      btn.textContent = asString(node?.name, filePath);
      const onClick = () => {
        if (ctx.isActionValid()) onSelect?.(filePath);
      };
      btn.addEventListener("click", onClick);
      disposers.push(() => btn.removeEventListener("click", onClick));
      li.append(btn);
      tree.append(li);
    }
    container.replaceChildren(tree);
    return withCleanup(disposers);
  },

  "sidebar.panel.icon": (container, ctx) => {
    const doc = container.ownerDocument ?? document;
    const span = doc.createElement("span");
    span.className = "rsi-sidebar-panel-icon";
    span.dataset.factory = "sidebar.panel.icon";
    span.dataset.icon = asString(ctx.props?.icon, "panel");
    span.setAttribute("aria-hidden", "true");
    container.replaceChildren(span);
  },

  "sidebar.panel.trailing": (container, ctx) => {
    const doc = container.ownerDocument ?? document;
    const span = doc.createElement("span");
    span.className = "rsi-sidebar-panel-trailing";
    span.dataset.factory = "sidebar.panel.trailing";
    span.textContent = asString(ctx.props?.badge);
    container.replaceChildren(span);
  },

  "workspace.picker": (container, ctx) => {
    const doc = container.ownerDocument ?? document;
    const disposers: (() => void)[] = [];
    const select = doc.createElement("select");
    select.className = "rsi-workspace-picker-select";
    select.dataset.factory = "workspace.picker";
    select.setAttribute("aria-label", asString(ctx.props?.label, "Workspace"));
    const items = Array.isArray(ctx.props?.workspaces) ? ctx.props.workspaces : [];
    const selectedId = asString(ctx.props?.selectedId);
    for (const item of items as { id?: unknown; name?: unknown }[]) {
      const opt = doc.createElement("option");
      opt.value = asString(item?.id);
      opt.textContent = asString(item?.name, opt.value);
      opt.selected = opt.value === selectedId;
      select.append(opt);
    }
    if (selectedId) select.value = selectedId;
    const onSelect = asCallback<[string]>(ctx.props?.onSelect);
    const onChange = () => {
      if (ctx.isActionValid()) onSelect?.(select.value);
    };
    select.addEventListener("change", onChange);
    disposers.push(() => select.removeEventListener("change", onChange));
    container.replaceChildren(select);
    return withCleanup(disposers);
  },

  "workspace.toast.content": (container, ctx) => {
    const doc = container.ownerDocument ?? document;
    const div = doc.createElement("div");
    div.className = "rsi-workspace-toast";
    div.setAttribute("role", "status");
    div.dataset.factory = "workspace.toast.content";
    div.textContent = asString(ctx.props?.message);
    container.replaceChildren(div);
  },
});

export interface InstalledWorkbenchComposition {
  readonly scope: MountScope;
  readonly handles: Readonly<Partial<Record<SlotName, SlotAuthorityHandle>>>;
  dispose(): void;
}

export function installWorkbenchComposition(
  slots: SlotRegistry,
  parentScope?: MountScope,
): InstalledWorkbenchComposition {
  const scope = createMountScope(parentScope);
  const handles: Partial<Record<SlotName, SlotAuthorityHandle>> = {};

  for (const [name, spec] of Object.entries(ALL_SLOT_CATALOG) as [SlotName, (typeof ALL_SLOT_CATALOG)[SlotName]][]) {
    if (!slots.isDeclared(name)) {
      const handle = slots.declareSlot(name, spec, "workbench");
      handles[name] = handle;
      scope.onDispose(() => handle.dispose());
    }
  }

  for (const name of Object.keys(CLIENT_FACTORY_CATALOG) as FactoryName[]) {
    if (!slots.hasFactory(name)) {
      const unregister = slots.registerFactory(name, {
        pluginId: "workbench",
        scope: CLIENT_FACTORY_CATALOG[name].scope,
        render: CORE_FACTORY_RENDERERS[name],
      });
      scope.onDispose(unregister);
    }
  }

  return {
    scope,
    handles,
    dispose() {
      scope.dispose();
    },
  };
}
