"""XTest input on the fixture's private display, through GTK's real event path."""
from contextlib import closing
import time
from native_window import XDisplay


def drag(x, y, dx, dy, button=1):
    assert button in (1, 3) and all(abs(v) < 32768 for v in (x, y, x+dx, y+dy))
    with closing(XDisplay()) as connection:
        display, xtest = connection.display, connection.test

        def send(delivered):
            if not delivered:
                raise RuntimeError('Native fixture pointer event was not delivered')
            connection.x.XFlush(display)
            time.sleep(.025)

        send(xtest.XTestFakeMotionEvent(display, -1, round(x), round(y), 0))
        send(xtest.XTestFakeButtonEvent(display, button, 1, 0))
        try:
            for step in range(1, 9):
                send(xtest.XTestFakeMotionEvent(display, -1, round(x+dx*step/8), round(y+dy*step/8), 0))
        finally:
            send(xtest.XTestFakeButtonEvent(display, button, 0, 0))
