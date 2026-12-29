"""Gated native Goal, patch, session Jobs and reminder scenarios."""
import json
import os
from threading import Event

from controls import open_tool
from provider_input import current_input
from workspace_review import PATCH_TEXT

WINDOWS = os.name == 'nt'
FILE = 'Native file write' if WINDOWS else 'Native inline patch'
TOOL = 'write' if WINDOWS else 'apply_patch'
TEXT = 'after · 界\n'
GOAL = 'Native Goal hold'
SHELL = 'pwsh' if WINDOWS else 'bash'
COMMAND = (
    'Write-Output job-ready; while (-not (Test-Path -LiteralPath job-release)) '
    '{ Start-Sleep -Milliseconds 100 }; Write-Output job-done' if WINDOWS
    else "printf 'job-ready\\n'; while [ ! -f job-release ]; do sleep 0.1; done; printf 'job-done\\n'"
)
STEPS = ('pause', 'clear', 'stop', 'finish')


class ProviderControl:
    def __init__(self):
        self.gates = {step: Event() for step in STEPS}
        self.observed = []

    def handle(self, handler, body):
        messages = body.get('messages', [])
        index = current_input(messages)
        if index < 0:
            return False
        prompt = messages[index].get('content', '')
        if isinstance(prompt, list):
            prompt = ''.join(item.get('text', '') for item in prompt)
        if 'Background job ' in prompt:
            status = prompt.rsplit(') ', 1)[-1].splitlines()[0]
            if status == 'completed':
                assert 'job-done' in prompt.split('stdout')[-1] and 'stdout' in prompt
            self.observed.append(status)
            return False
        if FILE in prompt:
            step = name = TOOL
            arguments = {'file_path': 'card.txt', 'content': TEXT} if WINDOWS else {'patch': PATCH_TEXT}
        elif GOAL in prompt:
            step = 'clear' if 'pause' in self.observed else 'pause'
        elif 'Native background job' in prompt:
            step = 'stop' if 'stop' in prompt else 'finish'
            name, arguments = SHELL, {'command': COMMAND, 'run_in_background': True}
        else:
            return False

        def event(delta, reason=None):
            value = {'choices': [{'delta': delta, 'finish_reason': reason}]}
            handler.wfile.write(('data: ' + json.dumps(value) + '\n\n').encode())
            handler.wfile.flush()

        handler.send_response(200)
        handler.send_header('Content-Type', 'text/event-stream')
        handler.end_headers()
        completed = any(message['role'] == 'tool' for message in messages[index + 1:])
        if step in ('pause', 'clear') or completed:
            self.observed.append(step)
            if step in self.gates:
                event({'content': f'Native gate {step}.'})
                if not self.gates[step].wait(60):
                    raise TimeoutError(f'Provider gate {step} was not released')
            try:
                event({'content': 'Native task stream released.'})
                event({}, 'stop')
            except (BrokenPipeError, ConnectionResetError):
                return True
        else:
            event({'tool_calls': [{'index': 0, 'id': 'native-' + step, 'type': 'function',
                                   'function': {'name': name, 'arguments': json.dumps(arguments)}}]})
            event({}, 'tool_calls')
        handler.wfile.write(b'data: [DONE]\n\n')
        return True

    def close(self):
        for gate in self.gates.values():
            gate.set()

    def check(self, workspace, report, diff):
        assert self.observed == [TOOL, 'pause', 'clear', 'stop', 'cancelled', 'finish', 'completed'], self.observed
        assert (workspace / 'card.txt').read_bytes() == TEXT.encode()
        assert diff['visible'] and diff['centerHit'], diff
        assert ('card.txt' if WINDOWS else '-before\n+after · 界') in diff['text'], diff
        (report / 'tasks.json').write_text(json.dumps({
            'inline_geometry': diff, 'provider_stages': self.observed, 'shell': SHELL,
            'goal_rounds': 2, 'goal_limit': 3, 'cleared': True,
            'retained_output': 'job-done',
        }, indent=2), encoding='utf-8')


def verify(script, click, enter, until, screenshot, workspace, report, provider):
    tool = '.rsi-tool-result[data-tool-name="apply_patch"]'
    goal = '[data-goal-bar]'
    jobs = '[data-section="background-jobs"]'
    prompt = '[data-composer-input]'
    zh = script("return document.documentElement.lang.startsWith('zh')")

    def text(selector):
        return script("return document.querySelector(arguments[0])?.innerText ?? ''", [selector])

    def wait(predicate):
        def check():
            error = text('[data-goal-bar] [role=status]') or text('.rsi-error-banner:not([hidden])')
            assert not error, error
            return predicate()
        until(check)

    def settled():
        wait(lambda: script("return document.querySelector('[data-action=stop-turn]')?.hidden"))

    def gate(step):
        wait(lambda: f'Native gate {step}.' in text('.rsi-transcript'))

    def control(en, cn):
        click(goal + ' button', cn if zh else en)

    until(lambda: 'Native task stream released.' in text('.rsi-transcript'))
    settled()
    open_tool(script, click, tool)
    diff = until(lambda: script("""
        const pre = document.querySelector(arguments[0]);
        if (!pre) return;
        pre.scrollIntoView({block:'center'});
        const r = pre.getBoundingClientRect();
        return {text: pre.textContent, visible:r.left >= 0 && r.top >= 0 && r.right <= innerWidth &&
            r.bottom <= innerHeight && pre.scrollWidth <= pre.clientWidth + 1,
            centerHit:pre.contains(document.elementFromPoint(r.x+r.width/2,r.y+r.height/2))};
    """, [tool + ' .rsi-tool-output pre']))
    screenshot('tasks-inline.png')
    click(tool + ' > summary')

    enter(prompt, '/goal')
    option = '.rsi-autocomplete-item[role=option]'
    until(lambda: text(option).startswith('/goal'))
    click(option)
    enter(goal + ' input[type=number]', '3')
    assert script('return document.querySelector(arguments[0]).valueAsNumber === 3', [goal + ' input'])
    enter(goal + ' textarea', GOAL)
    control('Start goal', '启动目标')
    gate('pause')
    control('Pause', '暂停')
    wait(lambda: ('目标已暂停' if zh else 'Paused goal') in text(goal))
    provider.gates['pause'].set()
    settled()
    screenshot('tasks-paused.png')
    control('Resume', '恢复')
    gate('clear')
    control('Clear goal', '清除目标')
    wait(lambda: script('return !document.querySelector("[data-goal-bar]")'))
    provider.gates['clear'].set()
    settled()
    screenshot('tasks-cleared.png')

    for step in ('stop', 'finish'):
        enter(prompt, 'Native background job ' + step)
        click('[data-action=send-prompt]')
        gate(step)
        click('[data-action=open-session-jobs]')
        assert script('return document.activeElement.matches(arguments[0])', [jobs])
        active = jobs + ' > div .rsi-job-heading'
        wait(lambda: ('运行中' if zh else 'Running') in text(active))
        click(active)
        wait(lambda: 'job-ready' in text(jobs + ' pre'))
        screenshot(f'tasks-{step}-running.png')
        if step == 'stop':
            click(jobs + ' .rsi-job-stop')
            click(jobs + ' .rsi-job-stop[data-armed]')
            expected = '已取消' if zh else 'Cancelled'
        else:
            (workspace / 'job-release').touch()
            expected = '已完成' if zh else 'Completed'
        wait(lambda: script("return document.querySelector('[data-action=open-session-jobs]').hidden"))
        if not script("return document.querySelector(arguments[0])?.open", [jobs + ' details']):
            click(jobs + ' summary')
        wait(lambda: expected in text(jobs + ' details'))
        if step == 'finish':
            wait(lambda: 'job-done' in text(jobs + ' pre'))
        screenshot(f'tasks-{step}-terminal.png')
        provider.gates[step].set()
        wait(lambda: ('cancelled' if step == 'stop' else 'completed') in provider.observed)
        settled()
    provider.check(workspace, report, diff)


def check_reminder(script, click, enter, until, screenshot, session_id, *, reopened=False):
    def action(name):
        return '[data-action="' + name + '"]'

    def visible(selector):
        return script("return !!document.querySelector(arguments[0])?.getClientRects().length", [selector])

    title, before, after = 'Release notes', 'Read release notes', 'Check release notes'
    form = 'aside .rsi-schedule-editor '
    task = form + '[name=task]'

    def select(prompt):
        until(lambda: script("return document.querySelector('[data-action=select-reminder] strong')?.textContent") == title)
        click(action('select-reminder'))
        until(lambda: visible(task))
        assert script("""
            const form = document.querySelector(arguments[0]).elements;
            return form.title.value === arguments[1] && form.task.value === arguments[2] &&
                form.delivery.value === 'linked' && !form.destination &&
                form.frequency.value === 'interval' && form.minutes.valueAsNumber === 60;
        """, [form, title, prompt])
        assert visible(action('open-reminder-session'))

    def toggle():
        click(action('toggle-reminder'))
        until(lambda: not visible('#rsi-reminder-detail'))

    click(action('open-schedules'))
    if not reopened:
        until(lambda: visible(action('create-reminder')))
        click(action('create-reminder'))
        enter(form + '[name=title]', title)
        enter(task, before)
        click(form + '[name=delivery] option[value=linked]')
        click(form + '[name=destination] option[value="' + session_id + '"]')
        click(form + '[name=frequency] option[value=interval]')
        screenshot('reminder-editor.png')
        click(action('save-reminder'))
        select(before)
        script("document.querySelector(arguments[0]).select()", [task])
        enter(task, after)
        click(action('save-reminder'))
        until(lambda: script("""return document.activeElement?.id === 'rsi-selected-reminder' &&
            document.querySelector(arguments[0])?.value === arguments[1]""", [task, after]))
        toggle()
    click(action('filter-paused'))
    enter('.rsi-schedule-search-tools input', session_id)
    select(after)
    assert script("return /Scheduled for |原定 /.test(document.querySelector('[data-action=select-reminder] small').textContent)")
    screenshot('reminder-reopened.png' if reopened else 'reminder-paused.png')
    if reopened:
        click(action('clear-reminder-search'))
        toggle()
        click(action('filter-active'))
        select(after)
        click(action('reminder-actions'))
        click(action('delete-reminder'))
        click(action('confirm-delete-reminder'))
        until(lambda: visible(action('create-reminder')))
        click(action('close-schedules'))
    else:
        click(action('open-reminder-session'))
        until(lambda: visible('.rsi-session-item[aria-current=page][data-session-id="' + session_id + '"]'))
