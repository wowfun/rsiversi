"""X11 window and input operations on the fixture's private Xvfb display."""
from contextlib import closing
from functools import cached_property
import ctypes as C
import ctypes.util
import os
from pathlib import Path
import re
import socket
import struct


def require_private_xvfb():
    """Reject native input unless the X server belongs to this fixture's ancestry."""
    match = re.fullmatch(r':(\d+)(?:\.\d+)?', os.environ.get('DISPLAY', ''))
    if not match:
        raise RuntimeError('Native fixture input requires a private xvfb-run display')
    with socket.socket(socket.AF_UNIX, socket.SOCK_STREAM) as connection:
        # Xlib can use Linux's abstract socket even when the filesystem listener
        # is unavailable (for example in a container's shared /tmp).
        address = f'/tmp/.X11-unix/X{match[1]}'
        try:
            connection.connect('\0' + address)
        except ConnectionRefusedError:
            connection.connect(address)
        pid, uid, _gid = struct.unpack('3i', connection.getsockopt(socket.SOL_SOCKET, socket.SO_PEERCRED, struct.calcsize('3i')))
    def parent(process):
        fields = dict(line.split(':', 1) for line in Path(f'/proc/{process}/status').read_text().splitlines())
        return int(fields['PPid'])
    ancestors = set()
    current = os.getpid()
    while current > 1 and current not in ancestors:
        ancestors.add(current)
        current = parent(current)
    if uid != os.getuid() or Path(f'/proc/{pid}/exe').resolve().name != 'Xvfb' or parent(pid) not in ancestors:
        raise RuntimeError('Refusing native input on an X display not owned by this fixture')
    return pid


window_id = C.c_ulong
display_type = C.c_void_p


class Data(C.Union):
    _fields_ = [('bytes', C.c_char * 20), ('shorts', C.c_short * 10), ('longs', C.c_long * 5)]


class ClientMessage(C.Structure):
    _fields_ = [('type', C.c_int), ('serial', C.c_ulong), ('send_event', C.c_int), ('display', display_type), ('window', window_id), ('message_type', C.c_ulong), ('format', C.c_int), ('data', Data)]


class Event(C.Union):
    _fields_ = [('client', ClientMessage), ('padding', C.c_long * 24)]


class WindowAttributes(C.Structure):
    _fields_ = [('x',C.c_int),('y',C.c_int),('width',C.c_int),('height',C.c_int),('border_width',C.c_int),('depth',C.c_int),('visual',C.c_void_p),('root',C.c_ulong),('window_class',C.c_int),('bit_gravity',C.c_int),('win_gravity',C.c_int),('backing_store',C.c_int),('backing_planes',C.c_ulong),('backing_pixel',C.c_ulong),('save_under',C.c_int),('colormap',C.c_ulong),('map_installed',C.c_int),('map_state',C.c_int),('all_event_masks',C.c_long),('your_event_mask',C.c_long),('do_not_propagate_mask',C.c_long),('override_redirect',C.c_int),('screen',C.c_void_p)]


class XDisplay:
    def __init__(self):
        require_private_xvfb()
        self.focus_window = None
        self.x = C.CDLL(ctypes.util.find_library('X11'))
        window, display = window_id, display_type
        signatures = {
            'XOpenDisplay': ([C.c_char_p], display),
            'XDefaultRootWindow': ([display], window),
            'XQueryTree': ([display, window, C.POINTER(window), C.POINTER(window), C.POINTER(C.POINTER(window)), C.POINTER(C.c_uint)], C.c_int),
            'XFetchName': ([display, window, C.POINTER(C.c_void_p)], C.c_int),
            'XGetWindowAttributes': ([display, window, C.POINTER(WindowAttributes)], C.c_int),
            'XSetInputFocus': ([display, window, C.c_int, C.c_ulong], C.c_int),
            'XGetInputFocus': ([display, C.POINTER(window), C.POINTER(C.c_int)], C.c_int),
            'XRaiseWindow': ([display, window], C.c_int),
            'XKeysymToKeycode': ([display, C.c_ulong], C.c_ubyte),
            'XStringToKeysym': ([C.c_char_p], C.c_ulong),
            'XkbKeycodeToKeysym': ([display, C.c_ubyte, C.c_int, C.c_int], C.c_ulong),
            'XInternAtom': ([display, C.c_char_p, C.c_int], C.c_ulong),
            'XSendEvent': ([display, window, C.c_int, C.c_long, C.POINTER(Event)], C.c_int),
            'XFlush': ([display], C.c_int),
            'XCloseDisplay': ([display], C.c_int),
            'XFree': ([C.c_void_p], C.c_int),
        }
        for name, (args, result) in signatures.items():
            fn = getattr(self.x, name); fn.argtypes = args; fn.restype = result
        self.display = self.x.XOpenDisplay(None)
        if not self.display:
            raise RuntimeError('Cannot connect to the private fixture display')

    @cached_property
    def test(self):
        xtest = C.CDLL(ctypes.util.find_library('Xtst'))
        xtest.XTestFakeKeyEvent.argtypes = [display_type, C.c_uint, C.c_int, C.c_ulong]
        xtest.XTestFakeMotionEvent.argtypes = [display_type, C.c_int, C.c_int, C.c_int, C.c_ulong]
        xtest.XTestFakeButtonEvent.argtypes = [display_type, C.c_uint, C.c_int, C.c_ulong]
        return xtest

    def find_window(self, title, *, visible=False):
        root, parent, children, count = window_id(), window_id(), C.POINTER(window_id)(), C.c_uint()
        if not self.x.XQueryTree(self.display, self.x.XDefaultRootWindow(self.display),
                                 C.byref(root), C.byref(parent), C.byref(children), C.byref(count)):
            raise RuntimeError('Cannot inspect fixture display')
        match = None
        try:
            if count.value > 256:
                raise RuntimeError('Unexpected fixture display window count')
            for index in range(count.value):
                window = children[index]
                if title is None:
                    attributes = WindowAttributes()
                    if (self.x.XGetWindowAttributes(self.display, window, C.byref(attributes))
                            and attributes.map_state == 2 and attributes.override_redirect and attributes.height > 64):
                        return window
                    continue
                name = C.c_void_p()
                if not self.x.XFetchName(self.display, window, C.byref(name)) or not name:
                    continue
                try:
                    if C.string_at(name) != title:
                        continue
                finally:
                    self.x.XFree(name)
                if visible:
                    attributes = WindowAttributes()
                    if not self.x.XGetWindowAttributes(self.display, window, C.byref(attributes)) or attributes.map_state != 2:
                        continue
                if match is not None:
                    raise RuntimeError('Ambiguous native window on the fixture display')
                match = window
            return match
        finally:
            if children:
                self.x.XFree(children)

    def focus(self, title):
        self.focus_window = self.find_window(title, visible=True)
        if self.focus_window is None:
            return False
        self.x.XRaiseWindow(self.display, self.focus_window)
        self.x.XSetInputFocus(self.display, self.focus_window, 1, 0)
        self.check_focus()
        return True

    def check_focus(self):
        window, revert = window_id(), C.c_int()
        self.x.XGetInputFocus(self.display, C.byref(window), C.byref(revert))
        if window.value != self.focus_window:
            raise RuntimeError('Target window does not own input focus')

    def key(self, name, down):
        symbol = self.x.XStringToKeysym(name.encode())
        code = self.x.XKeysymToKeycode(self.display, symbol)
        if not code or not self.test.XTestFakeKeyEvent(self.display, code, int(down), 0):
            raise RuntimeError('Native fixture key was not delivered')

    def chord(self, *names):
        self.check_focus()
        for name in names: self.key(name, True)
        for name in reversed(names): self.key(name, False)
        self.x.XFlush(self.display)

    def type(self, text):
        self.check_focus()
        for char in text:
            symbol = ord(char)
            code = self.x.XKeysymToKeycode(self.display, symbol)
            assert code and symbol < 128, 'fixture save path must be ASCII'
            shift = self.x.XkbKeycodeToKeysym(self.display, code, 0, 0) != symbol
            if shift: self.key('Shift_L', True)
            self.test.XTestFakeKeyEvent(self.display, code, 1, 0); self.test.XTestFakeKeyEvent(self.display, code, 0, 0)
            if shift: self.key('Shift_L', False)
        self.x.XFlush(self.display)

    def close(self): self.x.XCloseDisplay(self.display)


def request_close():
    with closing(XDisplay()) as connection:
        window = connection.find_window(b'RSIversi')
        if window is None:
            raise RuntimeError('Cannot find the RSIversi fixture window')
        x11, display = connection.x, connection.display
        event = Event()
        event.client.type = 33  # X11 ClientMessage, per Xlib.h.
        event.client.display = display
        event.client.window = window
        event.client.message_type = x11.XInternAtom(display, b'WM_PROTOCOLS', 0)
        event.client.format = 32
        event.client.data.longs[0] = x11.XInternAtom(display, b'WM_DELETE_WINDOW', 0)
        if not x11.XSendEvent(display, window, 0, 0, C.byref(event)):
            raise RuntimeError('Native window close was not delivered')
        x11.XFlush(display)
