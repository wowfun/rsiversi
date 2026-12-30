"""Native Desktop bridge verification helpers for Linux Xvfb and Windows Win32."""
import base64
import ctypes as C
import json
import os
from pathlib import Path
import subprocess
import sys
import time


GTK_CLIPBOARD_HELPER = r"""
import sys
import gi
gi.require_version('Gtk', '3.0')
from gi.repository import Gtk, Gdk, GdkPixbuf, GLib

Gtk.init([])
pixbuf = GdkPixbuf.Pixbuf.new(GdkPixbuf.Colorspace.RGB, True, 8, 2, 2)
pixbuf.fill(0xff0080ff)
clipboard = Gtk.Clipboard.get(Gdk.SELECTION_CLIPBOARD)
clipboard.set_image(pixbuf)
clipboard.store()
sys.stdout.write('READY\n')
sys.stdout.flush()
Gtk.main()
"""


def prepare_sandbox(workspace, protocol):
    (workspace / 'preview-slice.txt').write_text('Lazy preview slice verified.\n', encoding='utf-8', newline='\n')
    plugin_dir = workspace / '.rsi' / 'plugins' / 'sandbox-probe'
    plugin_dir.mkdir(parents=True)
    (plugin_dir / 'plugin.json').write_text(
        json.dumps({
            'format_version': 1,
            'id': 'sandbox-probe',
            'title': 'Sandbox Probe',
            'slot': 'right_dock_tab',
            'kind': 'sandbox_esm',
            'capabilities': ['prefill_prompt'],
        }),
        encoding='utf-8',
    )
    probe = Path(__file__).with_name('sandbox-probe.mjs').read_text(encoding='utf-8')
    (plugin_dir / 'index.js').write_text(
        'const BRIDGE_PROTOCOL = ' + json.dumps(protocol) + ';\n' + probe, encoding='utf-8', newline='\n',
    )


def _assert_png_2x2(payload):
    assert isinstance(payload, dict), f'Expected clipboard image object, got {payload!r}'
    assert payload.get('media_type') == 'image/png', payload
    assert payload.get('width') == 2 and payload.get('height') == 2, payload
    raw = base64.b64decode(payload.get('base64', ''), validate=True)
    assert raw[:8] == b'\x89PNG\r\n\x1a\n', f'Invalid PNG signature: {raw[:8]!r}'
    return len(raw)


def verify_linux_bridge(script, async_script, click, enter, chord, until, workspace, report, protocol):
    """Verify pick_directory, read_clipboard_image, titlebar avoidance, and file drop on Linux Xvfb."""
    from native_window import XDisplay

    picked_target = (workspace / 'picked-dir').resolve()
    picked_target.mkdir(exist_ok=True)

    keys = XDisplay()

    clipboard_proc = None
    try:
        # 1. Native pick_directory cancel -> { path: null }
        script(
            """
            const protocol = arguments[0];
            window.__pickCancel = null;
            window.__RSI_DESKTOP_INVOKE__(JSON.stringify({protocol, operation: {kind: 'pick_directory'}}))
              .then(v => { window.__pickCancel = {ok: true, value: v}; },
                    e => { window.__pickCancel = {ok: false, error: String(e)}; });
            return true;
            """,
            [protocol],
        )
        until(lambda: keys.focus(b'Select workspace folder'), 20)
        keys.chord('Escape')
        cancel_res = until(lambda: script('return window.__pickCancel'), 15)
        assert cancel_res == {'ok': True, 'value': {'path': None}}, cancel_res

        # 2. Native pick_directory selection via Workspace Picker UI button -> selected directory
        click('[data-action="add-workspace"]')
        until(lambda: script('return Boolean(document.querySelector(\'[data-action="pick-native-directory"]:not([hidden])\'))'), 15)
        click('.rsi-workspace-picker .rsi-dir-edit-zone:not([disabled])')
        until(lambda: script('return Boolean(document.querySelector(\'.rsi-workspace-picker input[name="directory"]\'))'), 15)
        script("const el = document.querySelector('.rsi-workspace-picker input[name=\"directory\"]'); el.value = ''; el.dispatchEvent(new Event('input', {bubbles: true}));")
        enter('.rsi-workspace-picker input[name="directory"]', str(workspace.resolve()))
        chord('\ue007')
        until(lambda: script(
            'return !document.querySelector(\'.rsi-workspace-picker input[name="directory"]\') && '
            '[...document.querySelectorAll(".rsi-directory-list button.rsi-dir-row")]'
            '.some(el => el.textContent.trim() === "picked-dir")'
        ), 15)
        click('[data-action="pick-native-directory"]')
        until(lambda: keys.focus(b'Select workspace folder'), 20)
        time.sleep(0.15)
        keys.chord('Control_L', 'l')
        time.sleep(0.15)
        keys.chord('Control_L', 'a')
        keys.type(str(picked_target))
        time.sleep(0.15)
        keys.chord('Return')
        picked_value = until(
            lambda: script(
                'const v = document.querySelector(\'.rsi-workspace-picker .rsi-dir-crumb[aria-current="location"]\')?.title || "";'
                'return v === arguments[0] ? v : "";',
                [str(picked_target)],
            ),
            15,
        )
        assert picked_value == str(picked_target), picked_value
        assert script(
            'return !document.querySelector(`.rsi-directory-list[aria-label=${JSON.stringify(arguments[0])}] button.rsi-dir-row`)',
            [str(picked_target)],
        )
        chord('\ue00c')
        until(lambda: script('return !document.querySelector(\'.rsi-workspace-picker\')'), 10)

        # 3. Native read_clipboard_image from live GTK3 X11 clipboard owner on private Xvfb
        clip_env = os.environ.copy()
        clip_env['GDK_BACKEND'] = 'x11'
        clip_env.pop('WAYLAND_DISPLAY', None)
        clipboard_proc = subprocess.Popen(
            [sys.executable, '-c', GTK_CLIPBOARD_HELPER],
            stdout=subprocess.PIPE,
            stderr=subprocess.PIPE,
            text=True,
            env=clip_env,
        )
        ready_line = clipboard_proc.stdout.readline().strip()
        assert ready_line == 'READY', f'GTK clipboard helper did not start: {ready_line!r}'
        clip_res = async_script(
            """
            const [protocol, done] = arguments;
            window.__RSI_DESKTOP_INVOKE__(JSON.stringify({protocol, operation: {kind: 'read_clipboard_image'}}))
              .then(v => done({ok: true, value: v}), e => done({ok: false, error: String(e)}));
            """,
            [protocol],
        )
        assert clip_res.get('ok') is True, clip_res
        png_bytes = _assert_png_2x2(clip_res['value'])

        until(lambda: keys.focus(b'RSIversi'), 10)
        until(lambda: script('return document.hasFocus()'), 10)

        # 4. The draggable region must leave the Application button interactive.
        click('.rsi-window-bar[data-rsi-drag-region="deep"] [data-action="application-menu"]')
        until(lambda: keys.find_window(None), 10)
        keys.chord('Escape')
        until(lambda: script("""return document.querySelector('[data-action="application-menu"]').ariaExpanded === 'false'"""))

        # WebKit only reveals the row actions for keyboard focus in an active window.
        workspace_id = script("""
            const workspace = document.querySelector('[data-action="select-workspace"]')
            workspace.focus()
            return workspace.dataset.workspaceId
        """)
        for action in ('workspace-actions', 'new-workspace-session'):
            chord('\ue004')
            assert script("""
                const button = document.activeElement
                const rect = button.getBoundingClientRect()
                return button.matches('.rsi-ws-row-actions button:focus') &&
                    button.dataset.workspaceId === arguments[0] &&
                    button.dataset.action === arguments[1] && !!button.getAttribute('aria-label') &&
                    button.contains(document.elementFromPoint(rect.x + rect.width / 2, rect.y + rect.height / 2))
            """, [workspace_id, action]), f'{action} must be reachable from the workspace row'

        # 5. Native file drag-in delivery to composer card
        script(
            """
            const path = arguments[0];
            const input = document.querySelector('[data-composer-input]');
            if (input) { input.value = ''; input.dispatchEvent(new Event('input', {bubbles: true})); }
            window.dispatchEvent(new CustomEvent('rsi-native-file-drop', {
              detail: {
                phase: 'drop',
                position: {x: 120, y: 120},
                entries: [{path, name: 'preview-slice.txt', is_directory: false}],
              },
            }));
            return true;
            """,
            [str((workspace / 'preview-slice.txt').resolve())],
        )
        dropped_prompt = until(
            lambda: script(
                'const v = document.querySelector(\'[data-composer-input]\')?.value || "";'
                'return v.includes("@preview-slice.txt") ? v : "";'
            ),
            10,
        )
        script('const i = document.querySelector(\'[data-composer-input]\'); if (i) { i.value = ""; i.dispatchEvent(new Event("input", {bubbles: true})); } return true')

        result = {
            'protocolVersion': protocol['version'],
            'pickDirectoryCancelled': True,
            'pickDirectorySelected': picked_value,
            'previousListingCleared': True,
            'readClipboardImagePngBytes': png_bytes,
            'readClipboardImageSize': [2, 2],
            'titlebarDragRegionDeep': True,
            'titlebarInteractiveAvoided': True,
            'workspaceNewSessionKeyboard': True,
            'nativeFileDropMention': dropped_prompt.strip(),
        }
        (report / 'native-bridge.json').write_text(json.dumps(result, indent=2))
        return result
    finally:
        if clipboard_proc is not None:
            clipboard_proc.terminate()
            try:
                clipboard_proc.wait(timeout=5)
            except subprocess.TimeoutExpired:
                clipboard_proc.kill()
        keys.close()


def seed_windows_clipboard_image():
    """Populate the Windows clipboard with a real 2x2 RGBA bitmap on an STA thread."""
    ps_script = (
        "Add-Type -AssemblyName System.Drawing,System.Windows.Forms; "
        "$bmp = New-Object System.Drawing.Bitmap(2, 2); "
        "$bmp.SetPixel(0, 0, [System.Drawing.Color]::FromArgb(255, 255, 0, 0)); "
        "$bmp.SetPixel(1, 0, [System.Drawing.Color]::FromArgb(255, 0, 255, 0)); "
        "$bmp.SetPixel(0, 1, [System.Drawing.Color]::FromArgb(255, 0, 0, 255)); "
        "$bmp.SetPixel(1, 1, [System.Drawing.Color]::FromArgb(255, 255, 255, 255)); "
        "[System.Windows.Forms.Clipboard]::SetImage($bmp); "
        "$bmp.Dispose();"
    )
    subprocess.run(
        ['powershell.exe', '-NoProfile', '-Sta', '-Command', ps_script],
        check=True,
        capture_output=True,
        text=True,
        timeout=30,
    )


def browser_viewport(pid, request):
    """Hit-test inside the fixture only, without moving the system pointer."""
    from ctypes import wintypes as W
    user = C.windll.user32
    user.SetThreadDpiAwarenessContext(C.c_void_p(-4))  # Physical pixels, per-monitor v2
    user.ChildWindowFromPointEx.restype = W.HWND
    user.ChildWindowFromPointEx.argtypes = [W.HWND, W.POINT, W.UINT]
    expected, visible, focus = json.loads(request)
    x, y, width, height = expected

    class GUIThreadInfo(C.Structure):
        _fields_ = [('size', W.DWORD), ('flags', W.DWORD), ('active', W.HWND),
                    ('focus', W.HWND), ('capture', W.HWND), ('menu', W.HWND),
                    ('move', W.HWND), ('caret', W.HWND), ('rect', W.RECT)]
    windows = []

    @C.WINFUNCTYPE(W.BOOL, W.HWND, W.LPARAM)
    def visit(hwnd, _):
        owner = W.DWORD()
        user.GetWindowThreadProcessId(hwnd, C.byref(owner))
        if owner.value == pid and user.IsWindowVisible(hwnd):
            windows.append(hwnd)
        return True

    user.EnumWindows(visit, 0)
    def area(hwnd):
        size = W.RECT()
        user.GetClientRect(hwnd, C.byref(size))
        return size.right * size.bottom

    root = max(windows, key=area)
    thread = user.GetWindowThreadProcessId(root, None)
    info = GUIThreadInfo()
    info.size = C.sizeof(info)
    pressed = False
    origin = W.POINT()
    assert user.ClientToScreen(root, C.byref(origin))
    deadline = time.monotonic() + 6
    while True:
        parent = root
        path = []
        while True:
            point = W.POINT(origin.x + x + width//2, origin.y + y + height//2)
            assert user.ScreenToClient(parent, C.byref(point))
            # Skip invisible, disabled and transparent children in z-order.
            child = user.ChildWindowFromPointEx(parent, point, 7)
            if not child or child == parent:
                break
            rect = W.RECT()
            assert user.GetWindowRect(child, C.byref(rect))
            path.append([rect.left - origin.x, rect.top - origin.y, rect.right - rect.left, rect.bottom - rect.top])
            parent = child
        # The renderer rounds physical bounds to the nearest device pixel.
        hit = any(all(abs(a-b) <= 1 for a,b in zip(bounds,expected)) for bounds in path)
        if path and hit == visible:
            if focus == 'guest' and not pressed:
                assert hit
                coords = point.y << 16 | point.x
                assert user.PostMessageW(parent, 0x201, 1, coords)  # WM_LBUTTONDOWN
                assert user.PostMessageW(parent, 0x202, 0, coords)  # WM_LBUTTONUP
                pressed = True
            assert user.GetGUIThreadInfo(thread, C.byref(info))
            if not focus or info.focus == parent:
                return {'visible': visible, 'expected': expected, 'hit_path': path, 'focus': focus}
        if time.monotonic() >= deadline:
            raise AssertionError((visible, expected, path, focus, info.focus == parent))
        time.sleep(.05)


def choose_windows_dialog(pid, kind, destination=None):
    """Cancel or choose a path in one native dialog owned by the fixture window."""
    title = {'folder': 'Select workspace folder', 'export': 'Export session', 'edit': None, 'application': None, 'terminal': None}[kind]
    user = C.windll.user32
    enum_callback = C.WINFUNCTYPE(C.c_int, C.c_void_p, C.c_void_p)
    WM_COMMAND, WM_SETTEXT, WM_GETTEXT = 0x0111, 0x000C, 0x000D
    EN_CHANGE, BM_CLICK = 0x0300, 0x00F5
    IDOK, IDCANCEL = 1, 2

    def owned(hwnd):
        owner = C.c_ulong()
        user.GetWindowThreadProcessId(hwnd, C.byref(owner))
        return owner.value == pid and user.IsWindowVisible(hwnd)

    def class_name(hwnd):
        buf = C.create_unicode_buffer(64)
        user.GetClassNameW(hwnd, buf, len(buf))
        return buf.value

    def matching_dialog():
        matches = []

        @enum_callback
        def visit(hwnd, _):
            if not owned(hwnd):
                return True
            if title is None:
                if class_name(hwnd) == '#32768':
                    matches.append(hwnd)
            elif class_name(hwnd) == '#32770':
                label = C.create_unicode_buffer(128)
                user.GetWindowTextW(hwnd, label, len(label))
                if label.value == title:
                    matches.append(hwnd)
            return True

        user.EnumWindows(visit, 0)
        if len(matches) == 1:
            return matches[0]

    def name_field():
        edits = []

        @enum_callback
        def visit(hwnd, _):
            if owned(hwnd) and class_name(hwnd) == 'Edit':
                parent = user.GetParent(hwnd)
                if (kind == 'folder' and parent == dialog and user.GetDlgCtrlID(hwnd) == 1152
                        or kind == 'export' and class_name(parent) == 'ComboBox'):
                    edits.append(hwnd)
            return True

        user.EnumChildWindows(dialog, visit, 0)
        if len(edits) == 1:
            return edits[0]

    def wait(predicate, reason):
        deadline = time.monotonic() + 15
        while time.monotonic() < deadline:
            result = predicate()
            if result:
                return result
            time.sleep(0.05)
        raise TimeoutError(reason)

    dialog = wait(matching_dialog, 'Native dialog did not open')
    if title is None:
        # Limit both inspection and dismissal to this fixture process's menu.
        MN_GETHMENU, WM_KEYDOWN, VK_ESCAPE = 0x01E1, 0x0100, 0x1B
        menu = user.SendMessageW(dialog, MN_GETHMENU, 0, 0)
        count = user.GetMenuItemCount(menu)
        if not user.PostMessageW(dialog, WM_KEYDOWN, VK_ESCAPE, 0):
            raise RuntimeError('Failed to dismiss native menu')
        wait(lambda: not owned(dialog), 'Native menu remained open')
        expected = {'edit': 9, 'application': 5, 'terminal': 3}[kind]
        assert count == expected, f'Expected {expected} {kind} menu entries, got {count}'
        return
    if destination:
        field = wait(name_field, 'No unique visible name field in the native dialog')
        value = C.create_unicode_buffer(len(destination) + 2)
        user.SendMessageW(field, WM_SETTEXT, 0, C.c_wchar_p(destination))
        user.SendMessageW(field, WM_GETTEXT, len(value), value)
        if value.value != destination:
            raise AssertionError('Native dialog did not accept the fixture destination')
    if not owned(dialog):
        raise AssertionError('Native dialog lost before selection')
    if kind == 'folder' and destination:
        user.SendMessageW(dialog, WM_COMMAND, (EN_CHANGE << 16) | 1152, field)
        ok = user.GetDlgItem(dialog, IDOK)
        if not owned(ok):
            raise AssertionError('Native folder confirmation missing')
        user.PostMessageW(ok, BM_CLICK, 0, 0)
    else:
        user.PostMessageW(dialog, WM_COMMAND, IDOK if destination else IDCANCEL, 0)
    wait(lambda: not owned(dialog), 'Native dialog did not close')
    if destination and kind == 'export':
        wait(Path(destination).is_file, 'Native Markdown export was not published')


if __name__ == '__main__':
    if sys.argv[2] == 'browser':
        print(json.dumps(browser_viewport(int(sys.argv[1]), sys.argv[3])))
    else:
        choose_windows_dialog(int(sys.argv[1]), *sys.argv[2:])
