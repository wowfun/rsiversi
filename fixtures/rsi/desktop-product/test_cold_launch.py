from io import BytesIO
import json
import unittest
from unittest.mock import Mock

from cold_launch import durable_turn, handoff_frontend


class FrontendLaunchTests(unittest.TestCase):
    def test_one_launch_frame_keeps_the_managed_process_pipe_alive(self):
        control = BytesIO()
        origin = 'http://127.0.0.1:43375'
        fragment = '#rsi-launch=' + 'b' * 64
        protocol = {'name': 'rsi.desktop.bridge', 'version': 13}
        handoff_frontend(control, origin + '/' + fragment, protocol)
        raw = control.getvalue()
        self.assertEqual(int.from_bytes(raw[:4], 'big'), len(raw) - 4)
        self.assertEqual(json.loads(raw[4:]), {'url': origin + fragment, 'desktop_bridge': protocol})


class DurableTurnTests(unittest.TestCase):
    def test_only_the_claimed_human_turn_at_the_durable_cursor_counts(self):
        def claim(turn, source, message):
            return {'seq': turn * 2 - 1, 'body': {'type': 'input_message_claimed', 'source': {'type': source},
                                      'content': [{'type': 'text', 'text': message}], 'turn_id': turn}}

        def terminal(turn, seq):
            return {'seq': seq, 'type': 'turn_terminal', 'turn_id': turn, 'outcome': {'status': 'completed'}}

        facts = [claim(1, 'human', 'seed'), terminal(1, 2),
                 claim(2, 'agent', 'prompt'), terminal(2, 4), claim(3, 'human', 'prompt')]
        history = {'facts': facts, 'durable_seq': 5}
        script = Mock(return_value=history)
        self.assertIsNone(durable_turn(script, 'epoch', 'session', 'prompt'))
        facts.append(terminal(3, 6))
        self.assertIsNone(durable_turn(script, 'epoch', 'session', 'prompt'))
        history['durable_seq'] = 6
        self.assertEqual(durable_turn(script, 'epoch', 'session', 'prompt'), 6)
        facts[-1]['outcome']['status'] = 'failed'
        with self.assertRaises(AssertionError):
            durable_turn(script, 'epoch', 'session', 'prompt')
