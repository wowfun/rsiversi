"""Keep cleanup on the same disk as the isolated product without changing its paths."""

import os
from pathlib import Path
import tempfile


def disk_path(path):
    """Use extended paths for fixture I/O without changing product inputs."""
    if os.name == "nt" and len(path.drive) == 2:
        return Path("\\\\?\\" + str(path))
    return path


def create_product_home(parent, prefix="rsi-home-"):
    """Return the cleanup owner and the ordinary root for the product."""
    parent = Path(parent).resolve()
    owner = tempfile.TemporaryDirectory(dir=disk_path(parent), prefix=prefix)
    return owner, parent / Path(owner.name).name
