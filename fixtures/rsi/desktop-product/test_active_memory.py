import io
import unittest
from unittest.mock import Mock

from active_memory import ActiveWorkspace


class ActiveMemoryTests(unittest.TestCase):
    def test_turn_evidence_ignores_auxiliary_work_and_rejects_an_extra_send(self):
        fixture = ActiveWorkspace()
        fixture.release.set()
        handler = Mock(wfile=io.BytesIO())

        def respond(prompt):
            fixture.respond(handler, {'messages': [{'role': 'user', 'content': prompt}]})

        respond('fixture title')
        respond(fixture.case['seed'])
        with self.assertRaises(AssertionError):
            fixture.verify_turns()
        respond([{'type': 'text', 'text': fixture.case['prompt']}])
        fixture.verify_turns()
        respond(fixture.case['prompt'])
        with self.assertRaises(AssertionError):
            fixture.verify_turns()
