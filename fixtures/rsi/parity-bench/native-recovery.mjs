import assert from 'node:assert/strict';
import {mkdir} from 'node:fs/promises';
import {basename, dirname, join} from 'node:path';
import {finishFixture} from '../web-product/cleanup.mjs';
import {startService} from '../web-product/service.mjs';
import {connectWithLocalLaunch, fixtureDefaultWorkspace, protocols, registerWorkspace, rsiApi}
  from '../web-product/workbench-browser.mjs';

async function loginStatus(page, device) {
  return page.evaluate(async ({id, token}) => {
    const response = await fetch('/api/v2/login', {
      method: 'POST', credentials: 'omit',
      headers: {'x-rsi-csrf':'1', 'x-rsi-expected-device':id, authorization:'Bearer ' + token},
    });
    return response.status;
  }, device);
}

// The native-only crashes must not add a workspace or Device to either measured home.
export async function verifyRecovery(browser, binary, assets, report, inventory) {
  await mkdir(report, {recursive:true});
  const files = {};
  const service = await startService({
    binary, assets, report, localWeb:true, foregroundHost:true,
    configure({workspace}) { files.inputs = inventory(dirname(workspace)); },
  });
  const sample = name => { files[name] = inventory(dirname(service.home)); };
  let page, failure, finished = false;
  try {
    page = await browser.newPage({locale:'en', viewport:{width:1440,height:900}});
    await connectWithLocalLaunch(page, service.launchUrl);
    const initial = await fixtureDefaultWorkspace(page, service.home);
    sample('ready');

    const peer = service.register('retired recovery peer', {configuration:false});
    const login = [await loginStatus(page, peer)];
    assert.equal(login[0], 200);
    service.run(['run','devices','revoke',peer.id]);
    const deleted = await rsiApi(page, protocols.workspace, 'workspace', 'delete', 7, 'mutation', {id:initial.id});
    assert.equal(deleted.status, 200);
    assert.equal(deleted.body, true);
    sample('removed');

    async function crash(phase) {
      await page.goto('about:blank');
      await service.restart(() => sample(phase), {crashHost:true});
      await connectWithLocalLaunch(page, service.launchUrl);
      login.push(await loginStatus(page, peer));
      assert.equal(login.at(-1), 401);
    }
    await crash('after_removal_kill');
    const recent = await rsiApi(page, protocols.session, 'session', 'recent', 11, 'read', {after:null,limit:1});
    assert.equal(recent.status, 200);
    assert.equal(recent.body.sessions.length, 0);
    const again = await rsiApi(page, protocols.workspaceDefault, 'workspace-default', 'initialize', 4, 'mutation', {});
    assert.equal(again.status, 200);
    assert.equal(again.body, null);
    const list = await rsiApi(page, protocols.workspace, 'workspace', 'list', 7, 'read', {after:null,limit:1});
    assert.equal(list.status, 200);
    assert.equal(list.body.records.length, 0);
    sample('empty_restart');

    // One workspace reuses its existing blank conversation.
    const other = join(service.home, 'other');
    await mkdir(other);
    const workspaces = [];
    for (const path of [service.workspace, other]) workspaces.push(await registerWorkspace(page, path));
    sample('prepared');
    const created = [];
    for (const workspace of workspaces) {
      const fresh = 'recovery-blank-' + (created.length + 1);
      const result = await rsiApi(page, protocols.session, 'session', 'workspace-conversation', 1, 'mutation',
        {workspace_id:workspace.id, fresh, agent_preset_id:null});
      assert.equal(result.status, 200);
      assert.equal(result.body.session_id, fresh);
      created.push(fresh);
      sample('blank_' + created.length);
    }
    await crash('after_blanks_kill');
    const reopened = [];
    for (const index of [1, 0]) {
      const workspace = workspaces[index];
      const id = created[index];
      const group = page.getByRole('group', {name:basename(workspace.coordinates.path), exact:true});
      const toggle = group.locator('[data-action="toggle-workspace"]');
      if (await toggle.getAttribute('aria-expanded') === 'false') await toggle.press('Enter');
      const row = group.locator('.rsi-session-item[data-session-id="' + id + '"]');
      if (await row.count()) await row.click();
      else {
        await toggle.hover();
        await group.locator('[data-action="new-workspace-session"]').click();
      }
      await row.and(page.locator('[aria-current="page"]')).waitFor();
      const history = await rsiApi(page, protocols.session, 'session', 'conversation-history', 16, 'read',
        {target:id, input:{before:null, limit:1, include_inherited:false}});
      assert.equal(history.status, 200);
      assert.equal(history.body.target, id);
      assert.equal(history.body.body.entries.length, 0);
      reopened.push(id);
    }
    sample('selected');
    assert.equal(service.provider.requests.length, 0);
    finished = true;
    return {files, created, reopened, login, remaining_workspaces:list.body.records.length,
      remaining_sessions:recent.body.sessions.length, model_requests:service.provider.requests.length};
  } catch (error) {
    failure = error;
    throw error;
  } finally {
    await finishFixture(failure, () => page?.close(), () => service.close(() => { if (finished) sample('stopped'); }));
  }
}
