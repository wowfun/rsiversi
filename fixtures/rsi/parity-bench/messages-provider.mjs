import {fixtureCalls, verifySettled} from '../web-product/fixture-tools.mjs';
import assert from 'node:assert/strict';
import { once } from 'node:events';
import { createServer } from 'node:http';
import { fixtureReply, fixtureUsage, reviewedToolReply } from '../web-product/service.mjs';

// The current turn may end with injected context, even after a tool result.
// A summary instead quotes old prompts as data and never offers tools.
export function scaleSeed({ messages, tools }) {
  for (let i = messages.length - 1; i >= 0; --i) {
    const message = messages[i];
    if (message.role === 'assistant' && !message.tool_calls?.length) break;
    if (message.role !== 'user') continue;
    const parts = typeof message.content === 'string' ? [message] : message.content;
    for (const part of parts) {
      const text = part.text ?? part.content;
      if (text?.startsWith('STREAM_100K_ROUND_')) return text;
      if (tools?.length && (text?.startsWith('FOLD_SEED_TURN_') || text?.startsWith('History Session ')
        || text === 'REVOKED_SCOPE_SEED')) return text;
    }
  }
  return '';
}

export function presentFile(file) {
  return {name:'present', input:{files:[{path:file, description:'Handoff notes'}]}};
}

export async function messagesProvider(holdPrompt, scriptedTurn) {
  const inputTokens = scriptedTurn ? fixtureUsage.prompt_tokens : 3;
  const outputTokens = scriptedTurn ? fixtureUsage.completion_tokens : 23;
  const requests = [];
  let finishHeld, pending;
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
      const seed = scriptedTurn?.seed;
      // The current Step may end with a separate context injection. Never match a seed
      // quoted by a prior answer, a summary, or a title request without Tools.
      const current = seed && body.tools?.length
        ? body.messages.slice(body.messages.findLastIndex(message => message.role === 'assistant') + 1)
        : [last];
      const input = JSON.stringify(current);
      const matchedChild = scriptedTurn?.children?.find(item => input.includes(item.prompt));
      const prompt = matchedChild ? matchedChild.prompt
        : seed && input.includes(seed) ? seed
        : holdPrompt && input.includes(holdPrompt) ? holdPrompt
        : input.match(/Storage corpus turn [0-9]+/)?.[0];
      const titleRequest = Array.isArray(last?.content) && last.content.some(
        part => part.type === 'text' && part.text.startsWith('Generate the session title from this JSON array of human messages:'));
      const results = current.flatMap(message => Array.isArray(message.content)
        ? message.content.filter(part => part.type === 'tool_result' && part.tool_use_id.startsWith('fixture-tool-')) : []);
      const completed = results.length > 0;
      if (completed) verifySettled(pending, results);
      const toolSpec = !titleRequest && !completed && prompt === seed ? scriptedTurn?.tool : null;
      const toolCalls = toolSpec ? fixtureCalls(body.tools, toolSpec, 'fixture-tool-' + requests.length, true) : [];
      if (toolSpec) {
        pending = toolCalls;
        scriptedTurn.onToolCall?.(pending);
      }
      requests.push(titleRequest ? 'title' : completed ? 'tool-result' : prompt ?? 'auxiliary');
      response.writeHead(200, { 'content-type': 'text/event-stream' });
      const send = event => response.write('event: ' + event.type + '\ndata: ' + JSON.stringify(event) + '\n\n');
      send({ type: 'message_start', message: { id: 'fixture-' + requests.length, type: 'message',
        role: 'assistant', model: body.model, content: [], usage: { input_tokens: inputTokens, output_tokens: 0, cache_read_input_tokens: fixtureUsage.prompt_tokens_details.cached_tokens } } });
      if (toolCalls.length > 0) {
        for (let idx = 0; idx < toolCalls.length; idx++) {
          const item = toolCalls[idx];
          send({ type: 'content_block_start', index: idx, content_block: {type:'tool_use', id:item.id, name:item.name, input:{}} });
          send({ type: 'content_block_delta', index: idx, delta: {type:'input_json_delta', partial_json:JSON.stringify(item.input)} });
          send({ type: 'content_block_stop', index: idx });
        }
        send({ type: 'message_delta', delta: { stop_reason: 'tool_use', stop_sequence: null }, usage: { output_tokens: outputTokens } });
        send({ type: 'message_stop' });
        response.end();
        return;
      }
      send({ type: 'content_block_start', index: 0, content_block: {type:'text', text:''} });
      const delta = text => send({ type: 'content_block_delta', index: 0, delta: { type: 'text_delta', text } });
      const finish = () => {
        send({ type: 'content_block_stop', index: 0 });
        send({ type: 'message_delta', delta: { stop_reason: 'end_turn', stop_sequence: null }, usage: { output_tokens: outputTokens } });
        send({ type: 'message_stop' });
        response.end();
      };
      if (completed) {
        scriptedTurn.onToolResult?.();
        delta(reviewedToolReply);
        finish();
      } else if (!titleRequest && matchedChild) {
        delta(await matchedChild.answer);
        finish();
      } else if (!titleRequest && holdPrompt && prompt === holdPrompt) {
        assert(!finishHeld, 'only one workflow reply may be held');
        finishHeld = () => { delta('Fixture released the model stream.'); finish(); finishHeld = undefined; };
        delta('Waiting for fixture release.');
      } else {
        delta(titleRequest && holdPrompt && prompt ? prompt : fixtureReply(prompt ?? 'auxiliary'));
        finish();
      }
    } catch (error) {
      if (error instanceof assert.AssertionError) console.error(error.message.slice(0, 200));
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
