"""Desktop conversation inputs and live milestone evidence."""


def current_input(messages):
    previous_reply = next((index for index in range(len(messages) - 1, -1, -1)
                           if messages[index].get('role') == 'assistant'
                           and not messages[index].get('tool_calls')), -1)
    return next((index for index in range(previous_reply + 1, len(messages))
                 if messages[index].get('role') == 'user'), -1)


LIVE_MARKER = 'LIVE_DESKTOP_VERIFIED'


def live_prompt(action_cards):
    if action_cards:
        from action_cards import request
        reply = request(LIVE_MARKER)
    else:
        reply = f'Reply {LIVE_MARKER}.'
    return (
        'Use the shell tool to write exactly "rsi-live-ok" and one LF newline to milestone.txt '
        'in this workspace. Use UTF-8 without BOM or CR. Read it back using the shell. Only after that, ' + reply
    )


def live_receipt(workspace, model, requests):
    assert not requests, 'Live turn reached the deterministic provider'
    expected = b'rsi-live-ok\n'
    with (workspace / 'milestone.txt').open('rb') as milestone:
        assert milestone.read(len(expected) + 1) == expected, 'Live milestone bytes differ'
    return {'model': model, 'file_bytes': len(expected), 'mock_requests': 0}
