"""Regression tests for full DoABC compilation units."""

import json
from pathlib import Path
import tempfile
import unittest
from unittest.mock import patch

from verify_doabc import build, plans, relative


class DoAbcTests(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.base = Path(tmp.name)
        self.source = self.base / "export"
        self.out = self.base / "out"
        self.manifest = {"version": 1, "roots": [], "duplicatePaths": {"p/A.as": [1, 3]}}
        for tag, file in [(1, "p/A.as"), (2, "Common.as"), (3, "p/A.as")]:
            root = f"doabc/{tag:06}/src"
            folder = self.source / root
            (folder / "p/empty").mkdir(parents=True)
            (folder / file).write_text(f"// tag {tag}")
            self.manifest["roots"].append(dict(tagIndex=tag, sourceRoot=root, files=[file],
                                               originalPaths={}, packageDirs=["p/empty"]))
        self.save()

    def save(self):
        (self.source / "doabc.json").write_text(json.dumps(self.manifest))

    def test_linking_preserves_strict_mode_and_records_reference_for_both_variants(self):
        reference = self.base / "original.swf"
        with patch("verify_doabc.subprocess.run") as compile_swc:
            build(self.source, self.out, self.base, link_avm2="ffdec", original_swf=reference)
        self.assertEqual(compile_swc.call_count, 2)
        for call in compile_swc.call_args_list:
            cmd = call.args[0]
            self.assertNotIn("--late-binding", cmd)
            self.assertEqual(cmd[cmd.index("--original-swf") + 1], reference)
            self.assertEqual(cmd[cmd.index("--link-avm2") + 1], "ffdec")
        for row in json.loads((self.out / "build.json").read_text()):
            self.assertEqual(row["buildMode"], "avm2-link")
            self.assertTrue(row["avm2Linked"])
            self.assertFalse(row["lateBinding"])
            self.assertEqual(row["originalSwf"], str(reference))

    def test_method_fidelity_requires_reference_and_records_exact_sites(self):
        with self.assertRaises(ValueError):
            build(self.source, self.out, self.base, link_avm2="ffdec", preserve=["p:A.f"])
        with patch("verify_doabc.subprocess.run") as compiler:
            build(self.source, self.out, self.base, link_avm2="ffdec",
                  original_swf=self.base / "orig.swf", preserve=["p:A.f", ":Common.g"])
        for call in compiler.call_args_list:
            args = call.args[0]
            self.assertEqual([args[i+1] for i, arg in enumerate(args) if arg == "--preserve-method"],
                             ["p:A.f", ":Common.g"])
        for row in json.loads((self.out / "build.json").read_text()):
            self.assertEqual(row["buildMode"], "method-fidelity")
            self.assertEqual(row["preservedMethods"], ["p:A.f", ":Common.g"])

    def test_reference_without_linker_rejected(self):
        with self.assertRaises(ValueError):
            build(self.source, self.out, self.base, original_swf=self.base / "original.swf")
        self.assertFalse(self.out.exists())

    def test_both_implementations_get_shared_files_and_package_dirs(self):
        compiled = []

        def run(cmd, check):
            self.assertTrue(check)
            root = cmd[3]
            self.assertIn("--check-all", cmd)
            self.assertEqual(cmd[cmd.index("--source-path") + 1], root)
            self.assertTrue((root / "p/empty").is_dir())
            self.assertEqual((root / "Common.as").read_text(), "// tag 2")
            compiled.append((root / "p/A.as").read_text())

        with patch("verify_doabc.subprocess.run", side_effect=run):
            build(self.source, self.out, self.base)
        self.assertEqual(compiled, ["// tag 1", "// tag 3"])
        reports = json.loads((self.out / "build.json").read_text())
        self.assertEqual([v["tagIndex"] for v in reports], [1, 3])
        for row in reports:
            self.assertEqual(row["buildMode"], "separate-implementation")
            tag = row["tagIndex"]
            root, = row["compilerRoots"]
            self.assertEqual(set(row["sourceBindings"]), set(row["sources"]))
            self.assertEqual((self.out / root / "p/A.as").read_text(), f"// tag {tag}")
            self.assertEqual((self.out / root / "Common.as").read_text(), "// tag 2")
            self.assertTrue((self.out / root / "p/empty").is_dir())
            self.assertEqual(row["sourceBindings"][f"doabc/{tag:06}/src/p/A.as"], root + "/p/A.as")

    def test_both_variants_can_contain_a_folded_package_and_class(self):
        self.manifest["roots"][1]["files"] = ["UI/Main.as", "UI/Other.as", "A.as", "a_2.as"]
        folder = self.source / self.manifest["roots"][1]["sourceRoot"]
        (folder / "Common.as").unlink()
        (folder / "UI").mkdir()
        for path, pkg, name in [("UI/Main.as", "UI", "Main"), ("UI/Other.as", "ui", "Other"),
                                ("A.as", "", "A"), ("a_2.as", "", "a")]:
            (folder / path).write_text(f"package {pkg}\n{{\n   public class {name} {{}}\n}}")
        self.save()
        with patch("verify_doabc.subprocess.run"):
            build(self.source, self.out, self.base)
        for row in json.loads((self.out / "build.json").read_text()):
            self.assertEqual(len(row["compilerRoots"]), 2)
            self.assertEqual(len(row["sourceBindings"]), 5)
            for original, disk in row["sourceBindings"].items():
                self.assertEqual((self.source / original).read_bytes(), (self.out / disk).read_bytes())
            self.assertTrue(any(p.endswith("/ui/Other.as") for p in row["sourceBindings"].values()))
            self.assertTrue(any(p.endswith("/a.as") for p in row["sourceBindings"].values()))

    def test_failure_does_not_publish_first_variant(self):
        with patch("verify_doabc.subprocess.run", side_effect=[None, OSError("failure")]):
            with self.assertRaises(OSError):
                build(self.source, self.out, self.base)
        self.assertFalse(self.out.exists())

    def test_incomplete_manifest_and_missing_files_are_rejected(self):
        self.manifest["duplicatePaths"].clear()
        self.save()
        with self.assertRaises(ValueError):
            list(plans(self.source))
        self.manifest["duplicatePaths"]["p/A.as"] = [1, 3]
        self.save()
        (self.source / "doabc/000002/src/Common.as").unlink()
        with self.assertRaises(ValueError):
            list(plans(self.source))

    def test_manifest_cannot_escape_staging_or_overwrite_a_file(self):
        for name in ["../A.as", "p/../A.as", "C:/A.as", r"p\A.as", "/A.as", "p//A.as", "con.as"]:
            with self.subTest(name=name), self.assertRaises(ValueError):
                relative(name)
        self.manifest["roots"][0]["originalPaths"]["p/A.as"] = "../A.as"
        self.save()
        with self.assertRaises(ValueError):
            list(plans(self.source))
