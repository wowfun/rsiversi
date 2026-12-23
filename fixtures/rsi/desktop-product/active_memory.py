"""Held local model reply for the paired active-workspace measurement."""

import json
from pathlib import Path
import socket
from threading import Event

from provider_input import current_input


class ActiveWorkspace:
    def __init__(self):
        self.case = json.loads((Path(__file__).resolve().parents[1] / 'active-workspace.json').read_text())
        self.release = Event()
        self.turns = []

    def prepare(self, workspace):
        (workspace / self.case['file']).write_text(self.case['contents'], encoding='utf-8', newline='\n')

    def verify_turns(self):
        if self.turns != [self.case['seed'], self.case['prompt']]:
            raise AssertionError('Expected exactly one seed followed by one held prompt')

    def respond(self, handler, body):
        try:
            handler.connection.setsockopt(socket.IPPROTO_TCP, socket.TCP_NODELAY, 1)
        except OSError:
            pass
        messages = body['messages']
        index = current_input(messages)
        content = messages[index]['content'] if index >= 0 else ''
        prompt = content if isinstance(content, str) else '\n'.join(part.get('text', '') for part in content)
        if prompt in (self.case['seed'], self.case['prompt']):
            self.turns.append(prompt)
        handler.send_response(200)
        handler.send_header('Content-Type', 'text/event-stream')
        handler.end_headers()

        def delta(text):
            frame = {'choices': [{'delta': {'content': text}, 'finish_reason': None}]}
            handler.wfile.write(('data: ' + json.dumps(frame) + '\n\n').encode())
            handler.wfile.flush()

        if prompt == self.case['prompt']:
            delta(self.case['waiting'])
            if not self.release.wait(120):
                raise TimeoutError('Desktop sampler did not release its model reply')
            delta(self.case['released'])
        else:
            # Match the reference provider's rendered seed response.
            delta(f"Reviewed: {prompt}\n\n{self.case['answer']}\n\n<script>window.untrustedExecuted = true</script>")
        handler.wfile.write(b'data: {"choices":[{"delta":{},"finish_reason":"stop"}]}\n\ndata: [DONE]\n\n')
