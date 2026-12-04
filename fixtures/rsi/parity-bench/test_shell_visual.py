import tempfile
import unittest
from pathlib import Path

from PIL import Image

from shell_visual import compare


class VisualGateTest(unittest.TestCase):
    def test_one_channel_counts_and_overlapping_brand_masks_exclude_each_pixel_once(self):
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            native = {"id": "test", "viewport": {"width": 23, "height": 1},
                      "density": 1, "masks": [[0, 0, 2, 1]]}
            reference = {**native, "masks": [[1, 0, 3, 1]]}
            for product in ("native", "reference"):
                (root / product).mkdir()
            blank = Image.new("RGB", (23, 1))
            blank.save(root / "native/test.png")
            sample = blank.copy()
            sample.paste((0, 1, 0), (0, 0, 4, 1))
            sample.save(root / "reference/test.png")
            result = compare(root, native, reference)
            self.assertEqual((result["compared"], result["masked"], result["changed"]), (20, 3, 1))
            self.assertTrue(result["passed"])
            sample.putpixel((4, 0), (0, 0, 1))
            sample.save(root / "reference/test.png")
            self.assertFalse(compare(root, native, reference)["passed"])
