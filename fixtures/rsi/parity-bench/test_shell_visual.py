import tempfile
import unittest
from pathlib import Path

from PIL import Image

from shell_visual import capture_matrix, compare


class VisualGateTest(unittest.TestCase):
    def test_redacted_link_cannot_create_a_visual_pass(self):
        view = {"id": "test", "viewport": {"width": 100, "height": 1},
                "density": 1, "masks": [], "dialogs": [[0, 0, 100, 1]], "workspace": "fixture"}
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            for product in ("native", "reference"):
                (root / product).mkdir()
                Image.new("RGB", (100, 1)).save(root / product / "test.png")
            result = compare(root, view, {**view, "redactions": [[5, 0, 11, 1]]})
            self.assertEqual((result["compared"], result["masked"], result["redacted"]), (100, 0, 6))
            self.assertEqual((result["minimum_ratio"], result["ratio"]), (0, 0.06))
            self.assertFalse(result["passed"])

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
        rail_views = [
            {"id": f"{locale}-{w}x{h}-{density}x-{theme}", "locale": locale,
             "viewport": {"width": w, "height": h}, "density": density, "theme": theme}
            for locale in ("en", "zh-CN") for w, h in ((1024, 768), (1023, 768))
            for density in (1, 2) for theme in ("light", "dark")
        ]
        self.assertEqual(len(capture_matrix(rail_views, "narrow-rail-1024")), 16)
        with self.assertRaises(ValueError):
            capture_matrix(views, "narrow-rail-1024")

    def test_one_channel_counts_and_overlapping_brand_masks_exclude_each_pixel_once(self):
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            native = {"id": "test", "viewport": {"width": 37, "height": 1},
                      "density": 1, "masks": [[0, 0, 2, 1]], "dialogs": [], "workspace": "native workspace"}
            reference = {**native, "masks": [[1, 0, 3, 1]], "workspace": "reference workspace"}
            for product in ("native", "reference"):
                (root / product).mkdir()
            blank = Image.new("RGB", (37, 1))
            blank.save(root / "native/test.png")
            sample = blank.copy()
            sample.paste((0, 1, 0), (0, 0, 4, 1))
            sample.save(root / "reference/test.png")
            result = compare(root, native, reference)
            self.assertEqual(result["workspace"], {"native": "native workspace", "reference": "reference workspace"})
            self.assertEqual((result["compared"], result["masked"], result["changed"]), (34, 3, 1))
            self.assertTrue(result["passed"])
            reference["dialogs"] = [[1, 0, 2, 1]]
            dialog = compare(root, native, reference)
            self.assertEqual((dialog["compared"], dialog["masked"], dialog["changed"]), (35, 2, 2))
            self.assertFalse(dialog["passed"])
            reference["dialogs"] = []
            sample.putpixel((4, 0), (0, 0, 1))
            sample.save(root / "reference/test.png")
            self.assertFalse(compare(root, native, reference)["passed"])

    def test_dialog_masks_exclude_only_inset_declaration_text_leaving_dialog_frame_compared(self):
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            native = {"id": "test", "viewport": {"width": 40, "height": 1},
                      "density": 1, "masks": [], "dialogs": [[2, 0, 38, 1]],
                      "dialog_masks": [[10, 0, 20, 1]], "workspace": "fixture"}
            reference = {**native}
            for product in ("native", "reference"):
                (root / product).mkdir()
            blank = Image.new("RGB", (40, 1))
            blank.save(root / "native/test.png")
            sample = blank.copy()
            sample.paste((9, 9, 9), (10, 0, 20, 1))
            sample.save(root / "reference/test.png")
            inset_only = compare(root, native, reference)
            self.assertEqual((inset_only["compared"], inset_only["masked"], inset_only["changed"]), (30, 10, 0))
            self.assertTrue(inset_only["passed"])
            sample.paste((9, 9, 9), (2, 0, 4, 1))
            sample.save(root / "reference/test.png")
            frame_diff = compare(root, native, reference)
            self.assertEqual(frame_diff["changed"], 2)
            self.assertFalse(frame_diff["passed"])
