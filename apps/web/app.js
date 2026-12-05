if (
  (window.top === undefined || window === window.top) &&
  typeof window.__RSI_DESKTOP_INVOKE__ === "function"
) {
  const protocol = { name: "rsi.desktop.bridge", version: 8 };
  const call = operation =>
    window
      .__RSI_DESKTOP_INVOKE__(JSON.stringify({ protocol, operation }))
      .catch(() => {});
  window.addEventListener("rsi-native-close", ev => {
    if (typeof ev.detail === "number") {
      call({ kind: "close", attempt: ev.detail, ready: true });
    }
  });
  call({ kind: "hello" });
}

const fragment = location.hash;
history.replaceState(null, "", location.pathname + location.search);
const ticket = /^#rsi-launch=([0-9a-f]{64})$/.exec(fragment)?.[1];
const workbenchUrl = "/document/";

const statusEl = document.getElementById("status");
const errorEl = document.getElementById("error");
const recoveryEl = document.getElementById("session-recovery");
const continueBtn = document.getElementById("continue-session");
const loginPanel = document.getElementById("login-panel");
const loginForm = document.getElementById("login-form");
const receiptInput = document.getElementById("receipt");
const connectBtn = document.getElementById("connect-button");
const reconnectBtn = document.getElementById("reconnect-button");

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

function enterWorkbench() {
  showError("");
  showStatus("Preparing the workbench…");
  location.replace(workbenchUrl);
}

async function probeDocumentCookie() {
  const res = await fetch("/document/", {
    method: "HEAD",
    credentials: "same-origin",
  });
  return res.ok;
}

async function openConfiguredSession() {
  if (await probeDocumentCookie()) {
    enterWorkbench();
  } else {
    revealLogin("Connect this browser to RSIversi.");
  }
}

function parseReceipt(raw) {
  const trimmed = raw.trim();
  if (!trimmed) {
    throw new Error("Paste the JSON receipt from `rsi run devices -- register browser`.");
  }
  if (trimmed.startsWith("{")) {
    let parsed;
    try {
      parsed = JSON.parse(trimmed);
    } catch {
      throw new Error("Device receipt JSON is malformed.");
    }
    const token = typeof parsed?.token === "string" ? parsed.token.trim() : "";
    if (token.length !== 64) {
      throw new Error("Device receipt does not contain a valid 64-character token.");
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
  throw new Error("Expected a JSON device receipt or 64-character browser token.");
}

function revealLogin(promptText, alertText = "") {
  showStatus(promptText);
  showError(alertText);
  if (loginPanel) loginPanel.hidden = false;
  receiptInput?.focus();
}

continueBtn?.addEventListener("click", () => {
  enterWorkbench();
});

reconnectBtn?.addEventListener("click", async () => {
  showError("");
  showStatus("Checking saved browser session…");
  try {
    if (await probeDocumentCookie()) {
      enterWorkbench();
      return;
    }
    revealLogin(
      "Sign in to continue.",
      "No active browser session cookie was found for this origin.",
    );
  } catch (err) {
    revealLogin("Sign in to continue.", String(err?.message ?? err));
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
  showStatus("Authenticating browser device…");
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
          ? "Device token was rejected or a conflicting session cookie is present."
          : `Device login failed (${res.status}).`,
      );
    }
    enterWorkbench();
  } catch (err) {
    if (connectBtn) connectBtn.disabled = false;
    revealLogin("Sign in to continue.", String(err?.message ?? err));
  }
});

try {
  if (location.protocol === "https:") {
    if (ticket) {
      revealLogin("Sign in to continue.", "Use a device receipt to connect to this HTTPS listener.");
    } else {
      await openConfiguredSession();
    }
  } else if (ticket) {
    const res = await fetch("/api/v2/browser-bootstrap", {
      method: "POST",
      credentials: "same-origin",
      headers: {
        "x-rsi-csrf": "1",
        "x-rsi-launch-ticket": ticket,
      },
    });
    if (res.ok) {
      enterWorkbench();
    } else if (res.status === 401) {
      const existing = await fetch("/api/v2/browser-bootstrap", {
        method: "POST",
        credentials: "same-origin",
        headers: { "x-rsi-csrf": "1" },
      }).catch(() => null);
      if (existing?.ok && recoveryEl) {
        recoveryEl.hidden = false;
      }
      revealLogin(
        "Local launch link unavailable.",
        "This one-use launch link has expired or was already used. Run `rsi web` to open a fresh launch link.",
      );
    } else {
      revealLogin(
        "Sign in to continue.",
        `Local launch bootstrap failed (${res.status}). Run \`rsi web\` for a fresh launch link or sign in with a device receipt.`,
      );
    }
  } else {
    const bootstrap = await fetch("/api/v2/browser-bootstrap", {
      method: "POST",
      credentials: "same-origin",
      headers: { "x-rsi-csrf": "1" },
    });
    if (bootstrap.ok) {
      enterWorkbench();
    } else if (bootstrap.status === 404) {
      await openConfiguredSession();
    } else if (bootstrap.status === 401) {
      revealLogin(
        "No active local launch session.",
        "Run `rsi web` to open a fresh authenticated launch link, or connect with a device receipt below.",
      );
    } else {
      revealLogin(
        "Connect this browser to RSIversi.",
        `Browser bootstrap returned HTTP ${bootstrap.status}.`,
      );
    }
  }
} catch (error) {
  revealLogin("Unable to reach RSIversi.", String(error?.message ?? error));
}
