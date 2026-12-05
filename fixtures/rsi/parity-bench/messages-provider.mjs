import assert from 'node:assert/strict';
import { once } from 'node:events';
import { createServer } from 'node:http';
import { fixtureReply } from '../web-product/service.mjs';

export async function messagesProvider(holdPrompt) {
  const requests = [];
  let finishHeld;
  const server = createServer(async (request, response) => {
    if (request.method !== 'POST' || !request.url.endsWith('/messages')) {
      response.writeHead(404).end();
      return;
    }
    try {
      const chunks = [];
      for await (const chunk of request) chunks.push(chunk);
      const body = JSON.parse(Buffer.concat(chunks).toString('utf8'));
      const last = body.messages.at(-1);
      const input = JSON.stringify(last);
      const prompt = holdPrompt && input.includes(holdPrompt) ? holdPrompt : input.match(/Storage corpus turn [0-9]+/)?.[0];
      const titleRequest = Array.isArray(last?.content) && last.content.some(
        part => part.type === 'text' && part.text.startsWith('Generate the session title from this JSON array of human messages:'));
      requests.push(titleRequest ? 'title' : prompt ?? 'auxiliary');
      response.writeHead(200, { 'content-type': 'text/event-stream' });
      const send = event => response.write('event: ' + event.type + '\ndata: ' + JSON.stringify(event) + '\n\n');
      send({ type: 'message_start', message: { id: 'fixture-' + requests.length, type: 'message',
        role: 'assistant', model: body.model, content: [], usage: { input_tokens: 3, output_tokens: 0 } } });
      send({ type: 'content_block_start', index: 0, content_block: { type: 'text', text: '' } });
      const delta = text => send({ type: 'content_block_delta', index: 0, delta: { type: 'text_delta', text } });
      const finish = () => {
        send({ type: 'content_block_stop', index: 0 });
        send({ type: 'message_delta', delta: { stop_reason: 'end_turn', stop_sequence: null }, usage: { output_tokens: 23 } });
        send({ type: 'message_stop' });
        response.end();
      };
      if (!titleRequest && holdPrompt && prompt === holdPrompt) {
        assert(!finishHeld, 'only one workflow reply may be held');
        finishHeld = () => { delta('Fixture released the model stream.'); finish(); finishHeld = undefined; };
        delta('Waiting for fixture release.');
      } else {
        delta(titleRequest && holdPrompt && prompt ? prompt : fixtureReply(prompt ?? 'auxiliary'));
        finish();
      }
    } catch {
      if (!response.headersSent) response.writeHead(400);
      response.end();
    }
  });
  server.listen(0, '127.0.0.1');
  await once(server, 'listening');
  return { requests, origin: 'http://127.0.0.1:' + server.address().port,
    release() { assert(finishHeld, 'workflow reply is not pending'); finishHeld(); },
    async close() {
      const closed = new Promise(resolve => server.close(resolve));
      server.closeAllConnections();
      await closed;
    } };
}
