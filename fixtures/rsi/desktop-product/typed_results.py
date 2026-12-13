"""Inspect an approved Tool's saved declaration across document lifetimes."""
import json

from provider_input import current_input

PROMPT = 'desktop typed profile catalog'
TOOL = '.rsi-tool-result[data-tool-name="host_profile"]'


def provider_reply(body, receipt):
    messages = body.get('messages', [])
    index = current_input(messages)
    if index < 0 or PROMPT not in str(messages[index].get('content', '')):
        return None
    for message in messages[index + 1:]:
        if message['role'] == 'tool':
            receipt['catalog_returned'] = message.get('tool_call_id') == 'desktop-typed'
            return None
    receipt['call'] = 'host_profile'
    return {'tool_calls': [{'index': 0, 'id': 'desktop-typed', 'type': 'function',
                            'function': {'name': 'host_profile', 'arguments': json.dumps({'operation': 'catalog'})}}]}


def approve(script, click, until):
    selector = '.rsi-interaction-card[data-approval-id]'
    until(lambda: script("""
        const cards = document.querySelectorAll(arguments[0]);
        return cards.length === 1 && cards[0].textContent.includes("host_profile");
    """, [selector]))
    click(selector + ' button[data-action="approve-tool"]')
    until(lambda: script("""
        return !!document.querySelector('[data-action="stop-turn"]')?.hidden &&
            [...document.querySelectorAll('.rsi-entry-assistant')].some(e => e.textContent.includes('Desktop conversation verified.'));
    """))


def inspect(script, click, until, screenshot, report, requests, phase):
    fold = '.rsi-turn-fold-toggle[aria-expanded="false"]'
    until(lambda: script('return !!document.querySelector(arguments[0])', [TOOL + ', ' + fold]))
    if not script('return !!document.querySelector(arguments[0])', [TOOL]):
        click(fold)
    click(TOOL + ' > summary')
    raw = TOOL + ' .rsi-recorded-result'
    click(raw + ' summary')
    until(lambda: script('return !!document.querySelector(arguments[0])', [raw + ' pre']))
    observed = script("""
        const result = document.querySelector(arguments[0]);
        const status = result.querySelector('[role=status]').textContent;
        const pre = result.querySelector('pre');
        const payload = JSON.parse(pre.textContent);
        result.scrollIntoView({block: 'center'});
        return {locale:document.documentElement.lang, contract:status, operation:payload.operation, leaves:Array.isArray(payload.data?.leaves),
            fits:[result, pre, document.documentElement].every(el => el.scrollWidth <= el.clientWidth + 1)};
    """, [raw])
    assert script("return !document.querySelector(arguments[0]).getClientRects().length", [TOOL + " .rsi-tool-preview"])
    screenshot(f'typed-recorded-{phase}.png')
    click(raw + ' summary')
    until(lambda: script('return document.querySelector(arguments[0])?.getClientRects().length', [TOOL + ' .rsi-tool-preview']))
    click(TOOL + ' > summary')
    until(lambda: script('return !document.querySelector(arguments[0])', [raw]))
    check(observed, report, requests, phase)


def check(observed, report, requests, phase):
    language = observed['locale']
    version = {'en': 'version 2', 'zh-CN': '第 2 版'}[language]
    assert observed == {'locale': language, 'contract': 'rsi.profile-leaves · ' + version, 'operation': 'catalog',
                        'leaves': True, 'fits': True}, observed
    assert len(requests) == 2 and requests[0].get('call') == 'host_profile' and requests[1].get('catalog_returned'), requests
    (report / f'typed-results-{phase}.json').write_text(json.dumps(
        {**observed, 'phase': phase, 'invocations': 1, 'provider_requests': len(requests)}, indent=2))
