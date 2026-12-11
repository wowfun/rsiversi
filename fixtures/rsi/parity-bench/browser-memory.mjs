// These CDP reads run only in memory workloads, outside product timing.
export const workbenchPageOptions = {
  locale: 'en', viewport: {width: 1440, height: 900}, reducedMotion: 'reduce', ignoreHTTPSErrors: true,
};

export async function pageHeapBytes(page) {
  const probe = await page.context().newCDPSession(page);
  try { return (await probe.send('Runtime.getHeapUsage')).usedSize; }
  finally { await probe.detach(); }
}

export async function browserPid(browser) {
  const probe = await browser.newBrowserCDPSession();
  try {
    const {processInfo} = await probe.send('SystemInfo.getProcessInfo');
    const root = processInfo.find(item => item.type === 'browser')?.id;
    if (!Number.isSafeInteger(root) || root <= 0) throw Error('Resident browser PID missing');
    return root;
  } finally { await probe.detach(); }
}
