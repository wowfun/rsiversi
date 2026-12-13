"""Opt-in Node Workflow through native Desktop controls."""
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
    settings['rsi.agent-presets'] = {'default': 'workflow'}
    settings_path.write_text(json.dumps(settings), encoding='utf-8')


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

    details = script("""
        return {
            locale: document.documentElement.lang,
            rows: [...document.querySelectorAll(arguments[0])].map(el => el.textContent).filter(Boolean),
        };
    """, [section + '> p'])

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

    details['result'] = read('result')
    details['script'] = read('script')
    click(TOOL + ' > summary')
    check(details, report, phase)
    click('[data-action="conversation-actions"]')
    click('.rsi-topbar :popover-open [data-action="service-extensions"]')
    dialog = '.rsi-service-extensions[open]'
    click(dialog + ' section button', 'Workflows')
    until(lambda: script("""
        const rows = document.querySelectorAll('.rsi-service-extensions .rsi-surface-field-row');
        return [...rows].some(row => row.firstChild.textContent === 'Workflow 1' &&
            row.lastChild.textContent === 'Completed · Native Desktop')
    """))
    for label in ('Open workflow 1', 'Read frozen script'):
        # A live revision can replace the button between WebDriver lookup and activation.
        until(lambda: script("""
            const buttons = document.querySelectorAll('.rsi-service-extensions[open] fieldset button:enabled');
            const button = [...buttons].find(el => el.textContent === arguments[0]);
            if (!button) return false;
            button.click();
            return true;
        """, [label]))
    script_text = until(lambda: script("""
        const rows = document.querySelectorAll('.rsi-service-extensions .rsi-surface-field-row');
        return [...rows].find(row => row.firstChild.textContent === 'Frozen script')?.lastChild.textContent
    """))
    assert script_text == details['script']
    click(dialog + ' header button:last-child')
    until(lambda: script("return !document.querySelector('.rsi-service-extensions')"))


def check(details, report, phase):
    completed = '已完成' if details['locale'].startswith('zh') else 'Completed'
    assert details['rows'] == [f'Native Desktop · {completed}'], details['rows']
    result = json.loads(details['result'])
    assert result == {'total': 42}
    assert details['script'] == SCRIPT
    (report / f'workflow-{phase}.json').write_text(json.dumps({
        'status': 'passed', 'phase': phase, 'locale': details['locale'], 'title': details['rows'][0],
        'result': result, 'frozen_script_matches': True,
    }, indent=2))
