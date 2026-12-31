const LAUNCHER_COPY = {
  en: {
    opening: "Opening RSIversi…",
    preparing: "Preparing the workbench…",
    unableStart: "Unable to start the workbench.",
    importFailed: "The workbench files couldn’t load. Check the connection to the Host and reload.",
    connecting: "Connecting to the Host…",
    activation: (id, step, total) => `Starting ${id} (${step} of ${total})…`,
    activationFailed: id => `Couldn’t start the “${id}” plugin. Check its installation on the Host and reload.`,
    initFailed: "Workbench initialization failed. Check the Host configuration and reload.",
    reload: "Reload",
    continueSession: "Continue with existing session",
    pairCode: "Invitation code (optional)",
    pairAsk: "Request to pair",
    pairCreating: "Requesting approval…",
    pairLimit: "Too many requests. Wait a moment before requesting again.",
    pairCheck: "Check request",
    pairCancel: "Cancel request",
    pairWaiting: "Waiting for approval…",
    pairWait: "Ask the owner to open Settings → Remote connection. Approve only if the codes match.",
    pairLost: "The request could not be confirmed. Check its status before trying again.",
    pairUnavailable: "Pairing is unavailable here. Use a device receipt.",
    pairOutcome: {
      invalid: "Incorrect code. Check the invitation and try again.",
      expired: "This request expired. Request to pair again.",
      used: "Another browser has claimed this code. Ask for a new one.",
      cancelled: "The pairing request was cancelled.",
      exhausted: "Too many incorrect attempts. Ask for a new code.",
      revoked: "Access for this browser was revoked.",
    },
    loginPrompt: "Or run this command on the host and paste the receipt below.",
    receiptLabel: "Device registration receipt or token",
    connect: "Connect browser",
    reconnect: "Reconnect saved session",
    malformedJson: "Device receipt JSON is malformed.",
    invalidToken: "Device receipt does not contain a valid 64-character token.",
    invalidDevice: "The device ID is missing or invalid. Paste the complete registration receipt.",
    expectedReceipt: "Expected a JSON device receipt or 64-character browser token.",
    checkingSession: "Checking saved browser session…",
    signIn: "Sign in to continue.",
    noCookie: "No active browser session was found. Sign in to reconnect.",
    authenticating: "Authenticating browser device…",
    tokenRejected: "Device token was rejected or a conflicting session cookie is present.",
    loginFailed: status => `Device login failed (${status}).`,
    httpsReceipt: "Use a device receipt to connect to this HTTPS listener.",
    connectPrompt: "Connect this browser to RSIversi.",
    launchExpired: "This link is invalid. Run rsi web for a new link. If access was revoked, contact the host owner.",
    launchFailed: status => `Could not open the launch link (${status}). Run rsi web for a fresh launch link or sign in with a device receipt.`,
    unableReach: "Unable to reach RSIversi.",
  },
  "zh-CN": {
    opening: "正在打开 RSIversi…",
    preparing: "正在准备工作台…",
    unableStart: "无法启动工作台。",
    importFailed: "无法加载工作台文件。请检查与主机的连接后重新加载。",
    connecting: "正在连接主机…",
    activation: (id, step, total) => `正在启动插件“${id}”（${step}/${total}）…`,
    activationFailed: id => `无法启动插件“${id}”。请检查主机上的插件安装并重新加载。`,
    initFailed: "工作台初始化失败。请检查主机配置后重新加载。",
    reload: "重新加载",
    continueSession: "继续使用现有会话",
    pairCode: "邀请码（可选）",
    pairAsk: "申请配对",
    pairCreating: "正在申请配对…",
    pairLimit: "申请过于频繁，请稍候再试。",
    pairCheck: "查看申请状态",
    pairCancel: "取消申请",
    pairWaiting: "正在等待批准…",
    pairWait: "请让所有者打开「设置 → 远程连接」，仅在两端配对码一致时批准连接。",
    pairLost: "暂时无法确认结果。请先查看申请状态。",
    pairUnavailable: "此地址不支持配对，请使用设备凭据连接。",
    pairOutcome: {
      invalid: "邀请码有误，请核对后重试。",
      expired: "申请已过期，请重新申请配对。",
      used: "其他浏览器已使用此邀请码，请获取新的邀请码。",
      cancelled: "配对申请已取消。",
      exhausted: "错误次数过多，请获取新的邀请码。",
      revoked: "此浏览器的访问权限已撤销。",
    },
    loginPrompt: "也可在主机上运行此命令，然后粘贴设备凭据。",
    receiptLabel: "设备注册凭据或令牌",
    connect: "连接浏览器",
    reconnect: "重新连接已保存的会话",
    malformedJson: "设备凭据 JSON 格式无效。",
    invalidToken: "设备凭据不包含有效的 64 位令牌。",
    invalidDevice: "缺少设备 ID 或 ID 无效。请粘贴完整的设备注册凭据。",
    expectedReceipt: "请输入 JSON 设备凭据或 64 位浏览器令牌。",
    checkingSession: "正在检查已保存的浏览器会话…",
    signIn: "请登录以继续。",
    noCookie: "没有可用的浏览器会话，请重新登录。",
    authenticating: "正在验证浏览器设备…",
    tokenRejected: "设备令牌被拒绝，或存在冲突的会话 Cookie。",
    loginFailed: status => `设备登录失败（${status}）。`,
    httpsReceipt: "请使用设备凭据连接此 HTTPS 监听器。",
    connectPrompt: "将此浏览器连接到 RSIversi。",
    launchExpired: "链接已失效。请运行 rsi web 获取新链接。若权限已撤销，请联系主机所有者。",
    launchFailed: status => `无法打开启动链接（${status}）。请运行 rsi web 获取新的启动链接，或使用设备凭据登录。`,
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

await launch();

async function launch() {
  let workbenchMounted = false;
  const launcherLocale = detectLauncherLocale();
  const copy = LAUNCHER_COPY[launcherLocale];
  document.documentElement.lang = launcherLocale;

  let desktopHello;
  let launcherClose;
  if (
    (window.top === undefined || window === window.top) &&
    typeof window.__RSI_DESKTOP_INVOKE__ === "function"
  ) {
    const [name, version] = document.querySelector('meta[name="rsi-desktop-bridge"]').content.split("/");
    const protocol = { name, version: Number(version) };
    const call = operation =>
      window
        .__RSI_DESKTOP_INVOKE__(JSON.stringify({ protocol, operation }))
        .catch(() => {});
    launcherClose = ev => {
      if (!workbenchMounted && typeof ev.detail === "number") {
        call({ kind: "close", attempt: ev.detail, ready: true });
      }
    };
    window.addEventListener("rsi-native-close", launcherClose);
    desktopHello = call({ kind: "hello" });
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
  const bootProgress = document.getElementById("boot-progress");
  const retryBoot = document.getElementById("retry-boot");
  const errorEl = document.getElementById("error");
  statusEl.textContent = copy.opening;

  function showStatus(text) {
    statusEl.hidden = !text;
    statusEl.textContent = text;
  }

  function showError(text) {
    errorEl.hidden = !text;
    errorEl.textContent = text;
  }

  let login;

  async function enterWorkbench(bootstrap) {
    login?.dispose();
    login = undefined;
    showError("");
    bootProgress.hidden = false;
    showStatus(copy.preparing);
    let failure = copy.importFailed;
    let plugin;
    let preconnected;
    try {
      const styles = new Promise((resolve, reject) => {
        const link = document.createElement("link");
        link.rel = "stylesheet";
        link.href = "/document/assets/workbench.css";
        link.onload = resolve;
        link.onerror = reject;
        document.head.prepend(link);
      });
      const pending = Promise.all([import("/document/assets/workbench.js"), styles]);
      if ((bootstrap?.profile_preferences?.value?.locale ?? launcherLocale) === "zh-CN") {
        const dictionary = document.createElement("link");
        dictionary.rel = "modulepreload";
        dictionary.href = "/document/assets/kernel/i18n-zh.js";
        document.head.append(dictionary);
      }
      if (bootstrap?.device_id && bootstrap?.host_epoch && typeof WebSocket === "function") {
        const proto = location.protocol === "https:" ? "wss:" : "ws:";
        const subprotocol = `rsi-mux-v2.${bootstrap.device_id}.${bootstrap.host_epoch}`;
        try {
          const socket = new WebSocket(`${proto}//${location.host}/api/v2/mux`, [subprotocol]);
          preconnected = { subprotocol, socket };
        } catch {}
      }
      const [mod] = await pending;
      failure = copy.initFailed;
      await mod.bootOwnedWorkbench(bootstrap ?? null, {
        desktopHello,
        preconnected,
        mounted() {
          workbenchMounted = true;
          delete document.body.dataset.rsiLauncher;
          launcherShell.dataset.connecting = "";
          showStatus(copy.connecting);
        },
        activating(id, index, total) {
          plugin = id;
          showStatus(copy.activation(id, index + 1, total));
          bootProgress.setAttribute("aria-valuemax", total);
          bootProgress.setAttribute("aria-valuenow", index);
          const arc = bootProgress.querySelector("circle");
          arc.setAttribute("pathLength", total + 1);
          arc.setAttribute("stroke-dasharray", (index + 1) + " " + (total + 1));
        },
      });
      if (launcherClose) window.removeEventListener("rsi-native-close", launcherClose);
      launcherShell.hidden = true;
      launcherShell.remove();
    } catch (error) {
      preconnected?.socket.close();
      console.error("[rsi] workbench activation failed", plugin || "(boot)", error);
      workbenchMounted = false;
      document.body.dataset.rsiLauncher = "1";
      delete launcherShell.dataset.connecting;
      bootProgress.hidden = true;
      showStatus(copy.unableStart);
      showError(plugin ? copy.activationFailed(plugin) : failure);
      retryBoot.hidden = false;
      retryBoot.textContent = copy.reload;
      retryBoot.onclick = () => location.reload();
      retryBoot.focus();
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
      if (typeof parsed.id !== "string" || !/^[0-9a-f]{32}$/.test(parsed.id)) {
        throw new Error(copy.invalidDevice);
      }
      return { token, deviceId: parsed.id };
    }
    if (trimmed.length === 64 && !/\s/.test(trimmed)) {
      return { token: trimmed, deviceId: null };
    }
    throw new Error(copy.expectedReceipt);
  }

  function revealLogin(promptText, alertText = "", offerContinue = false) {
    bootProgress.hidden = true;
    showStatus(promptText);
    if (login) return login.retry(alertText);
    showError(alertText);
    login = mountLogin(offerContinue);
    const target = offerContinue ? "continue-session" : alertText ? "error" : "pair-code";
    document.getElementById(target).focus();
  }

  function mountLogin(offerContinue) {
    const template = document.getElementById("login-controls");
    const panel = template.content.firstElementChild;
    template.replaceWith(panel);
    const lifetime = new AbortController();
    const events = { signal: lifetime.signal };
    const loginHeading = document.getElementById("login-heading");
    const loginForm = document.getElementById("login-form");
    const receiptInput = document.getElementById("receipt");
    const receiptError = document.getElementById("receipt-error");
    const reconnectBtn = document.getElementById("reconnect-button");
    loginHeading.querySelector("span").textContent = copy.loginPrompt;
    loginForm.querySelector("label").textContent = copy.receiptLabel;
    document.getElementById("connect-button").textContent = copy.connect;
    if (offerContinue) {
      const button = document.getElementById("continue-session");
      button.textContent = copy.continueSession;
      button.addEventListener("click", () => void enterWorkbench(inlineBootstrap), events);
      document.getElementById("session-recovery").hidden = false;
      reconnectBtn.hidden = true;
    } else {
      reconnectBtn.textContent = copy.reconnect;
      reconnectBtn.addEventListener("click", () => {
        clearReceiptError();
        panel.disabled = true;
        void reconnect();
      }, events);
    }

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
      if (code && !key) {
        input.value = code;
        showError("");
        showStatus(copy.connectPrompt);
        input.focus({ preventScroll: true });
      }
    }
    if (!inlineBootstrap && !ticket) prefill(fragment);
    window.addEventListener("hashchange", () => {
      if (location.hash.startsWith("#rsi-pair=")) prefill(takeFragment());
    }, events);
    document.addEventListener("visibilitychange", () => {
      clearTimeout(timer);
      if (key && !active && check.hidden && !document.hidden) void exchange("status");
    }, events);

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
      const starting = action === "claim" || action === "request";
      if (starting) {
        if (action === "claim") headers["x-rsi-pairing-code"] = input.value;
        showStatus(copy.pairCreating);
        input.value = "";
        form.hidden = loginHeading.hidden = loginForm.hidden = true;
        request.hidden = false;
      }
      check.hidden = true;
      cancel.disabled = action !== "status";
      showError("");
      try {
        const response = await fetch("/api/v2/browser-pairing", {
          method: "POST", credentials: "same-origin", signal: AbortSignal.any([current.signal, AbortSignal.timeout(10000)]), headers,
        });
        if (!response.ok) {
          if (current.signal.aborted) return;
          if (response.status === 429) return finish(copy.pairLimit);
          if (starting && [401, 404, 503].includes(response.status)) {
            return finish(copy.pairUnavailable);
          }
          throw new Error();
        }
        const result = await response.json();
        if (current.signal.aborted) return;
        if (result.status === "completed") {
          location.replace("/");
        } else if (result.status === "pending") {
          if (statusEl.textContent !== copy.pairWaiting) showStatus(copy.pairWaiting);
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
        showStatus(copy.connectPrompt);
        showError(copy.pairLost);
        check.hidden = false;
      } finally {
        if (active === current) {
          active = undefined;
          cancel.disabled = false;
          if (starting && !request.hidden) (check.hidden ? cancel : check).focus();
        }
      }
    }
    form.addEventListener("submit", ev => {
      ev.preventDefault();
      key = Array.from(crypto.getRandomValues(new Uint8Array(32)), byte => byte.toString(16).padStart(2, "0")).join("");
      void exchange(input.value ? "claim" : "request");
    }, events);
    check.addEventListener("click", () => exchange("status"), events);
    cancel.addEventListener("click", () => exchange("cancel"), events);

    function clearReceiptError() {
      receiptInput.removeAttribute("aria-invalid");
      receiptError.textContent = "";
    }

    function retry(message) {
      panel.disabled = false;
      showError("");
      receiptError.textContent = message;
      receiptInput.focus({ preventScroll: true });
      document.getElementById("receipt-entry").scrollIntoView({ block: "nearest" });
    }

    receiptInput.addEventListener("input", clearReceiptError, events);

    loginForm.addEventListener("submit", async ev => {
      ev.preventDefault();
      let credential;
      try {
        credential = parseReceipt(receiptInput.value);
      } catch (err) {
        receiptInput.setAttribute("aria-invalid", "true");
        retry(String(err?.message ?? err));
        return;
      }
      receiptInput.value = "";
      panel.disabled = true;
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
        revealLogin(copy.signIn, String(err?.message ?? err));
      }
    }, events);

    return {
      retry,
      dispose() {
        lifetime.abort();
        clearTimeout(timer);
        active?.abort();
        panel.remove();
      },
    };
  }

  async function reconnect() {
    showError("");
    showStatus(copy.checkingSession);
    try {
      if (location.protocol !== "https:") {
        const res = await fetch("/api/v2/browser-bootstrap", {
          method: "POST",
          credentials: "same-origin",
          headers: { "x-rsi-csrf": "1" },
        });
        if (res.ok) {
          await enterWorkbench(await res.json());
          return;
        }
        if (res.status !== 404) {
          revealLogin(copy.signIn, res.status === 401 ? copy.noCookie : copy.loginFailed(res.status));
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
  }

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
        revealLogin(copy.connectPrompt, copy.launchExpired, Boolean(inlineBootstrap));
      } else {
        revealLogin(copy.signIn, copy.launchFailed(res.status));
      }
    } else if (inlineBootstrap) {
      await enterWorkbench(inlineBootstrap);
    } else if (desktopHello && (await desktopHello)?.reopen) {
      await reconnect();
    } else {
      revealLogin(copy.connectPrompt);
    }
  } catch (error) {
    revealLogin(copy.unableReach, String(error?.message ?? error));
  }
}
