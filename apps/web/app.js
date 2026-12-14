let workbenchMounted = false;

const LAUNCHER_COPY = {
  en: {
    opening: "Opening RSIversi…",
    preparing: "Preparing the workbench…",
    unableStart: "Unable to start the workbench.",
    continueSession: "Continue with existing session",
    pairCode: "Six-digit invitation code",
    pairAsk: "Request access",
    pairCheck: "Check request",
    pairCancel: "Cancel request",
    pairWait: "Ask the owner to approve only if this number matches.",
    pairLost: "The request could not be confirmed. Check its status before trying again.",
    pairUnavailable: "Pairing is unavailable here. Use a device receipt.",
    pairOutcome: {
      invalid: "Incorrect code. Check the invitation and try again.",
      expired: "This invitation has expired. Ask the owner for a new code.",
      used: "Another browser has claimed this code. Ask for a new one.",
      cancelled: "The pairing request was cancelled.",
      exhausted: "Too many incorrect attempts. Ask for a new code.",
      revoked: "Access for this browser was revoked.",
    },
    loginPromptPrefix: "Or use a device receipt from ",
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
    unableReach: "Unable to reach RSIversi.",
  },
  "zh-CN": {
    opening: "正在打开 RSIversi…",
    preparing: "正在准备工作台…",
    unableStart: "无法启动工作台。",
    continueSession: "继续使用现有会话",
    pairCode: "六位邀请码",
    pairAsk: "申请连接",
    pairCheck: "查看申请状态",
    pairCancel: "取消申请",
    pairWait: "请让所有者核对下方号码，仅在两端号码一致时批准连接。",
    pairLost: "暂时无法确认结果。请先查看申请状态。",
    pairUnavailable: "此地址不支持配对，请使用设备凭据连接。",
    pairOutcome: {
      invalid: "邀请码有误，请核对后重试。",
      expired: "邀请已过期，请向所有者获取新的邀请码。",
      used: "其他浏览器已使用此邀请码，请获取新的邀请码。",
      cancelled: "配对申请已取消。",
      exhausted: "错误次数过多，请获取新的邀请码。",
      revoked: "此浏览器的访问权限已撤销。",
    },
    loginPromptPrefix: "也可以使用来自 ",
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
  const protocol = { name: "rsi.desktop.bridge", version: 11 };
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

function takeFragment() {
  const value = location.hash;
  if (value) history.replaceState(null, "", location.pathname + location.search);
  return value;
}
const fragment = takeFragment();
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
  if (loginPanel.hidden) {
    loginPanel.hidden = false;
    bindPairing();
  }
  (ticket || alertText ? receiptInput : document.getElementById("pair-code")).focus({ preventScroll: true });
}

function bindPairing() {
  const form = document.getElementById("pair-form");
  const input = document.getElementById("pair-code");
  const request = document.getElementById("pair-request");
  const instruction = document.getElementById("pair-instruction");
  const number = document.getElementById("pair-number");
  const check = document.getElementById("pair-check");
  const cancel = document.getElementById("pair-cancel");
  form.querySelector("label").textContent = copy.pairCode;
  form.querySelector("button").textContent = copy.pairAsk;
  check.textContent = copy.pairCheck;
  cancel.textContent = copy.pairCancel;
  let key;
  let timer;
  let active;
  function prefill(hash) {
    const code = /^#rsi-pair=([0-9]{6})$/.exec(hash)?.[1];
    if (code && !key && !workbenchMounted) {
      input.value = code;
      showError("");
      showStatus(copy.connectPrompt);
      input.focus({ preventScroll: true });
    }
  }
  if (!inlineBootstrap && !ticket) prefill(fragment);
  window.addEventListener("hashchange", () => {
    if (location.hash.startsWith("#rsi-pair=")) prefill(takeFragment());
  });
  const waiting = () => key && !active && check.hidden;
  document.addEventListener("visibilitychange", () => {
    clearTimeout(timer);
    if (waiting() && !document.hidden) void exchange("status");
  });

  function finish(message) {
    key = undefined;
    number.textContent = "";
    instruction.textContent = "";
    request.hidden = true;
    form.hidden = loginHeading.hidden = loginForm.hidden = false;
    showStatus(message);
    input.focus();
  }

  async function exchange(action) {
    clearTimeout(timer);
    active?.abort();
    const current = new AbortController();
    active = current;
    const headers = {
      "x-rsi-csrf": "1",
      "x-rsi-pairing-key": key,
      "x-rsi-pairing-action": action,
    };
    if (action === "claim") {
      headers["x-rsi-pairing-code"] = input.value;
      input.value = "";
      form.hidden = loginHeading.hidden = loginForm.hidden = true;
      request.hidden = false;
    }
    check.hidden = true;
    cancel.disabled = action !== "status";
    showError("");
    try {
      const response = await fetch("/api/v2/browser-pairing", {
        method: "POST", credentials: "same-origin", signal: current.signal, headers,
      });
      if (!response.ok) {
        if (action === "claim" && [401, 404, 503].includes(response.status)) {
          return finish(copy.pairUnavailable);
        }
        throw new Error();
      }
      const result = await response.json();
      if (current.signal.aborted) return;
      if (result.status === "completed") {
        location.replace("/");
      } else if (result.status === "pending") {
        if (number.textContent !== result.confirmation) {
          instruction.textContent = copy.pairWait;
          number.textContent = result.confirmation;
        }
        if (!document.hidden) timer = setTimeout(() => exchange("status"), 2000);
      } else {
        finish(copy.pairOutcome[result.status] ?? copy.pairUnavailable);
      }
    } catch {
      if (current.signal.aborted) return;
      showError(copy.pairLost);
      check.hidden = false;
    } finally {
      if (active === current) {
        active = undefined;
        cancel.disabled = false;
        if (action === "claim" && !request.hidden) (check.hidden ? cancel : check).focus();
      }
    }
  }
  form.addEventListener("submit", ev => {
    ev.preventDefault();
    key = Array.from(crypto.getRandomValues(new Uint8Array(32)), byte => byte.toString(16).padStart(2, "0")).join("");
    void exchange("claim");
  });
  check.addEventListener("click", () => exchange("status"));
  cancel.addEventListener("click", () => exchange("cancel"));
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
    revealLogin(copy.connectPrompt);
  }
} catch (error) {
  revealLogin(copy.unableReach, String(error?.message ?? error));
}
