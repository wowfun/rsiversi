import { startService } from '../web-product/service.mjs';
import { connectWithLocalLaunch, fixtureDefaultWorkspace } from '../web-product/workbench-browser.mjs';
import { navigateShell, sendReferenceSeed } from './idle-workbench.mjs';
import { messagesProvider } from './messages-provider.mjs';
import { configureReferenceWorkspace, launchShell } from './shell-process.mjs';

export async function seedWorkbench(page, cleanup, {
  product, home, reference, binary, assets, report, seed, enableSidebarBrowser = false,
}) {
  const native = product === 'native';
  if (native) {
    const service = await startService({
      binary, assets, report, localWeb: true, defaultWorkspace: true, scriptedTurn: { seed },
    });
    cleanup.push(() => service.close());
    await connectWithLocalLaunch(page, service.launchUrl);
    await fixtureDefaultWorkspace(page, service.home);
    await page.locator('[data-composer-input]').fill(seed);
    await page.locator('[data-action="send-prompt"]').click();
  } else {
    await configureReferenceWorkspace(home, { disableTitleLlm: true, enableSidebarBrowser });
    const provider = await messagesProvider(undefined, { seed });
    cleanup.push(() => provider.close());
    const shell = launchShell({
      product, home, reference,
      environment: { DEEPSEEK_API_KEY: 'isolated-fixture-secret', DEEPSEEK_BASE_URL: provider.origin },
    });
    cleanup.push(() => shell.close());
    await navigateShell(page, await shell.ticket);
    const consent = page.getByRole('button', { name: 'Continue', exact: true });
    await page.addLocatorHandler(consent, button => button.click(), { times: 1 });
    const editor = page.locator('[data-composer-input][contenteditable="true"]');
    const send = page.getByRole('button', { name: 'Send message', exact: true });
    await sendReferenceSeed(editor, send, seed);
  }

  await page.getByText('Reviewed: ' + seed, { exact: true }).last().waitFor();
  const stop = native ? page.locator('[data-action="stop-turn"]')
    : page.getByRole('button', { name: 'Stop generating', exact: true });
  await stop.waitFor({ state: 'hidden' });
}
