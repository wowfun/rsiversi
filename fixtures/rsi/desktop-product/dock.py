"""Drive the product's VT100 and inspector through WebKitGTK input."""

import json

from controls import file_has_bytes
from native_pointer import drag


def verify(script, click, enter, chord, until, screenshot, workspace, report, session_id, resize_window):
    def open_terminal():
        if not script("return Boolean(document.querySelector('#rsi-inspector:not([hidden])'))"):
            click('[data-action="open-inspector"]')
        if not script("return Boolean(document.querySelector('#rsi-inspector [data-terminal-tab]'))"):
            if not script("return Boolean(document.querySelector('#rsi-inspector .rsi-inspector-start:not([hidden])'))"):
                click('#rsi-inspector [data-dock-action="add-tab"]')
            click('#rsi-inspector .rsi-inspector-start [data-guide="terminal"]')
        else:
            click('#rsi-inspector [data-terminal-tab]')
        until(lambda: script('return !!document.querySelector("[data-terminal-tab][aria-selected=true]")'))
        return script('return document.querySelector("[data-terminal-tab][aria-selected=true]").dataset.terminalTab')

    def screen_contains(marker):
        return script('return document.querySelector(".rsi-terminal-view")?.textContent.includes(arguments[0])',
                      [marker])

    def authority():
        return script('return document.querySelector(".rsi-terminal-authority")?.textContent')

    key = open_terminal()
    until(lambda: authority() == 'You have control')
    output = workspace / 'native-terminal.txt'
    click('.rsi-terminal-view')
    enter('.rsi-terminal-view', 'part=kept; echo start > native-terminal.txt\ue007')
    until(lambda: file_has_bytes(output, b'start\n'))
    click('[data-terminal-tab][aria-selected=true]')
    chord('\ue008', '\ue03a')
    click('[data-menu-action="rename-terminal"]')
    chord('\ue009', 'a')
    enter('.rsi-terminal-rename-input', 'Shell probe\ue007')
    until(lambda: script('return document.querySelector("[data-terminal-tab][aria-selected=true] .rsi-dock-tab-label")?.textContent === "Shell probe"'))
    if resize_window:
        from workbench_geometry import verify as verify_geometry
        verify_layout(script, click, chord, until, screenshot, report)
        verify_geometry(script, click, chord, until, screenshot, report, resize_window, key)
        assert screen_contains('native-terminal.txt'), 'The split clipped a completed terminal command'
    enter('.rsi-terminal-view', 'echo "screen-$part"\ue007')
    until(lambda: screen_contains('screen-kept'))
    screenshot('terminal.png')

    click('[data-action="close-inspector"]')
    click('[data-composer-input]')
    chord('\ue009', 'n')
    until(lambda: script('return document.querySelector(".rsi-session-item.is-active")?.dataset.sessionId !== arguments[0]',
                         [session_id]))
    click(f'.rsi-session-item[data-session-id="{session_id}"]')
    until(lambda: script('return document.querySelector(".rsi-session-item.is-active")?.dataset.sessionId === arguments[0]',
                         [session_id]))
    assert open_terminal() == key, 'returning to the Session created another shell'
    until(lambda: authority() == 'Read-only')
    assert script('return document.querySelector("[data-terminal-tab][aria-selected=true] .rsi-dock-tab-label").textContent') == 'Shell probe'
    until(lambda: screen_contains('screen-kept'))
    screenshot('terminal-read-only.png')
    click('[data-action="takeover-terminal"]')
    until(lambda: authority() == 'You have control')
    enter('.rsi-terminal-view', 'echo "$part" >> native-terminal.txt\ue007')
    until(lambda: file_has_bytes(output, b'start\nkept\n'))
    enter('.rsi-terminal-view', 'exit 7\ue007')
    until(lambda: authority() == 'Exited with code 7')
    assert script("""return document.querySelector('.rsi-terminal-view').dataset.readOnly === 'true' &&
        document.querySelector('[data-action="takeover-terminal"]').hidden""")
    screenshot('terminal-exited.png')
    last_tab = script('return document.querySelectorAll("#rsi-inspector [data-dock-strip-tab]").length === 1')
    click('[data-action="close-terminal"]')
    until(lambda: script('return !document.querySelector("[data-terminal-tab]")'))
    if last_tab:
        assert script('return document.querySelector("#rsi-inspector").hidden')
    else:
        click('[data-action="close-inspector"]')
    (report / 'terminal.json').write_text(json.dumps({
        'bytes': output.stat().st_size, 'sameTab': True, 'renamed': True,
        'snapshot': True, 'readOnly': True, 'takeover': True, 'exitCode': 7, 'closed': True,
    }, indent=2))


def verify_layout(script, click, chord, until, screenshot, report):
    def bounds():
        return script("""
            const {x, y, width, height} = (document.querySelector('.rsi-dock-host.is-floating') ??
                document.querySelector('#rsi-inspector')).getBoundingClientRect();
            return {x, y, width, height};
        """)

    def rows():
        return script("return document.querySelectorAll('.rsi-term-row').length")

    script("window.fixtureScreen = document.querySelector('.rsi-terminal-view')")
    click('[data-dock-action="split"]')
    divider = '.rsi-dock-split-divider'
    click(divider)
    chord('\ue014')
    until(lambda: script("return document.querySelector('.rsi-dock-split-divider').ariaValueNow === '55'"))
    screenshot('terminal-split.png')
    click('[data-dock-action="split"]')
    click('[data-dock-action="float"]')
    script("document.querySelector('.is-floating button.rsi-float-title').focus()")
    chord('\ue007')
    until(lambda: script("return document.activeElement.matches('.rsi-terminal-rename-input')"))
    chord('\ue00c')
    assert script("return document.activeElement.matches('.is-floating button.rsi-float-title')")
    before = bounds()
    x, y = script("""
        window.fixtureDrag = [];
        const header = document.querySelector('.is-floating .rsi-dock-grip');
        for (const type of ['pointerdown', 'pointerup'])
            header.addEventListener(type, e => { if (e.isTrusted) window.fixtureDrag.push(type); }, {once:true});
        const rect = header.getBoundingClientRect();
        return [screenX + rect.x + rect.width / 2, screenY + outerHeight - innerHeight + rect.y + rect.height / 2];
    """)
    drag(x, y, -40, 35)
    events = until(lambda: script("return window.fixtureDrag.includes('pointerup') && window.fixtureDrag"))
    assert events == ['pointerdown', 'pointerup'], events
    moved = bounds()
    assert abs(moved['x'] - before['x'] + 40) <= 2 and abs(moved['y'] - before['y'] - 35) <= 2, (before, moved)
    floating_rows = rows()
    screenshot('terminal-floating.png')
    edge = script("""
        const panel = document.querySelector('.rsi-dock-host.is-floating');
        window.edgeDrag = 0;
        const sample = e => {
            if (e.isTrusted && e.buttons)
                window.edgeDrag = Math.max(window.edgeDrag, panel.getBoundingClientRect().x);
        };
        window.addEventListener('pointermove', sample);
        window.addEventListener('pointerup', () => window.removeEventListener('pointermove', sample), {once:true});
        return innerWidth - panel.offsetWidth - 8;
    """)
    drag(x - 40, y + 35, 320, 0)
    maximum = until(lambda: script("""
        return !document.querySelector('.is-floating[data-dock-motion]') && window.edgeDrag;
    """))
    settled = bounds()['x']
    assert edge < maximum < edge + 120 and abs(settled - edge) <= 1, (edge, maximum, settled)
    screenshot('terminal-edge.png')
    click('[data-dock-action="dock"]')
    click('[data-dock-action="fullscreen"]')
    full = bounds()
    assert full['width'] == script('return innerWidth')
    full_rows = until(lambda: count if (count := rows()) > floating_rows else None)
    screenshot('terminal-fullscreen.png')
    click('[data-dock-action="fullscreen"]')
    assert script("return window.fixtureScreen === document.querySelector('.rsi-terminal-view')")
    assert script("return document.querySelector('.rsi-terminal-authority').textContent") == 'You have control'
    (report / 'dock.json').write_text(json.dumps({
        'before': before, 'moved': moved, 'fullscreen': full, 'splitPercent': 55,
        'edge': {'maximum': maximum, 'settled': settled},
        'trusted': True, 'sameScreen': True, 'floatingRows': floating_rows, 'fullscreenRows': full_rows,
        'floatingRenameFocus': True,
    }, indent=2))
