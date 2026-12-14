import assert from 'node:assert/strict';
import { liveTurnTerminal } from '../web-product/evidence.mjs';
import { waitUntil } from '../web-product/service.mjs';
import { readSessionHistory } from '../web-product/workbench-browser.mjs';

export async function acknowledgeDurableTurn(page,native,session,prompt) {
  if (native) {
    let sequence;
    await waitUntil(async () => {
      const history = await readSessionHistory(page, session);
      const facts = history.facts.map(fact => ({...(fact.body ?? fact), seq:fact.seq}));
      const terminal = liveTurnTerminal(facts, prompt, 0);
      if (!terminal) return false;
      assert.equal(terminal.outcome.status, 'completed');
      assert(terminal.seq <= history.durable_seq);
      sequence = terminal.seq;
      return true;
    }, 'durable terminal for the submitted turn');
    return {source:'session/history', terminal_seq:sequence};
  }
  assert(session.startsWith('session:'));
  const acknowledgement = await page.evaluate(async id => {
    const url = new URL('api/session.export', document.baseURI);
    url.searchParams.set('sessionId', id);
    url.searchParams.set('includeDescendants', 'false');
    const response = await fetch(url, {method:'HEAD'});
    return {status:response.status, type:response.headers.get('content-type')};
  }, session.slice('session:'.length));
  assert.equal(acknowledgement.status, 200);
  assert.equal(acknowledgement.type, 'application/zip');
  return {source:'session.export', ...acknowledgement};
}
