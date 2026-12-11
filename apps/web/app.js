let workbenchMounted = false;

const LAUNCHER_COPY = {
  en: {
    opening: "Opening RSIversi…",
    preparing: "Preparing the workbench…",
    unableStart: "Unable to start the workbench.",
    continueSession: "Continue with existing session",
    loginPromptPrefix: "Sign in with a browser device registration receipt from ",
    loginPromptSuffix: ".",
    receiptLabel: "Device registration receipt or token",
    connect: "Connect browser",
    reconnect: "Reconnect saved session",
    pasteReceipt: "Paste the JSON receipt from `rsi run devices -- register browser`.",
    malformedJson: "Device receipt JSON is malformed.",
    invalidToken: "Device receipt does not contain a valid 64-character token.",
    expectedReceipt: "Expected a JSON device receipt or 64-character browser token.",
    checkingSession: "Checking saved browser session…",
    signIn: "Sign in to continue.",
    noCookie: "No active browser session cookie was found for this origin.",
    authenticating: "Authenticating browser device…",
    tokenRejected: "Device token was rejected or a conflicting session cookie is present.",
    loginFailed: status => `Device login failed (${status}).`,
    httpsReceipt: "Use a device receipt to connect to this HTTPS listener.",
    connectPrompt: "Connect this browser to RSIversi.",
    launchUnavailable: "Local launch link unavailable.",
    launchExpired: "This one-use launch link has expired or was already used. Run `rsi web` to open a fresh launch link.",
    launchFailed: status => `Local launch bootstrap failed (${status}). Run \`rsi web\` for a fresh launch link or sign in with a device receipt.`,
    noLocalSession: "No active local launch session.",
    noLocalSessionHelp: "Run `rsi web` to open a fresh authenticated launch link, or connect with a device receipt below.",
    unableReach: "Unable to reach RSIversi.",
  },
  "zh-CN": {
    opening: "正在打开 RSIversi…",
    preparing: "正在准备工作台…",
    unableStart: "无法启动工作台。",
    continueSession: "继续使用现有会话",
    loginPromptPrefix: "请使用来自 ",
    loginPromptSuffix: " 的浏览器设备注册凭据登录。",
    receiptLabel: "设备注册凭据或令牌",
    connect: "连接浏览器",
    reconnect: "重新连接已保存的会话",
    pasteReceipt: "请粘贴来自 `rsi run devices -- register browser` 的 JSON 凭据。",
    malformedJson: "设备凭据 JSON 格式无效。",
    invalidToken: "设备凭据不包含有效的 64 位令牌。",
    expectedReceipt: "请输入 JSON 设备凭据或 64 位浏览器令牌。",
    checkingSession: "正在检查已保存的浏览器会话…",
    signIn: "请登录以继续。",
    noCookie: "此来源未找到有效的浏览器会话 Cookie。",
    authenticating: "正在验证浏览器设备…",
    tokenRejected: "设备令牌被拒绝，或存在冲突的会话 Cookie。",
    loginFailed: status => `设备登录失败（${status}）。`,
    httpsReceipt: "请使用设备凭据连接此 HTTPS 监听器。",
    connectPrompt: "将此浏览器连接到 RSIversi。",
    launchUnavailable: "本地启动链接不可用。",
    launchExpired: "此一次性启动链接已过期或已使用。请运行 `rsi web` 获取新的启动链接。",
    launchFailed: status => `本地启动引导失败（${status}）。请运行 \`rsi web\` 获取新的启动链接，或使用设备凭据登录。`,
    noLocalSession: "当前没有活动的本地启动会话。",
    noLocalSessionHelp: "请运行 `rsi web` 打开新的认证启动链接，或在下方输入设备凭据连接。",
    unableReach: "无法连接到 RSIversi。",
  },
};

function detectLauncherLocale() {
  const langs = navigator.languages?.length ? navigator.languages : [navigator.language || "en"];
  for (const lang of langs) {
    if (/^zh(?:-|$)/i.test(lang)) return "zh-CN";
    if (/^en(?:-|$)/i.test(lang)) return "en";
  }
  return "en";
}

const launcherLocale = detectLauncherLocale();
const copy = LAUNCHER_COPY[launcherLocale];
document.documentElement.lang = launcherLocale;

if (
  (window.top === undefined || window === window.top) &&
  typeof window.__RSI_DESKTOP_INVOKE__ === "function"
) {
  const protocol = { name: "rsi.desktop.bridge", version: 10 };
  const call = operation =>
    window
      .__RSI_DESKTOP_INVOKE__(JSON.stringify({ protocol, operation }))
      .catch(() => {});
  window.addEventListener("rsi-native-close", ev => {
    if (!workbenchMounted && typeof ev.detail === "number") {
      call({ kind: "close", attempt: ev.detail, ready: true });
    }
  });
  call({ kind: "hello" });
}

const fragment = location.hash;
history.replaceState(null, "", location.pathname + location.search);
const ticket = /^#rsi-launch=([0-9a-f]{64})$/.exec(fragment)?.[1];

const inlineBootstrapEl = document.getElementById("rsi-authenticated-bootstrap");
let inlineBootstrap = null;
if (inlineBootstrapEl?.textContent) {
  try {
    inlineBootstrap = JSON.parse(inlineBootstrapEl.textContent);
  } catch {
    inlineBootstrap = null;
  }
  inlineBootstrapEl.remove();
}

const launcherShell = document.getElementById("launcher-shell");
const statusEl = document.getElementById("status");
const errorEl = document.getElementById("error");
const recoveryEl = document.getElementById("session-recovery");
const continueBtn = document.getElementById("continue-session");
const loginPanel = document.getElementById("login-panel");
const loginHeading = document.getElementById("login-heading");
const loginForm = document.getElementById("login-form");
const receiptLabel = document.querySelector('label[for="receipt"]');
const receiptInput = document.getElementById("receipt");
const connectBtn = document.getElementById("connect-button");
const reconnectBtn = document.getElementById("reconnect-button");

if (statusEl) statusEl.textContent = copy.opening;
if (continueBtn) continueBtn.textContent = copy.continueSession;
if (loginHeading) {
  const code = document.createElement("code");
  code.textContent = "rsi run devices -- register browser";
  loginHeading.replaceChildren(
    document.createTextNode(copy.loginPromptPrefix),
    code,
    document.createTextNode(copy.loginPromptSuffix),
  );
}
if (receiptLabel) receiptLabel.textContent = copy.receiptLabel;
if (connectBtn) connectBtn.textContent = copy.connect;
if (reconnectBtn) reconnectBtn.textContent = copy.reconnect;

let recoveredBootstrap = null;

function showStatus(text) {
  if (!statusEl) return;
  statusEl.hidden = !text;
  statusEl.textContent = text;
}

function showError(text) {
  if (!errorEl) return;
  if (!text) {
    errorEl.hidden = true;
    errorEl.textContent = "";
    return;
  }
  errorEl.hidden = false;
  errorEl.textContent = text;
}

async function enterWorkbench(bootstrap) {
  showError("");
  showStatus(copy.preparing);
  if (launcherShell) launcherShell.hidden = true;
  delete document.body.dataset.rsiLauncher;
  workbenchMounted = true;
  try {
    const mod = await import("/assets/workbench.js");
    await mod.bootOwnedWorkbench(bootstrap ?? null);
  } catch (err) {
    workbenchMounted = false;
    document.body.dataset.rsiLauncher = "1";
    if (launcherShell) launcherShell.hidden = false;
    revealLogin(copy.unableStart, String(err?.message ?? err));
  }
}

async function probeDocumentCookie() {
  const res = await fetch("/document/", {
    method: "HEAD",
    credentials: "same-origin",
  });
  return res.ok;
}

function parseReceipt(raw) {
  const trimmed = raw.trim();
  if (!trimmed) {
    throw new Error(copy.pasteReceipt);
  }
  if (trimmed.startsWith("{")) {
    let parsed;
    try {
      parsed = JSON.parse(trimmed);
    } catch {
      throw new Error(copy.malformedJson);
    }
    const token = typeof parsed?.token === "string" ? parsed.token.trim() : "";
    if (token.length !== 64) {
      throw new Error(copy.invalidToken);
    }
    const deviceId =
      typeof parsed?.device_id === "string" && parsed.device_id.trim()
        ? parsed.device_id.trim()
        : null;
    return { token, deviceId };
  }
  if (trimmed.length === 64 && !/\s/.test(trimmed)) {
    return { token: trimmed, deviceId: null };
  }
  throw new Error(copy.expectedReceipt);
}

function revealLogin(promptText, alertText = "") {
  showStatus(promptText);
  showError(alertText);
  if (loginPanel) loginPanel.hidden = false;
  receiptInput?.focus();
}

continueBtn?.addEventListener("click", () => {
  void enterWorkbench(recoveredBootstrap ?? inlineBootstrap);
});

reconnectBtn?.addEventListener("click", async () => {
  showError("");
  showStatus(copy.checkingSession);
  try {
    if (location.protocol !== "https:") {
      const res = await fetch("/api/v2/browser-bootstrap", {
        method: "POST",
        credentials: "same-origin",
        headers: { "x-rsi-csrf": "1" },
      }).catch(() => null);
      if (res?.ok) {
        const payload = await res.json().catch(() => null);
        await enterWorkbench(payload);
        return;
      }
    }
    if (await probeDocumentCookie()) {
      location.replace("/");
      return;
    }
    revealLogin(copy.signIn, copy.noCookie);
  } catch (err) {
    revealLogin(copy.signIn, String(err?.message ?? err));
  }
});

loginForm?.addEventListener("submit", async ev => {
  ev.preventDefault();
  if (!receiptInput) return;
  let credential;
  try {
    credential = parseReceipt(receiptInput.value);
  } catch (err) {
    showError(String(err?.message ?? err));
    receiptInput.focus();
    return;
  }
  receiptInput.value = "";
  if (connectBtn) connectBtn.disabled = true;
  showError("");
  showStatus(copy.authenticating);
  try {
    const headers = {
      "x-rsi-csrf": "1",
      authorization: `Bearer ${credential.token}`,
    };
    if (credential.deviceId) {
      headers["x-rsi-expected-device"] = credential.deviceId;
    }
    const res = await fetch("/api/v2/login", {
      method: "POST",
      credentials: "same-origin",
      headers,
    });
    if (!res.ok) {
      throw new Error(
        res.status === 401
          ? copy.tokenRejected
          : copy.loginFailed(res.status),
      );
    }
    const payload = await res.json().catch(() => null);
    await enterWorkbench(payload);
  } catch (err) {
    if (connectBtn) connectBtn.disabled = false;
    revealLogin(copy.signIn, String(err?.message ?? err));
  }
});

try {
  if (location.protocol === "https:") {
    if (ticket) {
      revealLogin(copy.signIn, copy.httpsReceipt);
    } else if (inlineBootstrap) {
      await enterWorkbench(inlineBootstrap);
    } else {
      revealLogin(copy.connectPrompt);
    }
  } else if (ticket) {
    // Explicit #rsi-launch= ticket always takes precedence over any existing cookie/inline bootstrap.
    const res = await fetch("/api/v2/browser-bootstrap", {
      method: "POST",
      credentials: "same-origin",
      headers: {
        "x-rsi-csrf": "1",
        "x-rsi-launch-ticket": ticket,
      },
    });
    if (res.ok) {
      const payload = await res.json().catch(() => null);
      await enterWorkbench(payload);
    } else if (res.status === 401) {
      const existing = await fetch("/api/v2/browser-bootstrap", {
        method: "POST",
        credentials: "same-origin",
        headers: { "x-rsi-csrf": "1" },
      }).catch(() => null);
      if (existing?.ok && recoveryEl) {
        recoveredBootstrap = await existing.json().catch(() => null);
        recoveryEl.hidden = false;
      }
      revealLogin(copy.launchUnavailable, copy.launchExpired);
    } else {
      revealLogin(copy.signIn, copy.launchFailed(res.status));
    }
  } else if (inlineBootstrap) {
    await enterWorkbench(inlineBootstrap);
  } else {
    revealLogin(copy.noLocalSession, copy.noLocalSessionHelp);
  }
} catch (error) {
  revealLogin(copy.unableReach, String(error?.message ?? error));
}
