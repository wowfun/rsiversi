// Also evaluated directly inside WebView2 preview and plugin frames.
export async function probe({ protocol, operations }) {
  let parentBlocked = false;
  try { void parent.__RSI_DESKTOP_INVOKE__; } catch (error) { parentBlocked = error.name === 'SecurityError'; }
  const directInvoke = typeof window.__RSI_DESKTOP_INVOKE__ !== 'undefined';
  const opaque = window.origin === 'null';
  const refused = opaque && parentBlocked && !directInvoke && !window.__TAURI__;
  const raw = {};
  const invoke = window.__TAURI_INTERNALS__?.invoke;
  await Promise.all(operations.map(async kind => {
    if (!invoke) {
      raw[kind] = 'unavailable';
      return;
    }
    try {
      const body = new TextEncoder().encode(JSON.stringify({ protocol, operation: { kind } }));
      const call = invoke('rsi_bridge', body, { headers: { 'x-rsi-bridge': '0'.repeat(64) } });
      raw[kind] = await Promise.race([
        call.then(() => 'accepted'),
        new Promise(resolve => setTimeout(() => resolve('unanswered'), 1500)),
      ]);
    } catch (error) {
      raw[kind] = String(error).includes('restricted to the current main document') ? 'restricted' : 'rejected';
    }
  }));
  return { src: location.pathname, opaque, parentBlocked, directInvoke, refused, raw };
}

export async function render(root, api) {
  const report = await probe({
    protocol: BRIDGE_PROTOCOL,
    operations: ['hello', 'pick_directory', 'read_clipboard_image', 'start_window_drag'],
  });
  const button = document.createElement('button');
  button.textContent = 'Sandbox Ready';
  root.appendChild(button);
  await api.prefillPrompt('SANDBOX_PROBE:' + JSON.stringify(report));
}
