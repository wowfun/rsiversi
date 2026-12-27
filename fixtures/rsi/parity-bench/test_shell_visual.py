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
            result = compare(root, view, {**view, "redactions": [[5, 0, 10, 1]]})
            self.assertEqual((result["compared"], result["masked"], result["redacted"]), (100, 0, 5))
            self.assertEqual((result["minimum_ratio"], result["ratio"]), (0, 0.05))
            self.assertFalse(result["passed"])

    def test_complete_matrix_requires_unique_views_matching_the_actual_configuration(self):
        views = [
            {"id": f"{locale}-{w}x{h}-{density}x-{theme}", "locale": locale,
             "viewport": {"width": w, "height": h}, "density": density, "theme": theme}
            for locale in ("zh-CN", "en", "Automatic") for w, h in ((390, 844), (1440, 900))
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
            for locale in ("en", "zh-CN", "Automatic") for w, h in ((1024, 768), (1023, 768))
            for density in (1, 2) for theme in ("light", "dark")
        ]
        self.assertEqual(len(capture_matrix(rail_views, "narrow-rail-1024")), 24)
        with self.assertRaises(ValueError):
            capture_matrix(views, "narrow-rail-1024")

    def test_one_channel_counts_and_overlapping_brand_masks_exclude_each_pixel_once(self):
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            native = {"id": "test", "viewport": {"width": 74, "height": 1},
                      "density": 1, "masks": [[0, 0, 2, 1]], "dialogs": [], "workspace": "native workspace"}
            reference = {**native, "masks": [[1, 0, 3, 1]], "workspace": "reference workspace"}
            for product in ("native", "reference"):
                (root / product).mkdir()
            blank = Image.new("RGB", (74, 1))
            blank.save(root / "native/test.png")
            sample = blank.copy()
            sample.paste((0, 1, 0), (0, 0, 4, 1))
            sample.save(root / "reference/test.png")
            result = compare(root, native, reference)
            self.assertEqual(result["workspace"], {"native": "native workspace", "reference": "reference workspace"})
            self.assertEqual((result["compared"], result["masked"], result["changed"]), (71, 3, 1))
            self.assertTrue(result["passed"])
            sample.putpixel((5, 0), (0, 0, 1))
            sample.save(root / "reference/test.png")
            reference["dialogs"] = [[1, 0, 2, 1]]
            dialog = compare(root, native, reference)
            self.assertEqual((dialog["compared"], dialog["masked"], dialog["changed"]), (72, 2, 3))
            self.assertFalse(dialog["passed"])
            reference["dialogs"] = []
            sample.putpixel((4, 0), (0, 0, 1))
            sample.save(root / "reference/test.png")
            self.assertFalse(compare(root, native, reference)["passed"])

    def test_mask_limit_and_component_evidence(self):
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            for product in ("native", "reference"):
                (root / product).mkdir()
                Image.new("RGB", (100, 100)).save(root / product / "test.png")
            editor = {"name": "editor", "rect": [0, 0, 10, 10]}
            workspace = {"name": "workspace", "rect": [0, 10, 10, 20]}
            view = {"id": "test", "viewport": {"width": 100, "height": 100}, "components": [editor, workspace],
                    "density": 1, "masks": [], "dialogs": [], "workspace": "fixture"}
            def result(**values):
                return compare(root, view, {**view, **values}, "blank")
            self.assertTrue(result()["passed"])
            for invalid in ([workspace], [workspace, editor], []):
                with self.assertRaisesRegex(ValueError, "component"):
                    result(components=invalid)
            with self.assertRaisesRegex(ValueError, "5%"):
                result(masks=[[0, 0, 51, 10]])
            self.assertFalse(result(components=[dict(editor, rect=[4, 0, 14, 10]), workspace])["passed"])
            sample = Image.new("RGB", (100, 100))
            sample.paste((1, 0, 0), (0, 0, 2, 2))
            sample.save(root / "reference/test.png")
            self.assertLess(result()["ratio"], 0.03)
            self.assertFalse(result()["passed"])
