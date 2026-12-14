import { Readable, Writable } from 'node:stream';
import { AgentSideConnection, ndJsonStream, PROTOCOL_VERSION } from '@agentclientprotocol/sdk';

let sessionSeq = 0;
const connection = new AgentSideConnection(peer => ({
  async initialize() {
    return {
      protocolVersion: PROTOCOL_VERSION,
      agentCapabilities: { loadSession: true, sessionCapabilities: { resume: {}, close: {} } },
    };
  },
  async newSession() {
    sessionSeq += 1;
    return { sessionId: 'bench-ext-' + sessionSeq };
  },
  async resumeSession() {
    return {};
  },
  async loadSession() {
    return {};
  },
  async prompt(params) {
    const promptText = params.prompt?.[0]?.text || '';
    const token = promptText.includes('emit-epoch-2')
      ? 'EXT_EPOCH_2_TOKEN_883'
      : 'EXT_EPOCH_1_TOKEN_882';
    await peer.sessionUpdate({
      sessionId: params.sessionId,
      update: {
        sessionUpdate: 'agent_message_chunk',
        content: { type: 'text', text: 'External peer observation payload: ' + token },
      },
    });
    return { stopReason: 'end_turn' };
  },
  async cancel() {},
  async closeSession() {
    return {};
  },
}), ndJsonStream(Writable.toWeb(process.stdout), Readable.toWeb(process.stdin)));
await connection.closed;
