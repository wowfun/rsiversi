import { createStore } from "./store.ts";

export type LocaleCode = "en" | "zh-CN";

const DICTIONARIES: Record<LocaleCode, Record<string, string>> = {
  en: {
    "app.title": "RSIversi",
    "nav.workspaces": "Workspaces",
    "nav.sessions": "Sessions",
    "nav.newSession": "New Session",
    "nav.settings": "Settings & Plugins",
    "nav.disconnect": "Sign Out",
    "nav.attention": "Needs Attention",
    "view.chat": "Chat",
    "view.trajectory": "Trajectory",
    "view.export": "Export Session",
    "view.fork": "Fork Here",
    "composer.placeholder": "Ask RSIversi, @file to reference workspace paths, or / for commands…",
    "composer.send": "Send",
    "composer.cancel": "Stop",
    "composer.attach": "Attach File",
    "composer.uploading": "Uploading…",
    "composer.sandbox.readOnly": "Read Only",
    "composer.sandbox.workspaceWrite": "Workspace Write",
    "composer.sandbox.dangerFullAccess": "Full Access",
    "feedback.helpful": "Helpful",
    "feedback.unhelpful": "Needs Work",
    "approval.title": "Approval Required",
    "approval.approve": "Approve",
    "approval.deny": "Deny",
    "question.title": "Clarification Requested",
    "question.submit": "Submit Answer",
    "dock.files": "Files",
    "dock.review": "Diff Review",
    "dock.terminal": "Terminal",
    "dock.tasks": "Tasks",
    "review.empty": "Working tree is clean.",
    "review.expired": "Diff snapshot expired after workspace edits. Refresh to inspect current changes.",
    "review.truncatedLine": "Line exceeded 256 KiB safety bound and was truncated.",
    "settings.title": "Settings & Plugin Host",
    "settings.language": "Interface Language",
    "settings.theme": "Theme",
    "settings.theme.system": "System",
    "settings.theme.light": "Light",
    "settings.theme.dark": "Dark",
    "settings.nodeRuntime": "Shared Node.js Runtime (rsi.node.runtime)",
    "settings.pluginHost": "External Plugin Host (rsi.plugin.host)",
    "settings.securityNotice":
      "Security Boundary: Host plugins execute local OS subprocesses under your user account, and enabled web_module scripts run in this same-origin workbench document.",
    "status.connected": "Connected",
    "status.reconnecting": "Reconnecting…",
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
    "view.chat": "对话视图",
    "view.trajectory": "执行轨迹",
    "view.export": "导出会话",
    "view.fork": "从此轮分支",
    "composer.placeholder": "输入指令，使用 @file 引用工作区文件，或输入 / 调出命令…",
    "composer.send": "发送",
    "composer.cancel": "停止",
    "composer.attach": "上传附件",
    "composer.uploading": "正在流式上传…",
    "composer.sandbox.readOnly": "只读沙箱",
    "composer.sandbox.workspaceWrite": "工作区可写",
    "composer.sandbox.dangerFullAccess": "完全访问",
    "feedback.helpful": "有帮助",
    "feedback.unhelpful": "需改进",
    "approval.title": "需要操作审批",
    "approval.approve": "批准执行",
    "approval.deny": "拒绝",
    "question.title": "需要补充信息",
    "question.submit": "提交回答",
    "dock.files": "文件树",
    "dock.review": "变更审查",
    "dock.terminal": "终端",
    "dock.tasks": "后台任务",
    "review.empty": "当前工作区无未提交变更。",
    "review.expired": "工作区文件已更新，旧 Diff 快照已过期，请刷新查看最新变更。",
    "review.truncatedLine": "单行超过 256 KiB 安全上限，已安全截断显示。",
    "settings.title": "系统设置与插件宿主",
    "settings.language": "界面语言",
    "settings.theme": "外观主题",
    "settings.theme.system": "跟随系统",
    "settings.theme.light": "浅色",
    "settings.theme.dark": "深色",
    "settings.nodeRuntime": "共享 Node.js 运行时 (rsi.node.runtime)",
    "settings.pluginHost": "外部插件宿主 (rsi.plugin.host)",
    "settings.securityNotice":
      "安全边界提示：宿主插件以当前系统用户身份运行本地子进程，已启用的前端模块运行在当前同源工作台文档中。",
    "status.connected": "已连接",
    "status.reconnecting": "正在重连…",
    "status.reloadRequired": "插件图已变更，正在安全重载页面…",
  },
};

export function detectInitialLocale(navLang?: string): LocaleCode {
  const raw = navLang ?? (typeof navigator !== "undefined" ? navigator.language : "en");
  return raw.toLowerCase().startsWith("zh") ? "zh-CN" : "en";
}

export const localeStore = createStore<LocaleCode>(detectInitialLocale());

export function setLocale(code: LocaleCode): void {
  localeStore.setState(code);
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
