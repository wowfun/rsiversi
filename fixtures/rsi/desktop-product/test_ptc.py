"""Keyless Host-profile configuration checks; no native desktop prerequisites."""
import json
import os
from pathlib import Path
import tempfile
import tomllib
import unittest
from unittest.mock import patch

from ptc import PROMPT, SCRIPT, check, configure, provider_reply


class PtcControlTest(unittest.TestCase):
    def test_run_contains_the_frozen_script_and_starts_only_once(self):
        messages = [{'role': 'user', 'content': PROMPT}]
        reply = provider_reply({'messages': messages})
        call, = reply['tool_calls']
        self.assertEqual(json.loads(call['function']['arguments']), {'code': SCRIPT, 'description': 'Multiply two numbers'})
        messages.extend([{'role': 'assistant', 'tool_calls': [call]},
                         {'role': 'tool', 'tool_call_id': call['id'], 'content': '{}'}])
        self.assertIsNone(provider_reply({'messages': messages}))


    def test_native_inspection_requires_matching_successful_result_and_fit(self):
        with tempfile.TemporaryDirectory() as directory:
            payload = {
                'fits': True,
                'locale': 'zh-CN',
                'result': '{"value":{"value":{"total":42}},"is_error":false}',
            }
            check(payload, Path(directory), 'first')
            for key, value in [
                ('fits', False),
                ('result', '{"value":{"value":{"total":43}},"is_error":false}'),
                ('result', '{"value":{"value":{"total":42}},"is_error":true}'),
            ]:
                with self.subTest(key=key), self.assertRaises(AssertionError):
                    check({**payload, key: value}, Path(directory), 'restart')


class PtcConfigurationTest(unittest.TestCase):
    def test_empty_steps_whitespace_produces_one_valid_host_patch(self):
        with tempfile.TemporaryDirectory() as directory:
            config = Path(directory)
            host = config / 'host.profile.toml'
            node = str(config / 'program files' / 'node')
            for source in ['steps = []\n', 'steps = [] \n', 'steps\t=\t[]\t\n', '[[steps]]\nkind="include"\npath="base.profile.toml"\n']:
                with self.subTest(source=source):
                    host.write_text(source)
                    (config / 'settings.json').write_text('{}')
                    with patch.dict(os.environ, {'RSI_TEST_NODE': node}):
                        configure(config, host)
                    steps = tomllib.loads(host.read_text())['steps']
                    patches = [step for step in steps if step['kind'] == 'patch']
                    runtime = {'node': node}
                    if os.name == 'nt':
                        runtime['environment'] = [['SystemRoot', os.environ['SystemRoot']]]
                    self.assertEqual(patches, [
                        {'kind': 'patch', 'target': 'program-runtime', 'config_json': json.dumps(runtime)},
                        {'kind': 'patch', 'target': 'program-runtime', 'enabled': True},
                    ])
                    self.assertEqual(json.loads((config / 'settings.json').read_text())['rsi.agent-presets'], {'default': 'ptc'})


if __name__ == '__main__':
    unittest.main()
