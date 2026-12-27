"""Measure exact visible RGB differences in matched idle-shell captures."""

from contextlib import contextmanager
from http.server import BaseHTTPRequestHandler, HTTPServer
import json
import os
import subprocess
import sys
import threading
import time

from PIL import Image, ImageChops

from process_family import prepare_home, temporary_home
from suite import MASK_LIMIT, VISUAL, VISUAL_LIMIT


def rgb_difference(images):
    red, green, blue = ImageChops.difference(*images).split()
    return ImageChops.lighter(ImageChops.lighter(red, green), blue)


def compare_components(views, images, mask, surface):
    specs = VISUAL["surfaces"][surface]["components"]
    names = [spec["name"] for spec in specs]
    if not names or any([c["name"] for c in view.get("components", [])] != names for view in views):
        raise ValueError(f"{surface}: missing or reordered component")
    pairs = []
    for i, name in enumerate(names):
        boxes = [view["components"][i]["rect"] for view in views]
        for x, y, right, bottom in boxes:
            if not (0 <= x < right <= mask.width and 0 <= y < bottom <= mask.height):
                raise ValueError(f"{surface}: invalid {name} bounds")
        geometry = max(abs(a - b) / dim for a, b, dim in zip(*boxes, mask.size * 2))
        width = min(r - x for x, _, r, _ in boxes)
        height = min(b - y for _, y, _, b in boxes)
        clips = [(x, y, x + width, y + height) for x, y, _, _ in boxes]
        visible = ImageChops.darker(*(mask.crop(rect) for rect in clips))
        histogram = rgb_difference([im.crop(rect) for im, rect in zip(images, clips)]).histogram(visible)
        area = sum(histogram)
        if not area:
            raise ValueError(f"{surface}: fully masked {name}")
        ratio = (area - histogram[0]) / area
        pairs.append(dict(name=name, bounds=boxes, geometry=geometry, ratio=ratio,
                          passed=max(geometry, ratio) <= VISUAL_LIMIT))
    return pairs


def compare(root, native, reference, surface=None):
    width, height = native["viewport"]["width"], native["viewport"]["height"]
    density = native["density"]
    size = width * density, height * density
    mask = Image.new("L", size, 255)
    images = []
    views = (native, reference)
    for product, view in zip(("native", "reference"), views):
        with Image.open(root / product / (view["id"] + ".png")) as image:
            if image.size != size:
                raise ValueError(f"{product} {view['id']} capture was {image.size}, expected {size}")
            images.append(image.convert("RGB"))
        for rect in view["masks"]:
            mask.paste(0, tuple(rect))
    for view in views:
        for rect in view["dialogs"]:
            mask.paste(255, tuple(rect))
    compared = mask.histogram()[255]
    for view in views:
        for rect in view.get("redactions", []):
            mask.paste(0, tuple(rect))
    histogram = rgb_difference(images).histogram(mask)
    visible = sum(histogram)
    total = size[0] * size[1]
    if total - visible > total * MASK_LIMIT:
        raise ValueError(f"{native['id']}: masks exceed 5% of viewport")
    pairs = compare_components(views, images, mask, surface) if surface else []
    redacted = compared - visible
    changed = compared - histogram[0]
    return {"id": native["id"], "compared": compared, "changed": changed, "components": pairs,
            "workspace": {"native": native["workspace"], "reference": reference["workspace"]},
            "masked": total - compared, "ratio": changed / compared, "redacted": redacted,
            "minimum_ratio": (changed - redacted) / compared,
            "passed": changed / compared <= VISUAL_LIMIT and all(c["passed"] for c in pairs)}


def surface_viewports(surface="blank"):
    if surface == "narrow-rail-1024":
        return ((1024, 768), (1023, 768))
    return ((1440, 900), (390, 844))


def capture_matrix(views, surface="blank"):
    required = {
        f"{locale}-{width}x{height}-{density}x-{theme}"
        for locale in VISUAL["locales"]
        for width, height in surface_viewports(surface)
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


@contextmanager
def browser_fixture_url(enabled):
    if not enabled:
        yield None
        return
    body = (
        b"<!doctype html><html lang='en'><head><meta charset='utf-8'><title>Parity Page</title></head>"
        b"<body style='margin:16px;font-family:sans-serif;background:#fff;color:#111'>"
        b"<h1>Browser Fixture</h1><p>Deterministic sidebar page.</p></body></html>"
    )

    class Handler(BaseHTTPRequestHandler):
        def do_GET(self):
            self.send_response(200)
            self.send_header("Content-Type", "text/html; charset=utf-8")
            self.send_header("Content-Length", str(len(body)))
            self.end_headers()
            self.wfile.write(body)

        def log_message(self, *_args):
            pass

    server = HTTPServer(("127.0.0.1", 0), Handler)
    thread = threading.Thread(target=server.serve_forever, daemon=True)
    thread.start()
    try:
        yield f"http://127.0.0.1:{server.server_address[1]}/fixture"
    finally:
        server.shutdown()
        server.server_close()


def benchmark(directory, reference, binary, assets, screenshots, surface="blank"):
    with temporary_home("rsi-shell-visual-") as root, browser_fixture_url(surface == "sidebar-browser") as page_url:
        captures = (screenshots or root).resolve()
        env = dict(os.environ, RSI_PARITY_DISPLAY_MS=str(time.time_ns() // 1_000_000))
        if page_url:
            env["RSI_PARITY_BROWSER_URL"] = page_url
        runs = {}
        for product in ("native", "reference"):
            home = root / (product + "-home")
            home.mkdir()
            prepare_home(home)
            output = captures / product
            output.mkdir(parents=True, exist_ok=True)
            args = ["node", str(directory / "shell-visual.mjs"), product, str(home),
                    str(reference), str(binary), str(assets), str(output), surface]
            runs[product] = json.loads(subprocess.check_output(args, text=True, encoding="utf-8", env=env))
        if runs["native"]["browser"] != runs["reference"]["browser"]:
            raise ValueError("Captured different Chromium versions")
        native = capture_matrix(runs["native"]["views"], surface)
        baseline = capture_matrix(runs["reference"]["views"], surface)
        paired = [compare(captures, view, baseline[name], surface) for name, view in native.items()]
        workload = "idle_shell_visual" if surface == "blank" else surface.replace("-", "_") + "_visual"
        return {"workload": workload, "platform": sys.platform,
                "browser": runs["native"]["browser"], "target_ratio": VISUAL_LIMIT, "views": paired,
                "passed": all(view["passed"] for view in paired)}
