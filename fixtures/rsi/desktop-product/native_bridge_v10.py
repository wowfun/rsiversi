"""Native Desktop bridge v10 verification helpers for Linux Xvfb and Windows Win32."""
import base64
import ctypes as C
import json
import os
from pathlib import Path
import subprocess
import sys
import threading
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


def _assert_png_2x2(payload):
    assert isinstance(payload, dict), f'Expected clipboard image object, got {payload!r}'
    assert payload.get('media_type') == 'image/png', payload
    assert payload.get('width') == 2 and payload.get('height') == 2, payload
    raw = base64.b64decode(payload.get('base64', ''), validate=True)
    assert raw[:8] == b'\x89PNG\r\n\x1a\n', f'Invalid PNG signature: {raw[:8]!r}'
    return len(raw)


def verify_linux_v10(script, async_script, click, chord, until, workspace, report, protocol):
    """Verify v10 pick_directory, read_clipboard_image, titlebar avoidance, and file drop on Linux Xvfb."""
    from session_export import NativeKeys, WindowAttributes

    picked_target = (workspace / 'picked-dir').resolve()
    picked_target.mkdir(exist_ok=True)

    keys = NativeKeys()

    def find_dialog(expected_title):
        root, parent, children, count = C.c_ulong(), C.c_ulong(), C.POINTER(C.c_ulong)(), C.c_uint()
        if not keys.x.XQueryTree(
            keys.display,
            keys.x.XDefaultRootWindow(keys.display),
            C.byref(root),
            C.byref(parent),
            C.byref(children),
            C.byref(count),
        ):
            return None
        try:
            for index in range(min(count.value, 256)):
                name = C.c_void_p()
                if keys.x.XFetchName(keys.display, children[index], C.byref(name)) and name:
                    try:
                        attributes = WindowAttributes()
                        if (
                            C.string_at(name) == expected_title
                            and keys.x.XGetWindowAttributes(
                                keys.display, children[index], C.byref(attributes)
                            )
                            and attributes.map_state == 2
                        ):
                            keys.x.XRaiseWindow(keys.display, children[index])
                            keys.x.XSetInputFocus(keys.display, children[index], 1, 0)
                            keys.x.XFlush(keys.display)
                            keys.focus_window = int(children[index])
                            keys.check_focus()
                            return int(children[index])
                    finally:
                        keys.x.XFree(name)
        finally:
            if children:
                keys.x.XFree(children)
        return None

    clipboard_proc = None
    try:
        # 1. Native pick_directory cancel -> { path: null }
        script(
            """
            const protocol = arguments[0];
            window.__v10PickCancel = null;
            window.__RSI_DESKTOP_INVOKE__(JSON.stringify({protocol, operation: {kind: 'pick_directory'}}))
              .then(v => { window.__v10PickCancel = {ok: true, value: v}; },
                    e => { window.__v10PickCancel = {ok: false, error: String(e)}; });
            return true;
            """,
            [protocol],
        )
        until(lambda: find_dialog(b'Select workspace folder'), 20)
        keys.chord('Escape')
        until(lambda: find_dialog(b'Select workspace folder') is None, 15)
        cancel_res = until(lambda: script('return window.__v10PickCancel'), 15)
        assert cancel_res == {'ok': True, 'value': {'path': None}}, cancel_res

        # 2. Native pick_directory selection via Workspace Picker UI button -> selected directory
        click('[data-action="add-workspace"]')
        until(lambda: script('return Boolean(document.querySelector(\'[data-action="pick-native-directory"]:not([hidden])\'))'), 15)
        click('[data-action="pick-native-directory"]')
        until(lambda: find_dialog(b'Select workspace folder'), 20)
        time.sleep(0.15)
        keys.chord('Control_L', 'l')
        time.sleep(0.15)
        keys.chord('Control_L', 'a')
        keys.type(str(picked_target))
        time.sleep(0.15)
        keys.chord('Return')
        until(lambda: find_dialog(b'Select workspace folder') is None, 15)
        picked_value = until(
            lambda: script(
                'const v = document.querySelector(\'.rsi-workspace-picker input[name="directory"]\')?.value || "";'
                'return v === arguments[0] ? v : "";',
                [str(picked_target)],
            ),
            15,
        )
        assert picked_value == str(picked_target), picked_value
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

        # 4. Titlebar drag-region attribute & interactive button avoidance
        drag_attr = script('return document.querySelector(".rsi-topbar")?.getAttribute("data-rsi-drag-region")')
        assert drag_attr == 'deep', drag_attr
        click('[data-action="conversation-actions"]')
        popover_open = until(lambda: script('return Boolean(document.querySelector(".rsi-topbar :popover-open"))'), 10)
        assert popover_open is True
        chord('\ue00c')

        # 5. Native file drag-in delivery to composer card
        script(
            """
            const path = arguments[0];
            const input = document.querySelector('textarea[name="prompt"]');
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
                'const v = document.querySelector(\'textarea[name="prompt"]\')?.value || "";'
                'return v.includes("@preview-slice.txt") ? v : "";'
            ),
            10,
        )
        script('const i = document.querySelector(\'textarea[name="prompt"]\'); if (i) { i.value = ""; i.dispatchEvent(new Event("input", {bubbles: true})); } return true')

        result = {
            'protocolVersion': protocol['version'],
            'pickDirectoryCancelled': True,
            'pickDirectorySelected': picked_value,
            'readClipboardImagePngBytes': png_bytes,
            'readClipboardImageSize': [2, 2],
            'titlebarDragRegionDeep': True,
            'titlebarInteractiveAvoided': True,
            'nativeFileDropMention': dropped_prompt.strip(),
        }
        (report / 'native-bridge-v10.json').write_text(json.dumps(result, indent=2))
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


def start_windows_folder_dialog_watcher(pid, target_dir, stop_event):
    """Watch for Win32 'Select workspace folder' dialogs owned by `pid`: cancel 1st, pick `target_dir` on 2nd."""
    if sys.platform != 'win32':
        return None
    user32 = C.windll.user32
    WM_CLOSE = 0x0010
    WM_SETTEXT = 0x000C
    WM_COMMAND = 0x0111
    BM_CLICK = 0x00F5
    IDOK = 1
    IDCANCEL = 2
    EN_CHANGE = 0x0300

    EnumWindowsProc = C.WINFUNCTYPE(C.c_bool, C.c_void_p, C.c_void_p)
    events = {'cancelled': False, 'selected': False, 'errors': []}

    def get_text(hwnd):
        buf = C.create_unicode_buffer(512)
        user32.GetWindowTextW(hwnd, buf, 512)
        return buf.value

    def get_class(hwnd):
        buf = C.create_unicode_buffer(128)
        user32.GetClassNameW(hwnd, buf, 128)
        return buf.value

    def find_dialog():
        found = []

        def cb(hwnd, _lp):
            if not user32.IsWindowVisible(hwnd):
                return True
            win_pid = C.c_ulong(0)
            user32.GetWindowThreadProcessId(hwnd, C.byref(win_pid))
            if win_pid.value == pid and get_text(hwnd) == 'Select workspace folder':
                found.append(hwnd)
                return False
            return True

        user32.EnumWindows(EnumWindowsProc(cb), 0)
        return found[0] if found else None

    def find_children(dialog_hwnd):
        edits = []
        ok_buttons = []

        def cb(child, _lp):
            cls = get_class(child)
            ctrl_id = user32.GetDlgCtrlID(child)
            if cls == 'Edit' and user32.IsWindowVisible(child):
                parent = user32.GetParent(child)
                parent_cls = get_class(parent) if parent else ''
                edits.append((child, ctrl_id, parent, parent_cls))
            elif cls == 'Button' and ctrl_id == IDOK and user32.IsWindowVisible(child):
                ok_buttons.append(child)
            return True

        user32.EnumChildWindows(dialog_hwnd, EnumWindowsProc(cb), 0)
        return edits, ok_buttons

    def worker():
        seen_hwnd = None
        step = 0
        while not stop_event.is_set() and step < 2:
            hwnd = find_dialog()
            if hwnd and hwnd != seen_hwnd:
                seen_hwnd = hwnd
                time.sleep(0.25)
                if step == 0:
                    user32.PostMessageW(hwnd, WM_COMMAND, IDCANCEL, 0)
                    time.sleep(0.15)
                    if user32.IsWindow(hwnd) and user32.IsWindowVisible(hwnd):
                        user32.PostMessageW(hwnd, WM_CLOSE, 0, 0)
                    events['cancelled'] = True
                    step = 1
                else:
                    edits, ok_buttons = find_children(hwnd)
                    # Prefer the folder-name Edit inside ComboBox (IFileOpenDialog).
                    target_edit = None
                    for item in edits:
                        if item[3] in ('ComboBox', 'ComboBoxEx32'):
                            target_edit = item
                            break
                    if target_edit is None and edits:
                        target_edit = edits[-1]
                    if target_edit is not None:
                        edit_hwnd, edit_id, parent_hwnd, _ = target_edit
                        user32.SendMessageW(edit_hwnd, WM_SETTEXT, 0, C.c_wchar_p(str(target_dir)))
                        if parent_hwnd:
                            user32.SendMessageW(parent_hwnd, WM_COMMAND, (EN_CHANGE << 16) | (edit_id & 0xFFFF), edit_hwnd)
                        time.sleep(0.15)
                        if ok_buttons:
                            user32.SendMessageW(ok_buttons[0], BM_CLICK, 0, 0)
                        else:
                            user32.PostMessageW(hwnd, WM_COMMAND, IDOK, 0)
                        time.sleep(0.35)
                        if user32.IsWindow(hwnd) and user32.IsWindowVisible(hwnd):
                            if ok_buttons:
                                user32.SendMessageW(ok_buttons[0], BM_CLICK, 0, 0)
                            else:
                                user32.PostMessageW(hwnd, WM_COMMAND, IDOK, 0)
                        events['selected'] = True
                    else:
                        events['errors'].append('Could not locate Edit control in folder dialog')
                        user32.PostMessageW(hwnd, WM_CLOSE, 0, 0)
                    step = 2
            elif not hwnd:
                seen_hwnd = None
            time.sleep(0.08)

    thread = threading.Thread(target=worker, daemon=True)
    thread.start()
    return thread, events
