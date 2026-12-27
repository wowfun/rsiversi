import assert from 'node:assert/strict';
import { join } from 'node:path';
import { waitUntil } from '../web-product/service.mjs';
import { isSessionSettled, protocols, rsiApi, waitForWorkbench } from '../web-product/workbench-browser.mjs';
import { referenceHistory } from './conversation-open.mjs';

const prompt = 'Check the saved project summary';

export async function referenceSchedule(page, operation, request) {
  return referenceCall(page, 'schedule/' + operation, {request});
}

export async function referenceCall(page, method, args) {
  return page.evaluate(async ({method, args}) => {
    const response = await fetch('api/' + method, {
      method: 'POST', headers: {'content-type':'application/json'},
      body: JSON.stringify({type:'client-request', rpcId:crypto.randomUUID(), method,
        payload:{args}}),
    });
    const {result} = await response.json();
    if (!result?.ok) throw Error(method + ' failed with ' + (result?.error?.code ?? response.status));
    return result.value;
  }, {method, args});
}

export async function referenceReminder(page, source) {
  const {id} = await referenceSchedule(page, 'create', {
    title:prompt, prompt, timing:{kind:'every',every_seconds:86400}, target:{kind:'new'},
  });
  assert(id);
  const result = await referenceSchedule(page, 'run', {id});
  assert.equal(result.id, id);
  assert(!result.code, result.code);
  const read = () => referenceSchedule(page, 'history', {id,limit:20});
  const {records} = await read();
  assert.equal(records.length, 1);
  const [{targetSessionId, messageId}] = records;
  assert(targetSessionId && targetSessionId !== source && messageId);
  await waitUntil(async () => (await referenceHistory(page, targetSessionId)).entries.some(
    entry => entry.role === 'assistant' && entry.text), 'reference scheduled reply');
  await page.reload();
  await page.locator('[data-composer-input]').first().waitFor();
  assert.deepEqual((await read()).records, records);
  return {target:targetSessionId, message:messageId, deliveries:records.length, history_reopened:true};
}

export async function nativeReminder(page, source, screenshots) {
  const action = name => page.locator('[data-action="' + name + '"]:visible').first();
  await action('open-schedules').click();
  await action('reminder-options').click();
  await action('manual-reminder').click();
  const editor = page.locator('aside .rsi-schedule-editor');
  await editor.locator('[name=title]').fill(prompt);
  await editor.locator('[name=task]').fill(prompt);
  await editor.locator('[name=delivery]').selectOption('new');
  await editor.locator('[name=frequency]').selectOption('interval');
  await editor.locator('[name=minutes]').fill('1440');
  await action('save-reminder').click();
  const row = page.locator('[data-action=select-reminder]').filter({hasText:prompt});
  await row.click();
  const id = await row.evaluate(el => el.closest("li").dataset.taskId);
  assert(id);
  await action("reminder-actions").click();
  await action("run-reminder").click();
  await page.locator("#rsi-task-records-tab").click();
  await action("open-delivery").waitFor();
  const read = async () => {
    const reply = await rsiApi(page, protocols.schedule, 'schedule', 'history', 1, 'read', {id});
    assert.equal(reply.status, 200);
    return reply.body;
  };
  const {records:deliveries,prompt:saved} = await read();
  assert.equal(deliveries.length,1);
  assert.equal(saved,prompt);
  const [{delivery:{target_session_id:target,message_id:message}}] = deliveries;
  assert(target && target !== source && message);
  await waitUntil(() => isSessionSettled(page, target), 'native scheduled reply');
  await page.reload();
  await waitForWorkbench(page);
  if (!await row.isVisible()) await action('open-schedules').click();
  await row.click();
  await page.locator('#rsi-task-records-tab').click();
  await action('open-delivery').waitFor();
  assert.deepEqual((await read()).records, deliveries);
  if (screenshots) await page.screenshot({path:join(screenshots,'saved-schedule.png')});
  await action('open-delivery').click();
  await page.locator('.rsi-entry-assistant').last().waitFor();
  await page.locator('[data-session-id="' + source + '"]').click();
  return {target, message, deliveries:deliveries.length, history_reopened:true};
}
