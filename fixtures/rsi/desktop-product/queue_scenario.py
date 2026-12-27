"""Stop parks pending work. A new waking prompt resumes the queue in order."""
import json

HOLD = 'Desktop queue hold active'
ORIGINAL = 'Original queued text'
WITHDRAW = 'Withdraw this message'
NEXT = 'Desktop queue survivor'
WAKE = 'Desktop wake the queue'


def latest_prompt(messages):
    # A stopped round can have no final assistant reply. Only the fixture's
    # exact user inputs identify turns. Appended runtime context never does.
    for message in reversed(messages):
        if message.get('role') != 'user':
            continue
        text = message.get('content')
        if isinstance(text, list):
            text = ''.join(part.get('text', '') for part in text)
        if text in (HOLD, ORIGINAL, WITHDRAW, NEXT, WAKE):
            return text
    return None


def verify(script, click, enter, chord, until, screenshot, report, requests, reload_conversation):
    prompt = 'textarea[name="prompt"]'
    stop = '[data-action="stop-turn"]'
    send = '[data-action="send-prompt"]'
    until(lambda: script("""
        return !document.querySelector(arguments[0]).hidden &&
            document.querySelector('.rsi-transcript').textContent.includes('Queue fixture is waiting.');
    """, [stop]))
    row = '[data-queue-slot]:not([aria-disabled])'
    editor = '.rsi-queue-editor textarea'
    def rendered():
        return script('return [...document.querySelectorAll(arguments[0])].map(el => el.textContent)', [row])

    def users():
        return script("return [...document.querySelectorAll('.rsi-entry-user .rsi-entry-body')].map(el => el.textContent)")

    for message, expected in [(ORIGINAL, [ORIGINAL]), (WITHDRAW, [ORIGINAL, WITHDRAW])]:
        enter(prompt, message)
        until(lambda: script("return !document.querySelector('[data-action=alternate-send]').hidden"))
        click(send)
        if len(expected) > 1:
            click('[data-action="queue.toggle"][aria-expanded="false"]')
        until(lambda: rendered() == expected)

    slot = script('return document.querySelector(arguments[0]).dataset.queueSlot', [row])
    click(row)
    until(lambda: script('return document.querySelector(arguments[0])?.value', [editor]) == ORIGINAL)
    click(editor)
    chord('\ue009', 'a')
    enter(editor, NEXT)
    click('[data-action="queue.save"]')
    until(lambda: rendered() == [NEXT, WITHDRAW] and not script("return document.querySelector('.rsi-queue-editor')"))
    assert script('return document.querySelector(arguments[0]).dataset.queueSlot', [row]) == slot
    click('.rsi-input-queue li:last-child ' + row)
    click('[data-action="queue.withdraw"]:enabled')
    until(lambda: rendered() == [NEXT])
    enter(prompt, WAKE)
    assert users() == [HOLD]
    screenshot('queued.png')
    click(stop)
    until(lambda: script("return document.querySelector(arguments[0]).hidden", [stop]))
    assert [item['prompt'] for item in requests] == [HOLD], requests
    assert script('return document.querySelector(arguments[0]).value', [prompt]) == WAKE
    assert users() == [HOLD] and rendered() == [NEXT]
    screenshot('queue-paused.png')
    reload_conversation()
    until(lambda: script("return document.querySelector('.rsi-input-queue strong')?.textContent.includes('paused')"))
    assert users() == [HOLD]
    assert script('return document.querySelector(arguments[0]).dataset.queueSlot', [row]) == slot
    click(row)
    until(lambda: script('return document.querySelector(arguments[0])?.value', [editor]) == NEXT)
    screenshot('queue-restored.png')
    chord('\ue00c')
    enter(prompt, WAKE)
    click(send)
    until(lambda: script("""
        const replies = document.querySelectorAll('.rsi-entry-assistant');
        return document.querySelector(arguments[0]).hidden &&
            [...replies].filter(el => el.textContent.includes('Desktop conversation verified.')).length === 2;
    """, [stop]), 45)
    prompts = [row['prompt'] for row in requests]
    assert prompts == [HOLD, NEXT, WAKE], prompts
    assert not rendered()
    assert users() == prompts, users()
    screenshot('queue-delivered.png')
    (report / 'queue.json').write_text(json.dumps({
        'pausedAfterStop': True, 'draftPreserved': True, 'deliveryOrder': prompts,
        'editedInPlace': True, 'withdrawn': True, 'pendingOutsideTranscript': True, 'reloaded': True,
    }, indent=2))
