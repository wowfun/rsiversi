"""Opt-in Node PTC through native Desktop controls."""
import json
from provider_input import current_input
import os
import re
from pathlib import Path


def configure(config, host):
    node = os.environ.get('RSI_TEST_NODE')
    assert node and Path(node).is_absolute(), 'explicit absolute RSI_TEST_NODE required'
    runtime = {'node': node}
    if os.name == 'nt':
        runtime['environment'] = [['SystemRoot', os.environ['SystemRoot']]]
    source = re.sub(r'^steps[ \t]*=[ \t]*\[\][ \t]*$', '', host.read_text(encoding='utf-8'), flags=re.MULTILINE)
    host.write_text(
        source + '\n[[steps]]\nkind="patch"\ntarget="program-runtime"\n'
        f'config_json={json.dumps(json.dumps(runtime))}\n'
        '[[steps]]\nkind="patch"\ntarget="program-runtime"\nenabled=true\n',
        encoding='utf-8',
    )
    settings_path = config / 'settings.json'
    settings = json.loads(settings_path.read_text(encoding='utf-8'))
    settings['rsi.agent-presets'] = {'default': 'ptc'}
    settings_path.write_text(json.dumps(settings), encoding='utf-8')


PROMPT = 'PTC_DESKTOP'
SCRIPT = "const n: number = 6; ({total:n * 7})"
TOOL = '.rsi-tool-result[data-tool-name="run_code"]'


def provider_reply(body):
    messages = body.get('messages', [])
    index = current_input(messages)
    if index < 0 or PROMPT not in str(messages[index].get('content', '')):
        return None
    if any(message['role'] == 'tool' for message in messages[index+1:]):
        return None
    arguments = {'code': SCRIPT, 'description': 'Multiply two numbers'}
    return {'tool_calls': [{'index': 0, 'id': 'desktop-ptc', 'type': 'function',
                            'function': {'name': 'run_code', 'arguments': json.dumps(arguments)}}]}


def inspect(script, click, until, screenshot, report, phase):
    fold = '.rsi-turn-fold-toggle[aria-expanded="false"]'
    if phase == 'first':
        approval = '.rsi-interaction-card[data-approval-id]'
        until(lambda: script("""
            return document.querySelector(arguments[0])?.textContent.includes('run_code') ||
                (document.querySelector('[data-action="stop-turn"]')?.hidden &&
                 document.querySelector('.rsi-entry-assistant'));
        """, [approval]))
        if script('return !!document.querySelector(arguments[0])', [approval]):
            click(approval + ' [data-action="approve-tool"]')
    until(lambda: script("""
        return document.querySelector('[data-action="stop-turn"]')?.hidden &&
            !!document.querySelector(arguments[0]);
    """, [TOOL + ', ' + fold]))
    if not script('return !!document.querySelector(arguments[0])', [TOOL]):
        click(fold)
    click(TOOL + ' > summary')
    until(lambda: script('return !!document.querySelector(arguments[0])', [TOOL + ' > div .rsi-tool-output']))
    details = script("""
        const el = document.querySelector(arguments[0]);
        el.scrollIntoView({block:'center'});
        return {locale:document.documentElement.lang, result:el.innerText,
            fits:[el, document.documentElement].every(node => node.scrollWidth <= node.clientWidth + 1)};
    """, [TOOL + ' > div .rsi-tool-output'])
    screenshot(f'ptc-result-{phase}.png')
    click(TOOL + ' > summary')
    check(details, report, phase)


def check(details, report, phase):
    assert details['fits']
    result = json.loads(details['result'])
    assert result['value']['value'] == {'total': 42}, result
    assert not result['is_error'], result
    (report / f'ptc-{phase}.json').write_text(json.dumps({
        'status': 'passed', 'phase': phase, 'locale': details['locale'], 'result': result,
    }, indent=2))
