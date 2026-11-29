if (window.__TAURI_INTERNALS__?.invoke) {
  const protocol = { name: "rsi.desktop.bridge", version: 5 };
  const call = operation =>
    window.__TAURI_INTERNALS__
      .invoke("rsi_bridge", { payload: JSON.stringify({ protocol, operation }) })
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
const status = document.querySelector("[role=status]");

try {
  const headers = { "x-rsi-csrf": "1" };
  if (ticket) headers["x-rsi-launch-ticket"] = ticket;
  const response = await fetch("/api/v2/browser-bootstrap", {
    method: "POST",
    credentials: "same-origin",
    headers,
  });
  if (!response.ok) {
    throw new Error(`Browser authentication failed (${response.status})`);
  }
  if (status) status.textContent = "Preparing the workbench…";
  const original = new URLSearchParams(location.search).get("brand") === "original";
  location.replace(`/document/${original ? "?brand=original" : ""}`);
} catch (error) {
  if (status) {
    status.setAttribute("role", "alert");
    status.textContent = String(error?.message ?? error);
  }
}
