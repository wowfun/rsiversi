"""Native Markdown export and readback."""
import json
from native_window import XDisplay


def verify(script, click, until, report, submitted_text):
    keys = XDisplay()
    destination = (report / 'native-export.md').resolve()
    try:
        click('[data-action="conversation-actions"]')
        click('[data-action="export-markdown"]')
        until(lambda: keys.focus(b'Export session'))
        keys.chord('Escape')
        until(lambda: script('return !!document.querySelector(\'[data-action="export-markdown"]:enabled\')'))
        click('[data-action="conversation-actions"]')
        click('[data-action="export-markdown"]')
        until(lambda: keys.focus(b'Export session'))
        keys.chord('Control_L', 'l')
        keys.chord('Control_L', 'a')
        keys.type(str(destination))
        keys.chord('Return')
        until(destination.is_file)
        check_saved(report, submitted_text)
    finally:
        keys.close()


def check_saved(report, submitted_text):
    data = (report / 'native-export.md').read_bytes()
    assert data, 'Native Markdown export is empty'
    if submitted_text is not None:
        assert submitted_text in data.decode('utf-8'), 'Native export omitted the submitted message'
    (report / 'export.json').write_text(json.dumps({
        'bytes': len(data), 'cancelled_first_chooser': True,
        'saved_text_checked': submitted_text is not None,
    }, indent=2))
