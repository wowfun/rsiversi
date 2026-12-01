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
    "settings.title": "Settings & Host Profile Leaves",
    "settings.language": "Interface Language",
    "settings.theme": "Theme",
    "settings.theme.system": "System",
    "settings.theme.light": "Light",
    "settings.theme.dark": "Dark",
    "settings.profile": "Writable Host Profile",
    "settings.noProfile": "No writable Host Profile available on this connection.",
    "settings.leafEnable": "Enable {leaf}",
    "settings.save": "Apply Leaf Changes",
    "settings.close": "Close",
    "settings.securityNotice":
      "Security Boundary: Display preferences stay local to this browser. Host Profile leaf changes require explicit configuration grants and only toggle leaf enablement without overwriting uninspected leaf configuration.",
    "status.connected": "Connected",
    "status.reconnecting": "Reconnecting…",
    "status.dismissError": "Dismiss",
    "status.reloadRequired": "Plugin configuration changed; reloading workbench…",
  },
  "zh-CN": {
    "app.title": "RSIversi",
    "nav.workspaces": "工作区",
    "nav.sessions": "会话列表",
    "nav.newSession": "新建会话",
    "nav.settings": "设置与插件中心",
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
    "settings.title": "系统设置与宿主配置项",
    "settings.language": "界面语言",
    "settings.theme": "外观主题",
    "settings.theme.system": "跟随系统",
    "settings.theme.light": "浅色",
    "settings.theme.dark": "深色",
    "settings.profile": "可写宿主配置集 (Host Profile)",
    "settings.noProfile": "当前连接无可用的可写 Host Profile。",
    "settings.leafEnable": "启用 {leaf}",
    "settings.save": "应用配置项开关",
    "settings.close": "关闭",
    "settings.securityNotice":
      "安全边界提示：界面主题与语言仅保存在本地浏览器。宿主 Profile 节点变更需要显式授权，且仅切换节点启用状态，不会覆盖未读取的节点详细配置。",
    "status.connected": "已连接",
    "status.reconnecting": "正在重连…",
    "status.dismissError": "关闭提示",
    "status.reloadRequired": "插件图已变更，正在安全重载页面…",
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
