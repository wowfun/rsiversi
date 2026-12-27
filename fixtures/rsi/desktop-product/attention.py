"""Submit answers and inspect prepared commands in the native workbench."""
import json
import os

from provider_input import current_input

PROMPT = 'desktop attention question'
APPROVAL = 'desktop attention approval'
QUESTION = 'Desktop attention exact question'
SHELL = 'pwsh' if os.name == 'nt' else 'bash'
COMMAND = '[Console]::WriteLine(("attention-" + "approved"))' if os.name == 'nt' else "printf '%s-%s\\n' attention approved"


def provider_reply(body, receipt):
    messages = body.get('messages', [])
    index = current_input(messages)
    if index < 0:
        return None
    prompt = str(messages[index].get('content', ''))
    if PROMPT in prompt:
        name, arguments = 'ask_user', {'questions': [{'id': 'choice', 'prompt': QUESTION, 'options': ['Teal', 'Blue']}]}
        expected = 'Teal'
    elif APPROVAL in prompt:
        name, arguments = SHELL, {'command': COMMAND}
        expected = 'attention-approved'
    else:
        return None
    call = f'desktop-attention-{name}'
    for message in messages[index + 1:]:
        if message['role'] == 'tool':
            receipt['returned'] = message.get('tool_call_id') == call and expected in str(message.get('content', ''))
            return None
    receipt['call'] = name
    return {'tool_calls': [{'index': 0, 'id': call, 'type': 'function',
                            'function': {'name': name, 'arguments': json.dumps(arguments)}}]}


def verify(script, click, enter, until, screenshot, report, requests):
    approval = '.rsi-interaction-card[data-approval-id]'
    question = 'form.rsi-interaction-card[data-question-id]'

    def approve(tool):
        until(lambda: script("""
            const cards = document.querySelectorAll(arguments[0]);
            return cards.length === 1 && cards[0].textContent.includes(arguments[1]);
        """, [approval, tool]))
        if tool == SHELL:
            assert script('return document.querySelector(arguments[0]).textContent',
                          [approval + ' pre.rsi-terminal-command']) == COMMAND
            screenshot('attention-native-approval.png')
        click(approval + ' [data-action="approve-tool"]')

    def settled(turn):
        until(lambda: script("""
            return document.querySelector('[data-action="stop-turn"]')?.hidden &&
                !document.querySelector('.rsi-interaction-card') &&
                [...document.querySelectorAll('.rsi-entry-assistant')].filter(
                  el => el.textContent.includes("Desktop conversation verified.")).length === arguments[0];
        """, [turn]))
        assert len(requests) == turn * 2 and requests[-1].get('returned'), requests

    approve('ask_user')
    until(lambda: script('return !!document.querySelector(arguments[0])',
                         [question + f' textarea[aria-label="{QUESTION}"]']))
    click(question + ' .rsi-question-choice')
    assert script('return document.querySelector(arguments[0]).value', [question + ' textarea']) == 'Teal'
    assert script('return document.querySelector(arguments[0])?.textContent',
                  [question + ' button[aria-pressed="true"]']) == 'Teal'
    screenshot('attention-native-question.png')
    click(question + ' button[type="submit"]')
    settled(1)

    enter('[data-composer-input]', APPROVAL)
    click('[data-action="send-prompt"]')
    approve(SHELL)
    settled(2)
    check(report, requests)


def check(report, requests):
    assert len(requests) == 4
    assert [requests[i].get('call') for i in [0, 2]] == ['ask_user', SHELL]
    assert requests[1]['returned'] and requests[3]['returned']
    (report / 'attention.json').write_text(json.dumps({
        'status': 'passed', 'provider_requests': len(requests), 'calls': [r['call'] for r in requests if 'call' in r],
        'answer_returned': requests[1]['returned'], 'command_output_returned': requests[3]['returned'],
        'settled_requests_removed': True,
    }, indent=2))
