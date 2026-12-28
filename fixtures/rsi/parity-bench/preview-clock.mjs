import assert from 'node:assert/strict';

// The frame and workbench have different time origins. Match the selected
// payload and compare the click and first visible result in epoch time.
export function installNativePreviewClock() {
  function isPreviewNodeReady(root) {
    const image = root.querySelector('img.preview-image');
    const canvas = root.querySelector('[data-page-index="1"][data-rendered="1"] canvas');
    if (canvas) return canvas.width > 0 && canvas.getBoundingClientRect().width > 0;
    const target =
      root.querySelector('.ooxml-page, [role="gridcell"], article.md-body pre code, pre.code-pre .code-line') ||
      root.querySelector('iframe.html-sandbox-host[aria-busy="false"]');
    if (target) return target.getBoundingClientRect().width > 0;
    return Boolean(image && image.complete && image.naturalWidth > 0 && image.getBoundingClientRect().width > 0);
  }
  if (window === top) {
    let pendingWait = null;
    const settleWait = (name, at) => {
      if (pendingWait && pendingWait.name === name) {
        const { resolve } = pendingWait;
        pendingWait = null;
        resolve(at - window.__previewClick);
      }
    };
    document.addEventListener('click', () => {
      window.__previewClick = performance.timeOrigin + performance.now();
    }, true);
    addEventListener('message', event => {
      if (event.data?.__rsiPreviewFrameAt && typeof event.data.name === 'string' &&
          document.querySelector('.rsi-dock-host:not([hidden]) .rsi-file-viewer > iframe:not([hidden])')?.contentWindow === event.source) {
        window.__previewFrame = { name: event.data.name, at: event.data.__rsiPreviewFrameAt };
        settleWait(event.data.name, event.data.__rsiPreviewFrameAt);
      }
    });
    let inlineRaf = 0;
    let inlineObs = null;
    const checkInline = () => {
      inlineRaf = 0;
      const host = document.querySelector('.rsi-dock-host:not([hidden]) .rsi-file-viewer:not([hidden]) .rsi-inline-preview:not([hidden])');
      const name = host?.dataset?.previewName;
      if (!name || window.__previewInline?.name === name) return;
      if (isPreviewNodeReady(host)) {
        const at = performance.timeOrigin + performance.now();
        window.__previewInline = { name, at };
        settleWait(name, at);
      } else if (!inlineRaf) {
        inlineRaf = requestAnimationFrame(checkInline);
      }
    };
    window.__armNativePreview = (name, isFrame) => {
      if (window.__previewInline?.name === name) window.__previewInline = null;
      if (window.__previewFrame?.name === name) window.__previewFrame = null;
      if (!isFrame && !inlineObs) {
        const target = document.getElementById('rsi-inspector');
        inlineObs = new MutationObserver(checkInline);
        inlineObs.observe(target, {
          subtree: true,
          childList: true,
          attributes: true,
          attributeFilter: ['hidden', 'data-preview-name', 'data-rendered'],
        });
        document.addEventListener('load', checkInline, true);
      }
      window.__nativePreviewSampleMs = new Promise((resolve, reject) => {
        const timer = setTimeout(() => {
          if (pendingWait?.name === name) pendingWait = null;
          reject(new Error(`native preview timed out: ${name}`));
        }, 30_000);
        pendingWait = {
          name,
          resolve(ms) {
            clearTimeout(timer);
            resolve(ms);
          },
        };
      });
    };
    return;
  }
  if (location.pathname !== '/preview-local.html') return;
  // The renderer can accept its first file while the shell is still parsing.
  addEventListener('message', event => {
    if (event.source !== parent || !event.data?.name) return;
    const { name } = event.data;
    let settled = false;
    const check = () => {
      if (settled) return;
      if (isPreviewNodeReady(document)) {
        settled = true;
        const at = performance.timeOrigin + performance.now();
        window.__previewFrame = { name, at };
        parent.postMessage({ __rsiPreviewFrameAt: at, name }, '*');
      } else {
        requestAnimationFrame(check);
      }
    };
    queueMicrotask(check);
  });
}

export async function nativePreviewElapsed(page) {
  const elapsed = await page.evaluate(() => window.__nativePreviewSampleMs);
  assert(elapsed > 0, 'preview must follow the click');
  return elapsed;
}
