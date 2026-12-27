import assert from 'node:assert/strict';
import { spawn } from 'node:child_process';
import { once } from 'node:events';
import { createInterface } from 'node:readline';
import { fileURLToPath } from 'node:url';

export async function startWorkflowFloor({locale = 'en', theme = 'light'} = {}) {
  const host = fileURLToPath(new URL('./workflow-floor-host.mjs', import.meta.url));
  const child = spawn(process.execPath, [host, locale, theme], {stdio:['pipe','pipe','inherit'], windowsHide:true});
  const exited = once(child, 'exit');
  const lines = createInterface({input:child.stdout});
  const {value:ticket} = await lines[Symbol.asyncIterator]().next();
  assert(ticket, 'Blank workflow child exited before launch handoff');
  return {
    ticket,
    release: () => { child.stdin.write('release\n'); },
    close: async () => { child.stdin.end(); await exited; },
  };
}

async function holdPreview(page, corpus) {
  const get = id => page.locator('#' + id);
  await get('open').click();
  await page.getByText(corpus.answer, {exact:true}).waitFor();
  await get('search').click();
  await get('query').fill(corpus.seed);
  await get('result').click();
  await page.locator('#open[aria-selected=true]').waitFor();
  await page.getByText(corpus.answer, {exact:true}).waitFor();
  await get('prompt').fill(corpus.prompt);
  assert.equal(await get('prompt').inputValue(), corpus.prompt);
  await get('send').click();
  await page.getByText(corpus.waiting, {exact:true}).waitFor();
  await get('stop').waitFor();
  await get('inspect').click();
  await get('guide').click();
  await get('file').click();
  assert.equal(await get('preview').textContent(), corpus.contents);
  assert(await get('stop').isVisible(), 'Reply ended before preview');
}

async function settle(page, corpus, release) {
  await release();
  await page.getByText(corpus.released).waitFor();
  await page.locator('#stop').waitFor({state:'hidden'});
}

export async function measureMemoryFloor(page, corpus, release, sample) {
  await page.locator('#open').waitFor();
  if (corpus) await holdPreview(page, corpus);
  const result = await sample();
  if (corpus) {
    assert(await page.locator('#stop').isVisible(), 'Blank reply ended during sampling');
    await settle(page, corpus, release);
  }
  return result;
}

export async function measureWorkflowFloor(page, corpus, release, elapsed) {
  await holdPreview(page, corpus);
  await settle(page, corpus, release);
  const driver_settled = elapsed();
  assert(await page.evaluate(async () => (await (await fetch('/durable', {method:'POST'})).json()).ok));
  return {driver_settled, driver:elapsed()};
}
