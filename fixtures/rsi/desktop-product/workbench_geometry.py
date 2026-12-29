"""Native WebKitGTK geometry after themes, drawer layout and VT100 fit settle."""

import json


def verify(script, click, chord, until, screenshot, report, resize, key):
    views = []
    original = script('return [outerWidth, outerHeight]')

    def settings(theme):
        click('[data-composer-input]')
        chord('\ue009', ',')
        click(f'#rsi-theme-{theme}:enabled')
        until(lambda: script('return document.documentElement.dataset.theme === arguments[0]', [theme]))

    for theme in ('light', 'dark'):
        resize(1440, 900)
        settings(theme)
        for width, height in ((1440, 900), (1024, 768), (767, 900), (390, 844)):
            resize(width, height)
            view = until(lambda: script("""
                const tab = document.querySelector('[data-settings-tab="models"]');
                const page = tab?.closest('dialog') ?? document.querySelector('#rsi-theme-system')?.closest('[role=dialog]');
                if (!page || !page.checkVisibility()) return false;
                const rect = page.getBoundingClientRect();
                return { width: innerWidth, height: innerHeight, theme: document.documentElement.dataset.theme,
                    settings: {x:rect.x, y:rect.y, width:rect.width, height:rect.height, overflow:page.scrollWidth - page.clientWidth} };
            """))
            box = view['settings']
            assert box['x'] >= -1 and box['x'] + box['width'] <= width + 1 and box['overflow'] <= 1, view
            screenshot(f'settings-{theme}-{width}.png')
            views.append(view)
        chord('\ue00c')
        for view in views[-4:]:
            width = view['width']
            resize(width, view['height'])
            assert script("return window.fixtureScreen === document.querySelector('.rsi-terminal-view')")
            def measure():
                return script("""
                const pane = document.querySelector('.rsi-terminal-pane');
                const screen = pane?.querySelector('.rsi-terminal-view');
                const rows = screen?.querySelectorAll('.rsi-term-row');
                if (!rows?.length || !screen.checkVisibility()) return false;
                const last = rows[rows.length - 1].getBoundingClientRect();
                const rect = screen.getBoundingClientRect();
                const gap = rect.bottom - last.bottom;
                const panel = document.querySelector('#rsi-inspector');
                const header = panel.querySelector('.rsi-dock-header');
                const actions = [...header.querySelectorAll('[data-dock-action],.rsi-terminal-status,[data-action=close-inspector]')]
                    .filter(el => el.checkVisibility());
                const clipped = [...actions, ...pane.querySelectorAll('button:not([hidden]),input,select')].filter(el => {
                    if (!el.checkVisibility()) return false;
                    const r = el.getBoundingClientRect();
                    return r.left < -1 || r.top < -1 || r.bottom > innerHeight + 1 || r.right > innerWidth + 1;
                }).map(el => el.className);
                const strip = panel.querySelector('.rsi-dock-tablist').getBoundingClientRect();
                const visibleTabs = [...header.querySelectorAll('[data-terminal-tab][aria-selected=true]')].filter(el => {
                    const r = el.getBoundingClientRect();
                    return r.left >= strip.left - 1 && r.right <= strip.right + 1;
                }).length;
                return {rows:rows.length, screenWidth:rect.width, screenHeight:rect.height,
                    panelWidth:panel.clientWidth, visibleTabs,
                    coarse:matchMedia('(pointer: coarse)').matches,
                    layout:actions.map(el => el.dataset.dockAction).filter(Boolean),
                    actions:actions.length, target:Math.min(...actions.map(el => Math.min(el.offsetWidth, el.offsetHeight))),
                    probe:pane.querySelector('.rsi-term-probe').getBoundingClientRect().height,
                    rowHeight:last.height, gap, clipped,
                    overflow:pane.scrollWidth - pane.clientWidth, noNotice:!pane.querySelector('.rsi-terminal-notice:not([hidden])')};
                """)

            def fitted():
                result = measure()
                if result and result['rowHeight'] > 0 and -1 <= result['gap'] < result['rowHeight']:
                    return result

            try:
                terminal = until(fitted, timeout=5)
            except TimeoutError as error:
                raise AssertionError((view, measure())) from error
            view['terminal'] = terminal
            screenshot(f'terminal-{theme}-{width}.png')
            assert terminal['probe'] == terminal['rowHeight'], view
            if width < 768:
                assert terminal['panelWidth'] == width, view
            assert terminal['visibleTabs'] == 1, view
            layout = ['add-tab']
            if width >= 768:
                if terminal['panelWidth'] >= 560:
                    layout.append('split')
                layout.append('float')
            if width >= 768 or not terminal['coarse']:
                layout.append('fullscreen')
            assert terminal['layout'] == layout, view
            assert terminal['actions'] == len(layout) + 2 and terminal['target'] >= (44 if terminal['coarse'] else 24), view
            assert terminal['overflow'] <= 1 and not terminal['clipped'] and terminal['noNotice'], view
        assert script('return document.querySelector("[data-terminal-tab][aria-selected=true]").dataset.terminalTab') == key
    resize(*original)
    (report / 'workbench-geometry.json').write_text(json.dumps(views, indent=2))
