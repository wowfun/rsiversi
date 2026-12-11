import tempfile
import unittest
from pathlib import Path

from PIL import Image

from shell_visual import capture_matrix, compare


class VisualGateTest(unittest.TestCase):
    def test_complete_matrix_requires_unique_views_matching_the_actual_configuration(self):
        views = [
            {"id": f"{locale}-{w}x{h}-{density}x-{theme}", "locale": locale,
             "viewport": {"width": w, "height": h}, "density": density, "theme": theme}
            for locale in ("zh-CN", "en") for w, h in ((390, 844), (1440, 900))
            for density in (2, 1) for theme in ("dark", "light")
        ]
        self.assertEqual(capture_matrix(views), capture_matrix(reversed(views)))
        for incomplete in ([], views[:-1], [*views[:-1], views[0]],
                           [*views[:-1], {**views[-1], "density": 2}]):
            with self.subTest(views=len(incomplete)), self.assertRaises(ValueError):
                capture_matrix(incomplete)

    def test_one_channel_counts_and_overlapping_brand_masks_exclude_each_pixel_once(self):
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            native = {"id": "test", "viewport": {"width": 23, "height": 1},
                      "density": 1, "masks": [[0, 0, 2, 1]], "dialogs": [], "workspace": "native workspace"}
            reference = {**native, "masks": [[1, 0, 3, 1]], "workspace": "reference workspace"}
            for product in ("native", "reference"):
                (root / product).mkdir()
            blank = Image.new("RGB", (23, 1))
            blank.save(root / "native/test.png")
            sample = blank.copy()
            sample.paste((0, 1, 0), (0, 0, 4, 1))
            sample.save(root / "reference/test.png")
            result = compare(root, native, reference)
            self.assertEqual(result["workspace"], {"native": "native workspace", "reference": "reference workspace"})
            self.assertEqual((result["compared"], result["masked"], result["changed"]), (20, 3, 1))
            self.assertTrue(result["passed"])
            reference["dialogs"] = [[1, 0, 2, 1]]
            dialog = compare(root, native, reference)
            self.assertEqual((dialog["compared"], dialog["masked"], dialog["changed"]), (21, 2, 2))
            self.assertFalse(dialog["passed"])
            reference["dialogs"] = []
            sample.putpixel((4, 0), (0, 0, 1))
            sample.save(root / "reference/test.png")
            self.assertFalse(compare(root, native, reference)["passed"])
