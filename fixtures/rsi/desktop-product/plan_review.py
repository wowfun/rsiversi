"""Closed plan review through the native composer and WebKitGTK input."""
import json
from provider_input import current_input


PROMPT = 'PLAN_REVIEW_DESKTOP'
FEEDBACK = 'Verified through native WebKit input'
PLAN = {'title': 'Native Desktop plan',
        'body': 'Inspect source and verify the isolated change.\n<em>Literal plan text</em>'}


def provider_reply(body, request):
    messages = body['messages']
    index = current_input(messages)
    if index < 0 or PROMPT not in str(messages[index]['content']):
        return None
    tools = {m['tool_call_id']: m['content'] for m in messages[index+1:] if m['role'] == 'tool'}
    if 'review' in tools:
        result = json.loads(tools['review'])
        request['approved'] = result['decision'] == 'approve_execute'
        request['same_plan'] = result['plan_ref'] == json.loads(tools['save'])['plan_ref']
        request['feedback'] = result['feedback'] == FEEDBACK
        request['left_mode'] = any('Plan mode is disabled' in str(m.get('content', ''))
                                   for m in messages if m['role'] != 'tool')
        return None
    if 'save' in tools:
        name = 'request_plan_execution'
        arguments = {'plan_ref': json.loads(tools['save'])['plan_ref']}
        identity = 'review'
    else:
        name, arguments, identity = 'plan_write', PLAN, 'save'
    request['call'] = name
    return {'tool_calls': [{'index': 0, 'id': identity, 'type': 'function',
                            'function': {'name': name, 'arguments': json.dumps(arguments)}}]}


def enter_mode(script, click, enter, until, requests):
    enter('[data-composer-input]', '/plan')
    until(lambda: script("return document.querySelector('.rsi-autocomplete-item[role=option] span')?.textContent === '/plan'"))
    click('.rsi-autocomplete-item[role=option]')
    until(lambda: script("return !!document.querySelector('[data-command-pill=plan]')"))
    click('[data-action="send-prompt"]')
    until(lambda: script("""
        return !!document.querySelector('button.rsi-plan-chip:not([hidden])') &&
               !document.querySelector('[data-command-pill=plan]') &&
               document.querySelector('[data-composer-input]').value === '';
    """))
    assert not requests
    return PROMPT


def verify(script, click, enter, until, screenshot, report, requests, resize):
    until(lambda: script("return !!document.querySelector('.rsi-review-document')"), 45)
    card = script("""
        const plan = document.querySelector('.rsi-review-document');
        return {paragraphs:[...plan.querySelectorAll('p')].map(p => p.textContent),
                literal:!plan.querySelector('em'),
                fits:plan.scrollWidth <= plan.clientWidth + 1,
                choices:[...document.querySelectorAll('.rsi-review-controls button')].map(b => b.textContent)};
    """)
    assert card.pop('paragraphs') == [PLAN['title'], PLAN['body']]
    assert card['literal'] and card['fits']
    assert card['choices'] == ['Approve and execute', 'Request changes', 'Decline and end turn']
    def layout():
        return script("""
            const card = document.querySelector('.rsi-interaction-card');
            const r = card.getBoundingClientRect();
            const input = document.querySelector('.rsi-composer').getBoundingClientRect();
            return {width:innerWidth, left:r.left, right:r.right, composer:[input.left, input.right],
                    overflow:card.scrollWidth - card.clientWidth,
                    hit:[...card.querySelectorAll('button')].map(button => {
                        const b = button.getBoundingClientRect();
                        return button.contains(document.elementFromPoint(b.x + b.width/2, b.y + b.height/2));
                    })};
        """)

    enter('.rsi-review-controls textarea', FEEDBACK)
    width, height = script('return [innerWidth, innerHeight]')
    views = [layout()]
    screenshot('plan-review-native.png')
    resize(390, 844)
    assert script("""
        const plan = document.querySelector('.rsi-history-document');
        return !plan.querySelector('em') && plan.textContent;
    """) == PLAN['body']
    screenshot('plan-preview-compact.png')
    click('[data-close-document-tab^="plan-"]')
    until(lambda: script("return !document.querySelector('.rsi-history-document')"))
    views.append(layout())
    screenshot('plan-review-compact.png')
    assert script("return document.querySelector('.rsi-review-controls textarea').value") == FEEDBACK
    for view in views:
        left, right = view['composer']
        assert max(abs(left - view['left']), abs(right - view['right']), view['overflow']) <= 1, views
        assert all(view['hit']), views
    click('.rsi-review-controls button')
    until(lambda: script("""
        return !document.querySelector('.rsi-review-document, button.rsi-plan-chip:not([hidden])') &&
               document.querySelector('[data-action="stop-turn"]')?.hidden &&
               [...document.querySelectorAll('.rsi-entry-assistant')].some(
                   row => row.textContent.includes('Desktop conversation verified.'));
    """), 45)
    assert [r.get('call') for r in requests] == ['plan_write', 'request_plan_execution', None]
    assert all(requests[2][k] for k in ('approved', 'same_plan', 'feedback', 'left_mode'))
    resize(width, height)
    screenshot('plan-approved-native.png')
    (report / 'plan-review.json').write_text(json.dumps({**card, 'views': views, 'requests': requests}, indent=2))
