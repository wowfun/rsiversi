"""Deterministic providers keep prompts and Tool rounds distinct from runtime context."""
import io
import os
import json
from pathlib import Path
import tempfile
import tomllib
from types import SimpleNamespace
import unittest
from unittest.mock import Mock

from attention import COMMAND, check as check_attention, provider_reply as attention
from external import provider_reply as external
from plan_review import FEEDBACK, PROMPT, provider_reply as plan_review
from provider_input import LIVE_MARKER, configure_provider, current_input, live_prompt, live_receipt
from tasks import COMMAND as JOB_COMMAND, FILE, SHELL, TOOL, ProviderControl
from typed_results import provider_reply as typed_results
from ptc import provider_reply as ptc
from workspace_review import reply as workspace_review


class ProviderInputTest(unittest.TestCase):
    def test_live_deployment_uses_the_requested_model_and_reserve_without_a_mock(self):
        args = SimpleNamespace(live_model='fixture.live', attention=False)
        limits = dict(context_window_tokens=32000, default_output_reserve_tokens=4096, max_output_reserve_tokens=8192)
        with tempfile.TemporaryDirectory() as directory:
            config = Path(directory)
            profile, mock = configure_provider(config, args, limits, None)
            self.assertIsNone(mock)
            step, = tomllib.loads(profile.read_text(encoding='utf-8'))['steps']
            self.assertEqual(step['plugin'], 'rsi.ai.provider.deepseek')
            self.assertEqual(step['config']['protocol'], 'chat-completions')
            self.assertEqual(step['config']['language_models'], {args.live_model: limits})
            settings = json.loads((config / 'settings.json').read_text(encoding='utf-8'))['rsi.agent']
            self.assertEqual(settings['default_model'], {'deployment': step['config']['deployment'], 'model': args.live_model})
            self.assertEqual(settings['output_budgets'], [{'model': settings['default_model'], 'max_output_tokens': 4096}])

    def test_scripted_scenarios_do_not_call_the_provider_for_auxiliary_titles(self):
        with tempfile.TemporaryDirectory() as directory:
            config = Path(directory)
            _, server = configure_provider(config, SimpleNamespace(live_model=None, attention=False), None, None)
            self.addCleanup(server.server_close)
            self.addCleanup(server.shutdown)
            settings = json.loads((config / 'settings.json').read_text(encoding='utf-8'))
            self.assertEqual(settings['rsi.auxiliary-models'], {'generate_titles': False})

    def test_live_marker_requires_exact_tool_output_and_no_fixture_requests(self):
        for cards in (False, True):
            prompt = live_prompt(cards)
            self.assertIn('milestone.txt', prompt)
            self.assertIn(LIVE_MARKER, prompt)
        with tempfile.TemporaryDirectory() as root:
            workspace = Path(root)
            target = workspace / 'milestone.txt'
            for data in (b'rsi-live-ok', b'rsi-live-ok\r\n', b'rsi-live-ok\nmore'):
                target.write_bytes(data)
                with self.assertRaises(AssertionError):
                    live_receipt(workspace, 'test', [], None)
            target.write_bytes(b'rsi-live-ok\n')
            with self.assertRaises(AssertionError):
                live_receipt(workspace, 'test', [{}], None)
            with self.assertRaises(AssertionError):
                live_receipt(workspace, 'test', [], object())
            self.assertEqual(live_receipt(workspace, 'test', [], None)['file_bytes'], 12)

    def messages(self, prompt):
        return [{'role': 'user', 'content': 'earlier completed input'},
                {'role': 'assistant', 'content': 'earlier answer'},
                {'role': 'user', 'content': [{'type': 'text', 'text': prompt}]},
                {'role': 'user', 'content': 'Current time'},
                {'role': 'user', 'content': 'Current runtime context. Working directory: /fixture'}]

    def test_attention_admits_only_exact_approved_command_and_both_replies(self):
        tool = 'pwsh' if os.name == 'nt' else 'bash'
        messages = self.messages('desktop attention approval')
        proposal = attention({'messages': messages}, {})['tool_calls'][0]
        self.assertEqual(proposal['function']['name'], tool)
        self.assertEqual(json.loads(proposal['function']['arguments']), {'command': COMMAND})
        receipts = [{'call': 'ask_user'}, {'returned': True}, {'call': tool}, {'returned': True}]
        with tempfile.TemporaryDirectory() as directory:
            check_attention(Path(directory), receipts)
            for invalid in [receipts[:-1], [*receipts, {}], [*receipts[:3], {'returned': False}]]:
                with self.assertRaises(AssertionError):
                    check_attention(Path(directory), invalid)

    def test_actual_routes_keep_current_input_and_do_not_repeat_tools(self):
        for route, prompt, expected in [
            (lambda body: attention(body, {}), 'desktop attention question', 'ask_user'),
            (lambda body: attention(body, {}), 'desktop attention approval', 'pwsh' if os.name == 'nt' else 'bash'),
            (external, 'start an external delegation', 'external_agent'),
            (ptc, 'PTC_DESKTOP', 'run_code'),
            (workspace_review, 'REVIEW_PATCH', 'apply_patch'),
        ]:
            with self.subTest(tool=expected):
                messages = self.messages(prompt)
                reply = route({'messages': messages})
                self.assertEqual(reply['tool_calls'][0]['function']['name'], expected)
                messages += [{'role': 'assistant', 'tool_calls': reply['tool_calls']},
                             {'role': 'tool', 'tool_call_id': 'review', 'content': '{}'},
                             {'role': 'user', 'content': 'Updated runtime context'}]
                self.assertIsNone(route({'messages': messages}))

    def test_catalog_receipt_requires_the_original_call(self):
        messages = self.messages('desktop typed profile catalog')
        receipt = {}
        body = {'messages': messages}
        reply = typed_results(body, receipt)
        self.assertEqual(receipt, {'call': 'host_profile'})
        call = reply['tool_calls'][0]
        self.assertEqual(call['function']['name'], 'host_profile')
        messages += [{'role': 'assistant', 'tool_calls': [call]},
                     {'role': 'tool', 'tool_call_id': 'other', 'content': '{}'}]
        self.assertIsNone(typed_results(body, receipt))
        self.assertFalse(receipt['catalog_returned'])
        messages[-1]['tool_call_id'] = call['id']
        self.assertIsNone(typed_results(body, receipt))
        self.assertTrue(receipt['catalog_returned'])

    def test_review_uses_the_saved_plan_and_records_only_observed_outcomes(self):
        messages = self.messages(PROMPT)
        body = {'messages': messages}
        self.assertEqual(plan_review(body, {})['tool_calls'][0]['function']['name'], 'plan_write')
        saved = {'plan_ref': {'effect_id': 'saved'}}
        messages.append({'role': 'tool', 'tool_call_id': 'save', 'content': json.dumps(saved)})
        call = plan_review(body, {})['tool_calls'][0]['function']
        self.assertEqual(call['name'], 'request_plan_execution')
        self.assertEqual(json.loads(call['arguments']), saved)
        messages.append({'role': 'tool', 'tool_call_id': 'review', 'content': json.dumps({
            **saved, 'decision': 'approve_execute', 'feedback': FEEDBACK,
        })})
        messages.append({'role': 'user', 'content': 'Plan mode is disabled.'})
        receipt = {}
        self.assertIsNone(plan_review(body, receipt))
        self.assertEqual(receipt, dict(approved=True, same_plan=True, feedback=True, left_mode=True))
        messages.pop()
        messages[-1]['content'] = json.dumps(dict(plan_ref={}, decision='request_changes', feedback=''))
        self.assertIsNone(plan_review(body, receipt))
        self.assertEqual(receipt, dict(approved=False, same_plan=False, feedback=False, left_mode=False))

    def test_task_provider_continues_its_existing_tool_round(self):
        provider = ProviderControl()
        messages = self.messages(FILE)
        handler = Mock(wfile=io.BytesIO())
        self.assertTrue(provider.handle(handler, {'messages': messages}))
        self.assertIn(TOOL, handler.wfile.getvalue().decode())
        messages += [{'role': 'assistant', 'tool_calls': [{'id': 'patch'}]},
                     {'role': 'tool', 'tool_call_id': 'patch', 'content': '{}'},
                     {'role': 'user', 'content': 'Updated runtime context'}]
        handler = Mock(wfile=io.BytesIO())
        self.assertTrue(provider.handle(handler, {'messages': messages}))
        self.assertIn('Native task stream released.', handler.wfile.getvalue().decode())
        self.assertNotIn('tool_calls', handler.wfile.getvalue().decode())

    def test_task_notifications_distinguish_the_command_from_its_output(self):
        provider = ProviderControl()
        handler = Mock(wfile=io.BytesIO())
        self.assertTrue(provider.handle(handler, {'messages': self.messages('Native background job stop')}))
        event = json.loads(handler.wfile.getvalue().splitlines()[0].removeprefix(b'data: '))
        call = event['choices'][0]['delta']['tool_calls'][0]['function']
        self.assertEqual(call['name'], SHELL)
        self.assertEqual(json.loads(call['arguments']), {'command': JOB_COMMAND, 'run_in_background': True})
        notice = f'Background job job-1 ({JOB_COMMAND}) completed'
        with self.assertRaises(AssertionError):
            provider.handle(handler, {'messages': self.messages(notice)})
        self.assertFalse(provider.handle(handler, {'messages': self.messages(notice + '\nstdout\njob-ready\njob-done')}))
        self.assertEqual(provider.observed, ['completed'])

    def test_no_current_input_after_completed_reply(self):
        self.assertEqual(current_input([{'role': 'user'}, {'role': 'assistant', 'content': 'done'}]), -1)


if __name__ == '__main__':
    unittest.main()
