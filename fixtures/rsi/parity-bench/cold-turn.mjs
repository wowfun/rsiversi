import assert from 'node:assert/strict';
import { liveTurnTerminal } from '../web-product/evidence.mjs';
import { waitUntil } from '../web-product/service.mjs';
import { readSessionHistory } from '../web-product/workbench-browser.mjs';

export async function acknowledgeDurableTurn(page,native,session,prompt) {
  if (native) {
    let sequence;
    const expires = Date.now() + 30_000;
    while (true) {
      const history = await readSessionHistory(page, session);
      const facts = history.facts.map(fact => ({...(fact.body ?? fact), seq:fact.seq}));
      const terminal = liveTurnTerminal(facts, prompt, 0);
      if (terminal) {
        assert.equal(terminal.outcome.status, 'completed');
        assert(terminal.seq <= history.durable_seq);
        sequence = terminal.seq;
        break;
      }
      if (Date.now() >= expires) throw new Error('durable terminal for the submitted turn timeout');
      await new Promise(resolve => setTimeout(resolve, 4));
    }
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
