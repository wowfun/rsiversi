"""Stop parks pending work. A new waking prompt resumes the queue in order."""
import json

HOLD = 'Desktop queue hold active'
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
        if text in (HOLD, NEXT, WAKE):
            return text
    return None


def verify(script, click, enter, until, screenshot, report, requests):
    prompt = 'textarea[name="prompt"]'
    stop = '[data-action="stop-turn"]'
    send = '[data-action="send-prompt"]'
    until(lambda: script("""
        return !document.querySelector(arguments[0]).hidden &&
            document.querySelector('.rsi-transcript').textContent.includes('Queue fixture is waiting.');
    """, [stop]))
    enter(prompt, NEXT)
    until(lambda: script("return !document.querySelector('[data-action=alternate-send]').hidden"))
    click(send)
    until(lambda: script("return !document.querySelector(arguments[0]).value", [prompt]))
    enter(prompt, WAKE)
    screenshot('queued.png')
    click(stop)
    until(lambda: script("return document.querySelector(arguments[0]).hidden", [stop]))
    assert [row['prompt'] for row in requests] == [HOLD]
    assert script('return document.querySelector(arguments[0]).value', [prompt]) == WAKE
    screenshot('queue-paused.png')
    click(send)
    until(lambda: script("""
        const replies = document.querySelectorAll('.rsi-entry-assistant');
        return document.querySelector(arguments[0]).hidden &&
            [...replies].filter(el => el.textContent.includes('Desktop conversation verified.')).length === 2;
    """, [stop]), 45)
    prompts = [row['prompt'] for row in requests]
    assert prompts == [HOLD, NEXT, WAKE], prompts
    users = script("return [...document.querySelectorAll('.rsi-entry-user .rsi-entry-body')].map(el => el.textContent)")
    assert users == prompts, users
    screenshot('queue-delivered.png')
    (report / 'queue.json').write_text(json.dumps({
        'pausedAfterStop': True, 'draftPreserved': True, 'deliveryOrder': prompts,
    }, indent=2))
