/**
 * Authoritative catalog of non-experimental client composition slots (134),
 * native RSIversi surface slots (4), and reusable component factories (22).
 */
export type SlotKind = "single" | "list" | "keyed" | "chain" | "hoc";
export type SlotScope = "root" | "session-maybe" | "session";

export interface SlotSpec {
  readonly kind: SlotKind;
  readonly scope: SlotScope;
  readonly inline?: boolean;
}

export interface FactorySpec {
  readonly scope: SlotScope;
}

const slot = (kind: SlotKind, scope: SlotScope, inline?: boolean): SlotSpec =>
  inline ? Object.freeze({ kind, scope, inline }) : Object.freeze({ kind, scope });

const factory = (scope: SlotScope): FactorySpec => Object.freeze({ scope });

/** Complete 134 non-experimental client composition slots (50 single, 53 list, 23 keyed, 5 chain, 3 hoc). */
export const CLIENT_SLOT_CATALOG = Object.freeze({
  "contextMenu.content": slot("keyed", "root"),
  "contextMenu.icon": slot("keyed", "root", true),
  "conversation.approval.detail": slot("single", "session"),
  "conversation.chat.aside": slot("single", "session"),
  "conversation.chat.assistant-actions": slot("list", "session"),
  "conversation.chat.commandview": slot("keyed", "session"),
  "conversation.chat.flow": slot("single", "session"),
  "conversation.chat.markdown.fence": slot("hoc", "session"),
  "conversation.chat.message.images": slot("single", "session"),
  "conversation.chat.node": slot("keyed", "session"),
  "conversation.chat.reasoning.body": slot("single", "session"),
  "conversation.chat.text-interaction": slot("keyed", "session"),
  "conversation.chat.turnTail": slot("list", "session"),
  "conversation.chat.user-actions": slot("list", "session"),
  "conversation.chat.user.before": slot("chain", "session"),
  "conversation.chat.user.images": slot("single", "session"),
  "conversation.composer": slot("chain", "session"),
  "conversation.composer.bar": slot("single", "session-maybe"),
  "conversation.composer.dock": slot("list", "session"),
  "conversation.header": slot("single", "session-maybe"),
  "conversation.header.leading": slot("single", "root"),
  "conversation.hero.agentPreset": slot("single", "session-maybe"),
  "conversation.hero.brand.mark": slot("single", "root", true),
  "conversation.hero.frame": slot("hoc", "root"),
  "conversation.hero.options": slot("list", "session"),
  "conversation.hero.workspace": slot("single", "root"),
  "conversation.hero.workspace.directoryFlow": slot("single", "root"),
  "conversation.input.activity": slot("single", "session"),
  "conversation.input.attachments": slot("single", "session-maybe"),
  "conversation.input.dock": slot("list", "session"),
  "conversation.input.left": slot("list", "session"),
  "conversation.input.model": slot("single", "session"),
  "conversation.input.model.label": slot("single", "session", true),
  "conversation.input.model.options": slot("list", "session"),
  "conversation.input.model.pane": slot("keyed", "session"),
  "conversation.input.overlay": slot("list", "session"),
  "conversation.input.permission": slot("single", "session"),
  "conversation.input.placeholder": slot("chain", "session", true),
  "conversation.input.plan": slot("single", "session"),
  "conversation.input.right": slot("list", "session"),
  "conversation.plan-review.actions": slot("list", "session"),
  "conversation.session": slot("single", "session"),
  "conversation.session.header": slot("single", "session"),
  "conversation.session.header.actions": slot("list", "session"),
  "conversation.session.header.corner": slot("single", "session"),
  "conversation.session.header.lineage": slot("single", "session"),
  "conversation.session.header.utilities": slot("list", "session"),
  "conversation.session.header.views.actions": slot("list", "root"),
  "conversation.session.panel.activity.icon": slot("keyed", "session", true),
  "conversation.session.panel.environment.row": slot("list", "session"),
  "conversation.session.panel.section": slot("list", "session"),
  "conversation.session.panel.section.actions": slot("keyed", "session"),
  "conversation.trajectory.images": slot("single", "session"),
  "conversation.user.text.node": slot("keyed", "session", true),
  "conversation.view": slot("list", "session"),
  "deliverables.file.actions": slot("list", "session"),
  "deliverables.review.file.actions": slot("list", "session"),
  "main": slot("keyed", "root"),
  "main.conversation": slot("single", "session-maybe"),
  "plugins.add.actions": slot("list", "root"),
  "plugins.bundle.activation": slot("keyed", "root"),
  "plugins.bundle.config": slot("keyed", "root"),
  "plugins.detail.actions": slot("list", "root"),
  "plugins.detail.badge": slot("list", "root", true),
  "plugins.detail.section": slot("list", "root"),
  "plugins.item": slot("list", "root"),
  "plugins.row.config": slot("keyed", "root"),
  "plugins.tab": slot("list", "root"),
  "rightbar": slot("single", "root"),
  "rightbar.session": slot("single", "session"),
  "root": slot("single", "root"),
  "settings.action": slot("list", "root"),
  "settings.close": slot("single", "root", true),
  "settings.general.group": slot("list", "root"),
  "settings.general.group.data.item": slot("list", "root"),
  "settings.general.group.display.item": slot("list", "root"),
  "settings.general.group.interaction.item": slot("list", "root"),
  "settings.general.group.notifications.item": slot("list", "root"),
  "settings.general.group.updates.item": slot("list", "root"),
  "settings.general.item": slot("list", "root"),
  "settings.header": slot("single", "root", true),
  "settings.launcher": slot("single", "root"),
  "settings.launcher.notifications": slot("single", "root"),
  "settings.models.footer": slot("list", "root"),
  "settings.models.provider-card": slot("keyed", "root"),
  "settings.models.sign-in": slot("single", "root"),
  "settings.notice": slot("single", "root"),
  "settings.onboarding": slot("list", "root"),
  "settings.remoteConnection.content": slot("single", "root"),
  "settings.remoteConnection.extensions": slot("list", "root"),
  "settings.section": slot("list", "root"),
  "settings.section.icon": slot("list", "root", true),
  "settings.trigger": slot("single", "root"),
  "shell.bottom": slot("single", "root"),
  "shell.leading": slot("single", "root"),
  "shell.overlay": slot("list", "root"),
  "shell.quota-notice": slot("chain", "root"),
  "sidebar": slot("single", "root"),
  "sidebar.brand.mark": slot("single", "root", true),
  "sidebar.brand.name": slot("single", "root", true),
  "sidebar.chat.conversation": slot("single", "session"),
  "sidebar.footer.action": slot("list", "root"),
  "sidebar.panellist": slot("list", "root"),
  "sidebar.panellist.actions": slot("list", "root"),
  "sidebar.panellist.trailing": slot("list", "root"),
  "sidebar.right.pane.tab": slot("keyed", "session"),
  "sidebar.right.pane.tab.title": slot("keyed", "session", true),
  "sidebar.right.tab.document": slot("keyed", "session"),
  "sidebar.right.tab.document.action": slot("keyed", "session"),
  "sidebar.right.tab.document.actions": slot("list", "session"),
  "sidebar.right.tab.document.office.native": slot("single", "session"),
  "sidebar.right.tab.document.office.native.action": slot("single", "session"),
  "sidebar.right.tab.document.office.pdf": slot("keyed", "session"),
  "sidebar.right.tab.document.office.spreadsheet": slot("keyed", "session"),
  "sidebar.right.tab.document.unpreviewable": slot("list", "session"),
  "sidebar.right.tab.files.actions": slot("list", "session"),
  "sidebar.right.tab.guide": slot("chain", "session"),
  "sidebar.right.tab.guide.actions": slot("list", "root"),
  "sidebar.right.tab.guide.entry": slot("keyed", "session"),
  "sidebar.right.tab.menu.item": slot("list", "session"),
  "sidebar.session.action": slot("hoc", "root"),
  "sidebar.session.row.hover": slot("list", "root"),
  "sidebar.session.row.leading": slot("list", "root", true),
  "sidebar.session.row.trailing": slot("list", "root"),
  "sidebar.settings": slot("single", "root"),
  "sidebar.toggle.badge": slot("single", "root", true),
  "sidebar.workspaces": slot("single", "root"),
  "sidebar.workspaces.directoryFlow": slot("single", "root"),
  "sidebar.workspaces.session.menu.item": slot("list", "root"),
  "sidebar.workspaces.session.row.action": slot("list", "root"),
  "tool.call.images": slot("single", "session"),
  "tool.call.toolview": slot("keyed", "session"),
  "workspace.picker.directoryFlow": slot("single", "root"),
  "workspace.toast": slot("keyed", "root"),
} as const satisfies Record<string, SlotSpec>);

/** Native RSIversi SessionSurfaces and navigation outlets kept alongside the 134 client slots. */
export const NATIVE_SURFACE_SLOT_CATALOG = Object.freeze({
  "conversation.turn.renderer": slot("list", "session"),
  "conversation.composer.toolbar": slot("list", "session"),
  "sidebar.right.tab": slot("list", "session"),
  "settings.navigation.action": slot("list", "root"),
} as const satisfies Record<string, SlotSpec>);

export const ALL_SLOT_CATALOG = Object.freeze({
  ...CLIENT_SLOT_CATALOG,
  ...NATIVE_SURFACE_SLOT_CATALOG,
} as const satisfies Record<string, SlotSpec>);

export type ClientSlotName = keyof typeof CLIENT_SLOT_CATALOG;
export type NativeSurfaceSlotName = keyof typeof NATIVE_SURFACE_SLOT_CATALOG;
export type SlotName = ClientSlotName | NativeSurfaceSlotName;

/** Complete 22 reusable client component factories (21 client factories + directory.browser). */
export const CLIENT_FACTORY_CATALOG = Object.freeze({
  "connector.account": factory("root"),
  "contextMenu.button": factory("root"),
  "conversation.approval.card": factory("session"),
  "conversation.chat.reasoning.content": factory("root"),
  "conversation.chat.user.content": factory("session"),
  "conversation.content": factory("session-maybe"),
  "conversation.images.content": factory("root"),
  "conversation.session.panel.details": factory("root"),
  "conversation.session.panel.fold": factory("root"),
  "conversation.user.text": factory("session"),
  "directory.browser": factory("root"),
  "directory.browser.dialog": factory("root"),
  "directory.browser.native": factory("root"),
  "directory.browser.web": factory("root"),
  "settings.section.view": factory("root"),
  "sidebar.files.navigator": factory("session"),
  "sidebar.files.navigator.toggle": factory("session"),
  "sidebar.files.tree": factory("root"),
  "sidebar.panel.icon": factory("root"),
  "sidebar.panel.trailing": factory("root"),
  "workspace.picker": factory("root"),
  "workspace.toast.content": factory("root"),
} as const satisfies Record<string, FactorySpec>);

export type FactoryName = keyof typeof CLIENT_FACTORY_CATALOG;
