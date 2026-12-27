"""Native gestures start only after readiness and are never replayed."""
import unittest
from pathlib import Path
import tempfile
from unittest.mock import Mock, patch
from controls import FOCUS_INPUT, fill, click, file_has_bytes, configure_live_limits, open_tool


class InputControlTest(unittest.TestCase):
    def test_tool_reveals_only_closed_ancestors_in_order(self):
        turn = '[data-action=toggle-turn-fold][aria-expanded=false]'
        step = '[data-action=toggle-step-fold][aria-expanded=false]'
        calls = '[data-action=toggle-subcalls][aria-expanded=false]'
        for closed in ([turn, step, calls], [step], []):
            with self.subTest(closed=closed):
                clicks = []
                def visible(_, arguments):
                    summary, fold = arguments
                    self.assertEqual(summary, '.tool > summary')
                    return fold in closed
                open_tool(visible, clicks.append, '.tool')
                self.assertEqual(clicks, [*closed, '.tool > summary'])

    def test_input_contrast_uses_the_same_painted_background_for_both_checks(self):
        from presentation import input_contrast

        black, white = (0, 0, 0), (255, 255, 255)
        gray = (119, 119, 119)
        for ink, surface in [(black, white), (white, black)]:
            text, hint = input_contrast([surface, gray, surface, surface, ink], ink)
            self.assertEqual((text, hint), (21, 21))
        text, hint = input_contrast([white, gray, white], white)
        self.assertEqual(text, 1)
        self.assertLess(hint, 4.5)
        self.assertGreater(hint, 4.4)

    def test_keys_stop_when_the_target_window_is_gone(self):
        from native_window import XDisplay

        keys = XDisplay.__new__(XDisplay)
        keys.x, keys.display, keys.focus_window = Mock(), 1, 7
        keys.find_window = Mock(return_value=None)
        self.assertFalse(keys.focus(b'Export session'))
        self.assertIsNone(keys.focus_window)
        keys.x.XSetInputFocus.assert_not_called()
        with self.assertRaisesRegex(RuntimeError, 'input focus'):
            keys.chord('Return')
        keys.x.XStringToKeysym.assert_not_called()

    def test_export_does_not_take_focus_back_from_a_closing_chooser(self):
        from session_export import verify

        with tempfile.TemporaryDirectory() as directory, patch('session_export.XDisplay') as native:
            report = Path(directory)
            keys = native.return_value
            events = []

            def click(selector):
                if 'export-markdown' in selector:
                    events.append('open')

            def focus(*_):
                self.assertEqual(events[-1], 'open')
                events.append('focus')
                return 1

            def chord(*names):
                events.append(names[-1])
                if names[-1] == 'Return':
                    (report / 'native-export.md').write_text('result')

            keys.focus.side_effect = focus
            keys.chord.side_effect = chord
            def enabled(source):
                self.assertIn('export-markdown', source)
                self.assertIn(':enabled', source)
                events.append('enabled')
                return True

            verify(enabled, click, lambda ready: self.assertTrue(ready()), report, 'result')
            self.assertEqual(events, ['open', 'focus', 'Escape', 'enabled', 'open', 'focus', 'l', 'a', 'Return'])
            keys.close.assert_called_once()

    def test_click_reacquires_only_missing_or_stale_pre_dispatch_targets(self):
        first, current = {'id': 'stale'}, {'id': 'current'}
        resolve = Mock(side_effect=[None, first, current])
        dispatch = Mock(side_effect=[RuntimeError({'value': {'error': 'stale element reference'}}), None])
        def until(read):
            self.assertFalse(read())
            dispatch.assert_not_called()
            self.assertFalse(read())
            self.assertTrue(read())
        click(resolve, dispatch, until)
        self.assertEqual([call.args for call in dispatch.call_args_list], [(first,), (current,)])

    def test_ambiguous_click_is_never_replayed(self):
        dispatch = Mock(side_effect=RuntimeError('click outcome unknown'))
        with self.assertRaisesRegex(RuntimeError, 'outcome unknown'):
            click(lambda: {'id': 'current'}, dispatch, lambda read: read())
        dispatch.assert_called_once()

    def test_missing_click_target_times_out_without_dispatch(self):
        dispatch = Mock()
        def until(read):
            self.assertFalse(read())
            raise TimeoutError('missing control')
        with self.assertRaises(TimeoutError):
            click(lambda: None, dispatch, until)
        dispatch.assert_not_called()

    def test_live_limits_are_expanded_and_filled_before_apply(self):
        events = []
        limits = dict(context_window_tokens=1048576, default_output_reserve_tokens=4096, max_output_reserve_tokens=393216)
        configure_live_limits(lambda source: events.append(('expand', source)), lambda css, value: events.append(('fill', css, value)), limits)
        self.assertEqual(events[0][0], 'expand')
        self.assertIn('Model settings 1', events[0][1])
        self.assertEqual(events[1:], [('fill', f'[aria-label="{field} 1"]', str(value)) for field, value in zip(["Context window", "Default output tokens", "Max output tokens"], limits.values())])
    def test_created_empty_and_partial_files_are_not_completed_writes(self):
        with tempfile.TemporaryDirectory() as directory:
            path = Path(directory) / 'result'
            expected = b'native-pty-ok'
            self.assertFalse(file_has_bytes(path, expected))
            for incomplete in [b'', expected[:4], expected + expected]:
                path.write_bytes(incomplete)
                self.assertFalse(file_has_bytes(path, expected))
            path.write_bytes(expected)
            self.assertTrue(file_has_bytes(path, expected))

    def test_focus_wait_precedes_one_native_replacement(self):
        item = {'element-6066': 'deployment'}
        value = 'previous'
        focused = False
        keys = Mock()
        def script(source, arguments):
            if source == FOCUS_INPUT:
                if arguments[-1] == 'value':
                    return value
                return item if focused else None
            if source.startswith('return {value:'):
                return {'value': value, 'events': 0}
            return value
        def until(read):
            nonlocal focused
            if not focused:
                self.assertIsNone(read())
                keys.assert_not_called()
                focused = True
            return read()
        def type_keys(_item, text):
            nonlocal value
            value = '' if text.startswith('\ue009') else text
        keys.side_effect = type_keys
        fill(script, keys, until, '[aria-label="Deployment name"]', 'desktop-provider')
        self.assertEqual([call.args for call in keys.call_args_list], [(item, '\ue009a\ue000\ue003'), (item, 'desktop-provider')])

    def test_focus_timeout_does_not_type_or_schedule_replay(self):
        keys = Mock()
        def until(read):
            self.assertIsNone(read())
            raise TimeoutError('focus unavailable')
        with self.assertRaises(TimeoutError):
            fill(Mock(return_value=None), keys, until, 'input', 'value')
        keys.assert_not_called()

    def test_rendered_replacements_are_reacquired_without_replaying_keys(self):
        item = {'element-6066': 'before'}
        original = item
        value = 'previous'
        calls = []
        def script(source, arguments):
            if source == FOCUS_INPUT:
                if arguments[-1] == 'value':
                    return value
                return item
            if arguments == ['input']:
                return value
            if arguments != [item]:
                raise RuntimeError('stale element reference')
            if source.startswith('return {value:'):
                return {'value': value, 'events': 0}
            return value
        def keys(target, text):
            nonlocal item, value
            self.assertEqual(target, item)
            calls.append((target, text))
            value = '' if text.startswith('\ue009') else text
            item = {'element-6066': f'render-{len(calls)}'}
        fill(script, keys, lambda read: read(), 'input', 'new value')
        self.assertEqual(calls, [(original, '\ue009a\ue000\ue003'), ({'element-6066':'render-1'}, 'new value')])

    def test_ambiguous_native_input_failure_is_not_replayed(self):
        item = {'element-6066': 'deployment'}
        script = Mock(side_effect=[item, {'value': 'before', 'events': 0}])
        keys = Mock(side_effect=RuntimeError('native input outcome unknown'))
        with self.assertRaisesRegex(RuntimeError, 'outcome unknown'):
            fill(script, keys, lambda read: read(), 'input', 'value')
        keys.assert_called_once_with(item, '\ue009a\ue000\ue003')

    def test_stale_pre_input_handles_are_reacquired_without_replaying_keys(self):
        for stage in ['focus', 'state']:
            with self.subTest(stage=stage):
                item = {'element-6066': 'current'}
                value = 'before'
                attempts = 0
                calls = []
                def script(source, arguments):
                    nonlocal attempts
                    if source == FOCUS_INPUT and arguments[-1] == 'value':
                        return value
                    current = 'focus' if source == FOCUS_INPUT else 'state'
                    if current == stage:
                        attempts += 1
                        if attempts % 2:
                            raise RuntimeError({'value': {'error': 'stale element reference', 'message': 'Stale element found when trying to create the node handle'}})
                    return item if current == 'focus' else {'value': value, 'events': 0}
                def keys(target, text):
                    nonlocal value
                    self.assertEqual(target, item)
                    calls.append(text)
                    value = '' if text.startswith('\ue009') else text
                def until(read):
                    for _ in range(5):
                        result = read()
                        if result:
                            return result
                    raise TimeoutError('input never became ready')
                fill(script, keys, until, 'input', 'replacement')
                self.assertEqual(calls, ['\ue009a\ue000\ue003', 'replacement'])

    def test_other_readiness_errors_are_not_retried(self):
        error = RuntimeError({'value': {'error': 'javascript error', 'message': 'fixture failure'}})
        script, keys = Mock(side_effect=error), Mock()
        with self.assertRaises(RuntimeError) as caught:
            fill(script, keys, lambda read: read(), 'input', 'replacement')
        self.assertIs(caught.exception, error)
        script.assert_called_once()
        keys.assert_not_called()

    def test_stale_send_target_is_reacquired_before_any_keys_are_dispatched(self):
        for rejected in ['clear', 'type']:
            with self.subTest(rejected=rejected):
                value, attempts, delivered = 'before', [], []
                stale = RuntimeError({'value': {'error': 'stale element reference'}})
                item = {'element-6066': 'current'}
                def script(source, arguments):
                    if source == FOCUS_INPUT:
                        return value if arguments[-1] == 'value' else item
                    return {'value': value, 'events': 0}
                def keys(_item, text):
                    nonlocal value
                    kind = 'clear' if text.startswith('\ue009') else 'type'
                    attempts.append(kind)
                    if kind == rejected and attempts.count(kind) == 1:
                        raise stale
                    delivered.append(kind)
                    value = '' if kind == 'clear' else text
                def until(read):
                    for _ in range(5):
                        result = read()
                        if result:
                            return result
                    raise TimeoutError('input unavailable')
                fill(script, keys, until, 'input', 'replacement')
                self.assertEqual(delivered, ['clear', 'type'])
                self.assertEqual(value, 'replacement')


if __name__ == '__main__':
    unittest.main()
