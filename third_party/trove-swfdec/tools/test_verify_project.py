"""Dependency selection tests using actual source roots and SWC catalogs."""
from pathlib import Path
import tempfile
import unittest
import zipfile

from verify_project import resolve


class ProjectTests(unittest.TestCase):
    def setUp(self):
        temp = tempfile.TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        self.root = Path(temp.name)
        self.src = self.root / "src"
        self.src.mkdir()
        self.unit = self.src / "Demo.as"
        self.unit.write_text("package {\n   import fl.video.*;\n}")
        self.log = (f"{self.unit}(7): col: 4 Error: Type was not found or was not "
                    "a compile-time constant: VideoEvent.")
        self.air = self.lib("air", "flash.events:VideoEvent")
        self.video = self.lib("video", "fl.video:VideoEvent")

    def lib(self, name, symbol):
        path = self.root / (name + ".swc")
        with zipfile.ZipFile(path, "w") as swc:
            swc.writestr("catalog.xml", f'<swc><def id="{symbol}"/></swc>')
        return path

    def test_match_import_and_exact_file(self):
        args = dict(libraries=[self.video], airglobal=self.air, air_player="30.0")
        self.assertEqual(resolve(self.src, self.log, **args),
                         dict(external=[self.video], require_dep=["fl.video:VideoEvent"]))
        self.assertEqual(resolve(self.src, self.log.replace("Demo.as", "Other.as"), **args), {})
        self.unit.write_text("package {\n import flash.events.VideoEvent;\n import fl.video.*;\n}")
        self.assertEqual(resolve(self.src, self.log, **args),
                         dict(airglobal=self.air, player="30.0", require_dep=["flash.events:VideoEvent"]))

    def test_source_and_ambiguous_library(self):
        folder = self.root / "shared"
        pkg = folder / "fl/video"
        pkg.mkdir(parents=True)
        (pkg / "VideoEvent.as").write_text("package fl.video {\n public class VideoEvent {}\n}")
        self.assertEqual(resolve(self.src, self.log, libraries=[folder])["dependency"], folder)
        with self.assertRaisesRegex(ValueError, "ambiguous providers"):
            resolve(self.src, self.log, libraries=[folder, self.video])

    def test_link_requires_explicit_permissions(self):
        self.unit.write_text("package {\n import fl.video.VideoEvent;\n}")
        log = (self.log + "\nError: Definition fl.video:VideoEvent could not be found."
               "\nError: A super statement can be used only inside class instance constructors.")
        self.assertEqual(resolve(self.src, log), {})
        flags = dict(original_swf="movie.swf", link_avm2="ffdec")
        self.assertEqual(resolve(self.src, log, **flags), flags)
        self.assertEqual(resolve(self.src, log, **flags, allow_late_binding=True),
                         dict(**flags, late_binding=True, late_types=["fl.video.VideoEvent"]))

    def test_sdk_only_on_resource_error(self):
        self.assertFalse(resolve(self.src, self.log, flex_sdk=self.root))
        log = "Error: could not find source for resource bundle core."
        self.assertEqual(resolve(self.src, log, flex_sdk=self.root, locale="zh_CN"),
                         dict(flex_sdk=self.root, locale="zh_CN"))
