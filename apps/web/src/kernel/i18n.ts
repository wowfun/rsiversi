import { createStore } from "./store.ts";

export type LocaleCode = "en" | "zh-CN";

const LOCALE_STORAGE_KEY = "rsi.web.locale";

const DICTIONARIES: Record<LocaleCode, Record<string, string>> = {
  en: {
    "app.title": "RSIversi",
    "nav.workspaces": "Workspace",
    "nav.sessions": "Sessions",
    "nav.newSession": "New Session",
    "nav.settings": "Settings & Plugins",
    "nav.disconnect": "Sign Out",
    "nav.attention": "Needs Attention",
    "nav.emptySessions": "No sessions yet. Start a prompt or click New Session.",
    "view.chat": "Chat",
    "view.trajectory": "Trajectory",
    "view.export": "Export",
    "view.fork": "Fork Here",
    "empty.heading": "Ready in {workspace}",
    "empty.hint": "Send a prompt below, type @file to reference workspace paths, or press Ctrl/Cmd+Enter.",
    "composer.placeholder": "Ask RSIversi, @file to reference workspace paths, or / for commands…",
    "composer.send": "Send",
    "composer.cancel": "Stop",
    "composer.attach": "Attach File",
    "composer.uploading": "Uploading…",
    "composer.removeAttachment": "Remove {name}",
    "composer.sandbox.default": "Session Default",
    "composer.sandbox.readOnly": "Read Only",
    "composer.sandbox.workspaceWrite": "Workspace Write",
    "composer.sandbox.dangerFullAccess": "Full Access",
    "composer.model.label": "Model Route",
    "composer.model.configure": "Configure Model…",
    "composer.model.empty": "No model configured",
    "composer.effort.label": "Reasoning Effort",
    "composer.effort.default": "Model Default",
    "composer.scope.session": "Session",
    "composer.scope.turn": "This Turn Only",
    "feedback.helpful": "Helpful",
    "feedback.unhelpful": "Needs Work",
    "approval.title": "Approval Required",
    "approval.approve": "Approve",
    "approval.deny": "Deny",
    "question.title": "Clarification Requested",
    "question.placeholder": "Type your response…",
    "question.submit": "Submit Answer",
    "dock.files": "Files",
    "dock.review": "Diff Review",
    "dock.terminal": "Terminal",
    "dock.tasks": "Tasks",
    "terminal.open": "Open Shell",
    "terminal.close": "Close Shell",
    "terminal.placeholder": "Enter shell command…",
    "terminal.send": "Run",
    "tasks.empty": "No active background jobs or scheduled tasks.",
    "tasks.refresh": "Refresh",
    "review.empty": "Working tree is clean.",
    "review.expired": "Diff snapshot expired after workspace edits. Refresh to inspect current changes.",
    "review.truncatedLine": "Line exceeded 256 KiB safety bound and was truncated.",
    "settings.title": "Settings",
    "settings.tab.models": "Models & Access",
    "settings.tab.appearance": "Appearance",
    "settings.tab.plugins": "Plugins & Host Profile",
    "settings.models.readOnly":
      "Configuration writes are not granted to this browser session. Showing active routes in read-only mode.",
    "settings.models.defaultRoute": "Default Conversation Model",
    "settings.models.selectDefault": "Select default model…",
    "settings.models.providersHeading": "Managed Model Providers",
    "settings.models.addProvider": "Add Provider",
    "settings.models.edit": "Edit",
    "settings.models.remove": "Remove",
    "settings.models.confirmRemove": "Confirm Remove",
    "settings.models.keyConfigured": "Key Configured",
    "settings.models.keyMissing": "Key Missing",
    "settings.models.family": "Provider Family",
    "settings.models.deploymentName": "Deployment Name",
    "settings.models.endpoint": "API Endpoint URL",
    "settings.models.protocol": "Wire Protocol",
    "settings.models.path": "Completions Path",
    "settings.models.slot": "Credential Slot",
    "settings.models.apiKey": "API Key",
    "settings.models.saveKey": "Save Key",
    "settings.models.clearKey": "Clear Stored Key",
    "settings.models.discover": "Discover Models",
    "settings.models.discovered": "Discovered Models",
    "settings.models.modelsList": "Declared Models & Capacities",
    "settings.models.addModelRow": "Add Model",
    "settings.models.setDefaultOnSave": "Set first model as default for new conversations",
    "settings.models.saveProvider": "Save Provider",
    "settings.plugins.hostInventory": "Host Plugin Status",
    "settings.language": "Interface Language",
    "settings.theme": "Theme",
    "settings.theme.system": "System",
    "settings.theme.light": "Light",
    "settings.theme.dark": "Dark",
    "settings.profile": "Writable Host Profile",
    "settings.noProfile": "No writable Host Profile available on this connection.",
    "settings.leafEnable": "Enable {leaf}",
    "settings.save": "Apply Leaf Changes",
    "settings.cancel": "Cancel",
    "settings.close": "Close",
    "settings.securityNotice":
      "Security Boundary: Display preferences stay local to this browser. Host Profile leaf changes require explicit configuration grants and only toggle leaf enablement without overwriting uninspected leaf configuration.",
    "status.connected": "Connected",
    "status.reconnecting": "Reconnecting…",
    "status.dismissError": "Dismiss",
    "status.reloadRequired": "Plugin configuration changed; reloading workbench…",
    "surface.close": "Close",
    "surface.retry": "Retry Mount",
    "surface.historicalView": "Historical view (read-only)",
    "surface.historicalSandbox": "Historical sandbox surface (not active)",
    "surface.desktopDisabled": "Executable sandbox surfaces are disabled on Desktop.",
    "surface.unsupportedSandbox": "Executable sandbox surfaces are unavailable.",
    "surface.capacityReached":
      "Tab limit of 4 active sandbox surfaces reached. Close an active surface to mount this one.",
    "surface.initTimeout": "Surface did not initialize",
    "surface.navigationBlocked": "Surface terminated: unexpected navigation blocked",
    "surface.confirmRead": "Allow this sandbox surface to read workspace text ({path})?",
    "surface.allowRead": "Allow Read",
    "surface.denyRead": "Deny",
  },
  "zh-CN": {
    "app.title": "RSIversi",
    "nav.workspaces": "工作区",
    "nav.sessions": "会话列表",
    "nav.newSession": "新建会话",
    "nav.settings": "设置与模型中心",
    "nav.disconnect": "退出登录",
    "nav.attention": "待处理",
    "nav.emptySessions": "暂无会话，点击新建会话或在下方直接提问。",
    "view.chat": "对话视图",
    "view.trajectory": "执行轨迹",
    "view.export": "导出",
    "view.fork": "从此轮分支",
    "empty.heading": "已就绪：{workspace}",
    "empty.hint": "在下方输入指令，输入 @file 引用工作区路径，或按 Ctrl/Cmd+Enter 发送。",
    "composer.placeholder": "输入指令，使用 @file 引用工作区文件，或输入 / 调出命令…",
    "composer.send": "发送",
    "composer.cancel": "停止",
    "composer.attach": "上传附件",
    "composer.uploading": "正在流式上传…",
    "composer.removeAttachment": "移除附件 {name}",
    "composer.sandbox.default": "会话默认",
    "composer.sandbox.readOnly": "只读沙箱",
    "composer.sandbox.workspaceWrite": "工作区可写",
    "composer.sandbox.dangerFullAccess": "完全访问",
    "composer.model.label": "模型路由",
    "composer.model.configure": "配置模型…",
    "composer.model.empty": "尚未配置模型",
    "composer.effort.label": "推理强度",
    "composer.effort.default": "模型默认",
    "composer.scope.session": "当前会话",
    "composer.scope.turn": "仅本轮",
    "feedback.helpful": "有帮助",
    "feedback.unhelpful": "需改进",
    "approval.title": "需要操作审批",
    "approval.approve": "批准执行",
    "approval.deny": "拒绝",
    "question.title": "需要补充信息",
    "question.placeholder": "请输入补充回答…",
    "question.submit": "提交回答",
    "dock.files": "文件树",
    "dock.review": "变更审查",
    "dock.terminal": "终端",
    "dock.tasks": "后台任务",
    "terminal.open": "打开终端",
    "terminal.close": "关闭终端",
    "terminal.placeholder": "输入终端命令…",
    "terminal.send": "执行",
    "tasks.empty": "当前无运行中的后台任务或计划任务。",
    "tasks.refresh": "刷新",
    "review.empty": "当前工作区无未提交变更。",
    "review.expired": "工作区文件已更新，旧 Diff 快照已过期，请刷新查看最新变更。",
    "review.truncatedLine": "单行超过 256 KiB 安全上限，已安全截断显示。",
    "settings.title": "设置中心",
    "settings.tab.models": "模型与凭据",
    "settings.tab.appearance": "界面与外观",
    "settings.tab.plugins": "插件与宿主配置",
    "settings.models.readOnly": "当前浏览器会话未获配置写入授权，以下路由为只读视图。",
    "settings.models.defaultRoute": "新建会话默认模型",
    "settings.models.selectDefault": "选择默认模型…",
    "settings.models.providersHeading": "已托管模型服务商",
    "settings.models.addProvider": "添加服务商",
    "settings.models.edit": "编辑",
    "settings.models.remove": "移除",
    "settings.models.confirmRemove": "确认移除",
    "settings.models.keyConfigured": "密钥已配置",
    "settings.models.keyMissing": "缺少密钥",
    "settings.models.family": "服务商类型",
    "settings.models.deploymentName": "部署标识 (Deployment)",
    "settings.models.endpoint": "API 地址 (Endpoint)",
    "settings.models.protocol": "传输协议",
    "settings.models.path": "请求路径",
    "settings.models.slot": "凭据槽位",
    "settings.models.apiKey": "API 密钥",
    "settings.models.saveKey": "保存密钥",
    "settings.models.clearKey": "清除已存密钥",
    "settings.models.discover": "在线发现模型",
    "settings.models.discovered": "已发现候选模型",
    "settings.models.modelsList": "模型列表与容量配置",
    "settings.models.addModelRow": "添加模型",
    "settings.models.setDefaultOnSave": "保存后设为新会话默认模型",
    "settings.models.saveProvider": "保存服务商配置",
    "settings.plugins.hostInventory": "宿主插件运行状态",
    "settings.language": "界面语言",
    "settings.theme": "外观主题",
    "settings.theme.system": "跟随系统",
    "settings.theme.light": "浅色",
    "settings.theme.dark": "深色",
    "settings.profile": "可写宿主配置集 (Host Profile)",
    "settings.noProfile": "当前连接无可用的可写 Host Profile。",
    "settings.leafEnable": "启用 {leaf}",
    "settings.save": "应用配置项开关",
    "settings.cancel": "取消",
    "settings.close": "关闭",
    "settings.securityNotice":
      "安全边界提示：界面主题与语言仅保存在本地浏览器。宿主 Profile 节点变更需要显式授权，且仅切换节点启用状态，不会覆盖未读取的节点详细配置。",
    "status.connected": "已连接",
    "status.reconnecting": "正在重连…",
    "status.dismissError": "关闭提示",
    "status.reloadRequired": "插件图已变更，正在安全重载页面…",
    "surface.close": "关闭面板",
    "surface.retry": "重试挂载",
    "surface.historicalView": "历史只读视图",
    "surface.historicalSandbox": "历史沙箱视图（未激活）",
    "surface.desktopDisabled": "桌面端当前已禁用可执行沙箱视图。",
    "surface.unsupportedSandbox": "当前不可用可执行沙箱视图。",
    "surface.capacityReached": "当前标签页已达 4 个活动沙箱视图上限，请先关闭其他面板后再挂载。",
    "surface.initTimeout": "Surface did not initialize",
    "surface.navigationBlocked": "Surface terminated: unexpected navigation blocked",
    "surface.confirmRead": "允许此沙箱视图读取工作区文本文件（{path}）吗？",
    "surface.allowRead": "允许读取",
    "surface.denyRead": "拒绝",
  },
};

export function detectInitialLocale(navLang?: string): LocaleCode {
  try {
    if (!navLang && typeof localStorage !== "undefined") {
      const saved = localStorage.getItem(LOCALE_STORAGE_KEY);
      if (saved === "en" || saved === "zh-CN") {
        return saved;
      }
    }
  } catch {
    // Ignore restricted storage contexts.
  }
  const raw = navLang ?? (typeof navigator !== "undefined" ? navigator.language : "en");
  return raw.toLowerCase().startsWith("zh") ? "zh-CN" : "en";
}

export const localeStore = createStore<LocaleCode>(detectInitialLocale());

if (typeof document !== "undefined") {
  document.documentElement.lang = localeStore.getSnapshot();
}

export function setLocale(code: LocaleCode): void {
  localeStore.setState(code);
  try {
    if (typeof localStorage !== "undefined") {
      localStorage.setItem(LOCALE_STORAGE_KEY, code);
    }
  } catch {
    // Ignore restricted storage contexts.
  }
  if (typeof document !== "undefined") {
    document.documentElement.lang = code;
  }
}

export function t(key: string, params?: Record<string, string | number>): string {
  const code = localeStore.getSnapshot();
  const template = DICTIONARIES[code][key] ?? DICTIONARIES.en[key] ?? key;
  if (!params) return template;
  return template.replace(/\{(\w+)\}/g, (_, k: string) =>
    Object.prototype.hasOwnProperty.call(params, k) ? String(params[k]) : `{${k}}`,
  );
}
