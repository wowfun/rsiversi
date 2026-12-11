"""Measure exact visible RGB differences in matched idle-shell captures."""

import json
from pathlib import Path
import subprocess
import sys
import tempfile

from PIL import Image, ImageChops

from process_family import prepare_home


def compare(root, native, reference):
    width, height = native["viewport"]["width"], native["viewport"]["height"]
    density = native["density"]
    size = width * density, height * density
    mask = Image.new("L", size, 255)
    images = []
    for product, view in (("native", native), ("reference", reference)):
        with Image.open(root / product / (view["id"] + ".png")) as image:
            if image.size != size:
                raise ValueError(f"{product} {view['id']} capture was {image.size}, expected {size}")
            images.append(image.convert("RGB"))
        for rect in view["masks"]:
            mask.paste(0, tuple(rect))
    for view in (native, reference):
        for rect in view["dialogs"]:
            mask.paste(255, tuple(rect))
    red, green, blue = ImageChops.difference(*images).split()
    difference = ImageChops.lighter(ImageChops.lighter(red, green), blue)
    histogram = difference.histogram(mask)
    changed = sum(histogram[1:])
    compared = sum(histogram)
    return {"id": native["id"], "compared": compared, "changed": changed,
            "workspace": {"native": native["workspace"], "reference": reference["workspace"]},
            "masked": size[0] * size[1] - compared, "ratio": changed / compared,
            "passed": changed * 20 <= compared}


def capture_matrix(views):
    required = {
        f"{locale}-{width}x{height}-{density}x-{theme}"
        for locale in ("en", "zh-CN")
        for width, height in ((1440, 900), (390, 844))
        for density in (1, 2)
        for theme in ("light", "dark")
    }
    by_id = {}
    for view in views:
        viewport = view["viewport"]
        name = f"{view['locale']}-{viewport['width']}x{viewport['height']}-{view['density']}x-{view['theme']}"
        if name != view["id"] or name in by_id or name not in required:
            raise ValueError(f"Unexpected or repeated capture configuration: {view['id']}")
        by_id[name] = view
    missing = required - by_id.keys()
    if missing:
        raise ValueError(f"Missing capture configurations: {', '.join(sorted(missing))}")
    return by_id


def benchmark(directory, reference, binary, assets, screenshots, surface="blank"):
    with tempfile.TemporaryDirectory(prefix="rsi-shell-visual-", ignore_cleanup_errors=True) as temp:
        root = Path(temp)
        captures = (screenshots or root).resolve()
        runs = {}
        for product in ("native", "reference"):
            home = root / (product + "-home")
            home.mkdir()
            prepare_home(home)
            output = captures / product
            output.mkdir(parents=True, exist_ok=True)
            args = ["node", str(directory / "shell-visual.mjs"), product, str(home),
                    str(reference), str(binary), str(assets), str(output), surface]
            runs[product] = json.loads(subprocess.check_output(args, text=True, encoding="utf-8"))
        if runs["native"]["browser"] != runs["reference"]["browser"]:
            raise ValueError("Captured different Chromium versions")
        native = capture_matrix(runs["native"]["views"])
        baseline = capture_matrix(runs["reference"]["views"])
        paired = [compare(captures, view, baseline[name]) for name, view in native.items()]
        workload = {"blank": "idle_shell_visual", "shortcuts": "shortcuts_visual", "settings": "settings_visual", "sidebar-more": "sidebar_more_visual",
                    "schedule": "schedule_visual"}[surface]
        return {"workload": workload, "platform": sys.platform,
                "browser": runs["native"]["browser"], "target_ratio": 0.05, "views": paired,
                "passed": all(view["passed"] for view in paired)}
