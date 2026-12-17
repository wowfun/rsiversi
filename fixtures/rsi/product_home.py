"""Keep cleanup on the same disk as the isolated product without changing its paths."""

import os
from pathlib import Path
import tempfile
import time


def disk_path(path):
    """Use extended paths for fixture I/O without changing product inputs."""
    if os.name == "nt" and len(path.drive) == 2:
        return Path("\\\\?\\" + str(path))
    return path


class _ProductHome(tempfile.TemporaryDirectory):
    def cleanup(self):
        # WebView2 may finish a profile write or release a handle after window exit.
        for attempt in range(1, 11):
            try:
                return super().cleanup()
            except OSError as error:
                if getattr(error, 'winerror', None) not in (32, 145):
                    raise
                time.sleep(attempt * 0.1)
        super().cleanup()


def create_product_home(parent, prefix="rsi-home-"):
    """Return the cleanup owner and the ordinary root for the product."""
    parent = Path(parent).resolve()
    owner = _ProductHome(dir=disk_path(parent), prefix=prefix)
    return owner, parent / Path(owner.name).name
