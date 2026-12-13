"""Opt-in Node Workflow through actual Linux Tauri/WebKit controls."""
import json
from provider_input import current_input
import os
import re
from pathlib import Path


def configure(config, host):
    node = os.environ.get('RSI_TEST_NODE')
    assert node and Path(node).is_absolute(), 'explicit absolute RSI_TEST_NODE required'
    host.write_text(re.sub(r'^steps[ \t]*=[ \t]*\[\][ \t]*$', '', host.read_text(), flags=re.MULTILINE))
    with host.open('a') as output:
        output.write('\n[[steps]]\nkind="patch"\ntarget="program-runtime"\nconfig_json='+json.dumps(json.dumps({'node':node}))+'\n[[steps]]\nkind="patch"\ntarget="program-runtime"\nenabled=true\n')
    settings=json.loads((config/'settings.json').read_text())
    settings['rsi.agent-presets']={'default':'workflow'}
    (config/'settings.json').write_text(json.dumps(settings))


PROMPT = 'WORKFLOW_DESKTOP'
SCRIPT = "await workflow.phase('Native Desktop'); return {total:6 * 7};"
TOOL = '.rsi-tool-result[data-tool-name="run_workflow"]'


def provider_reply(body):
    messages = body.get('messages', [])
    index = current_input(messages)
    if index < 0 or PROMPT not in str(messages[index].get('content', '')):
        return None
    if any(message['role'] == 'tool' for message in messages[index+1:]):
        return None
    arguments = {'script': SCRIPT, 'background': True}
    return {'tool_calls': [{'index': 0, 'id': 'desktop-workflow', 'type': 'function',
                            'function': {'name': 'run_workflow', 'arguments': json.dumps(arguments)}}]}


def inspect(script, click, until, screenshot, report, phase):
    fold = '.rsi-turn-fold-toggle[aria-expanded="false"]'
    if phase == 'first':
        approval = '.rsi-interaction-card[data-approval-id]'
        until(lambda: script("""
            return document.querySelector(arguments[0])?.textContent.includes('run_workflow') ||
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
    section = TOOL + ' .rsi-workflow-detail '
    until(lambda: script('return !!document.querySelector(arguments[0])', [section + '[data-workflow-part="result"]']))

    assert script("""
        const rows = [...document.querySelectorAll(arguments[0])].map(el => el.textContent).filter(Boolean);
        return rows.length === 1 && rows[0] === 'Native Desktop · Completed';
    """, [section + '> p']), 'Unexpected progress text for a title-only phase'

    def read(kind):
        part = section + f'[data-workflow-part="{kind}"]'
        click(part + ' summary')
        pre = part + ' pre'
        value = until(lambda: script('return document.querySelector(arguments[0])?.textContent', [pre]))
        assert script("""
            const el = document.querySelector(arguments[0]);
            el.scrollIntoView({block:'center'});
            return [el,document.documentElement].every(node => node.scrollWidth <= node.clientWidth + 1);
        """, [pre])
        screenshot(f'workflow-{kind}-{phase}.png')
        click(part + ' summary')
        until(lambda: script('return !document.querySelector(arguments[0])', [pre]))
        return value

    result = json.loads(read('result'))
    assert result == {'total': 42}
    assert read('script') == SCRIPT
    click(TOOL + ' > summary')
    (report / f'workflow-{phase}.json').write_text(json.dumps({
        'status': 'passed', 'phase': phase, 'result': result, 'frozen_script_matches': True,
    }, indent=2))
