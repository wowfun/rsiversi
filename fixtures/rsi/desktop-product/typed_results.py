"""Inspect an approved Tool's saved declaration across document lifetimes."""
import json

from controls import open_tool
from document_api import check_document, protocol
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


def inspect(script, async_script, click, until, screenshot, report, requests, phase, epoch, target):
    fold = '.rsi-turn-fold-toggle[aria-expanded="false"]'
    until(lambda: script('return !!document.querySelector(arguments[0])', [TOOL + ', ' + fold]))
    open_tool(script, click, TOOL)
    until(lambda: script('return document.querySelector(arguments[0])?.checkVisibility()', [TOOL + ' .rsi-tool-preview']))
    click(TOOL + ' [data-action=inspect-tool]')
    row = '.rsi-entry-tool .rsi-record-inspector'
    click(row + ' > button')
    result = row + ' .rsi-record-detail > details'
    click(result + ' > summary')
    click(result + ' .rsi-json-fields details > summary', '"value": {…}')
    click(result + ' .rsi-json-fields details > summary', '"data": {…}')
    data = result + ' .rsi-json-fields details[open] .rsi-json-fields details[open] > .rsi-json-fields'
    until(lambda: script("return !!document.querySelector(arguments[0])", [data]))
    observed = check_document(async_script, 'desktop-product/typed-contract.mjs',
                              protocol=protocol('rsi/session-api'), epoch=epoch, target=target)
    screenshot(f'typed-recorded-{phase}.png')
    click('[data-view-mode=chat]')
    until(lambda: script("return !!document.querySelector('[data-view-mode=chat][aria-selected=true]')"))
    check(observed, report, requests, phase)


def check(observed, report, requests, phase):
    assert observed['locale'] in ('en', 'zh-CN')
    assert observed == {'locale': observed['locale'], 'contract': {'id': 'rsi.profile-leaves', 'version': 2},
                        'operation': 'catalog', 'leaves': True, 'fits': True}, observed
    assert len(requests) == 2 and requests[0].get('call') == 'host_profile' and requests[1].get('catalog_returned'), requests
    (report / f'typed-results-{phase}.json').write_text(json.dumps(
        {**observed, 'phase': phase, 'invocations': 1, 'provider_requests': len(requests)}, indent=2))
