"""Checks for the Compc source layout and catalog checks."""
import os
from pathlib import Path
import subprocess
import sys
from tempfile import TemporaryDirectory
import unittest

import zipfile

from verify_compc import avm2_inputs, layout_definitions, indexed_sources, check_assets, flex_inputs


class LayoutTests(unittest.TestCase):
    def test_sdk_resources_must_survive_staging_and_linking(self):
        with TemporaryDirectory() as tmp:
            root = Path(tmp)
            projects = root / "frameworks/projects/framework"
            icon = projects / "src/ui/View.png"
            bundle = projects / "bundles/en_US/core.properties"
            source = root / "export"
            for path in (icon.parent, bundle.parent, source / "ui"):
                path.mkdir(parents=True)
            icon.write_bytes(b"icon")
            bundle.write_bytes(b"test=OK")
            (source / "ui/View.as").write_text('[ResourceBundle("core")]\n[IconFile("View.png")]')
            assets = {}
            staged, _ = flex_inputs(source, root, "en_US", root, assets)
            self.assertEqual((staged / "ui/View.png").read_bytes(), b"icon")
            self.assertFalse((source / "ui/View.png").exists())
            self.assertEqual(set(assets), {"ui/View.png", "locale/en_US/core.properties"})
            for value in [b"icon", b"changed", None]:
                with zipfile.ZipFile(root / "lib.swc", "w") as z:
                    z.write(bundle, "locale/en_US/core.properties")
                    if value:
                        z.writestr("ui/View.png", value)
                with zipfile.ZipFile(root / "lib.swc") as z:
                    if value == b"icon":
                        check_assets(z, assets)
                    else:
                        with self.assertRaises(ValueError):
                            check_assets(z, assets)

    def test_preserves_case_of_both_symbols_and_merged_packages(self):
        with TemporaryDirectory() as tmp:
            root = Path(tmp)
            for path, pkg, name in [
                ("Gauge", "", "Gauge"), ("gauge_2", "", "gauge"),
                ("UI/Foo", "ui", "Foo"), ("UI/Bar", "UI", "Bar"),
            ]:
                target = root / (path + ".as")
                target.parent.mkdir(exist_ok=True)
                target.write_text(f"package {pkg}\n{{\n   public dynamic class {name} {{}}\n}}")
            self.assertEqual(layout_definitions(root), ({"Gauge", "gauge", "ui:Foo"}, set(), {"Gauge", "gauge", "ui:Foo", "UI:Bar"}))

    def test_indexed_roots_split_folded_prefixes_without_editing_files(self):
        with TemporaryDirectory() as tmp:
            tree = Path(tmp) / "src"
            (tree / "UI/Views").mkdir(parents=True)
            (tree / "fl/stage/util").mkdir(parents=True)
            original = {
                "Gauge.as": ("", "Gauge"), "gauge_2.as": ("", "gauge"),
                "UI/Views/A.as": ("UI.Views", "A"), "UI/B.as": ("ui", "B"),
            }
            for path, (pkg, name) in original.items():
                (tree / path).write_text(f"package {pkg}\n{{\n   public class {name} {{}}\n}}")
            out = Path(tmp) / "roots"
            roots, files = indexed_sources(tree, out)
            self.assertEqual(len(roots), 2)
            for path, (pkg, name) in original.items():
                unit = files[Path(path)]
                self.assertEqual(unit.parts[1:], (*(pkg.split(".") if pkg else []), name + ".as"))
                self.assertEqual((out / unit).read_bytes(), (tree / path).read_bytes())
            self.assertTrue(any((r / "fl/stage/util").is_dir() for r in roots))

    def test_exact_duplicate_cannot_be_fixed_by_changing_filename(self):
        with TemporaryDirectory() as tmp:
            tree = Path(tmp) / "src"
            tree.mkdir()
            for path in ("Foo.as", "Foo_2.as"):
                (tree / path).write_text("package\n{\n   public class Foo {}\n}")
            with self.assertRaisesRegex(ValueError, "duplicate public definition"):
                indexed_sources(tree, Path(tmp) / "roots")

    def test_embedded_alias_requires_a_catalog_entry_without_changing_lookup(self):
        with TemporaryDirectory() as tmp:
            root = Path(tmp)
            (root / "A$minus1.as").write_text(
                "// Original AVM2 QName: A-1\npackage\n{\n   public class A$minus1 {}\n}")
            self.assertEqual(layout_definitions(root), (set(), {"A$minus1"}, {"A$minus1"}))


    def test_link_view_preserves_input_and_constructor(self):
        with TemporaryDirectory() as tmp:
            work = Path(tmp)
            root = work / "src"
            root.mkdir()
            path = root / "C.as"
            original = """package p
{
   import dep.Item;
   public class C
   {
      public function C()
      {
         super();
      }
      public function init() : *
      {
         super();
      }
      public function load() : void
      {
         var item:Item;
         for each(item in items)
         {
            item.show();
         }
      }
      public function value() : void
      {
         return 1;
      }
   }
}
"""
            path.write_text(original)
            view, sites = avm2_inputs(root, work, ["dep.Item"])
            self.assertEqual(path.read_text(), original)
            self.assertEqual(sites, {"p:C.init super", "p:C.load dep.Item", "p:C.value void"})
            staged = (view / "C.as").read_text()
            self.assertEqual(staged.count("super();"), 1)
            self.assertIn("(this as Object).__avm2_constructsuper0();", staged)
            self.assertIn("item = __avm2_coerce(item);", staged)
            self.assertIn("function value() : *", staged)

    def test_super_after_statement_retains_order_and_ignores_literal(self):
        with TemporaryDirectory() as tmp:
            work = Path(tmp)
            root = work / "src"
            root.mkdir()
            path = root / "C.as"
            path.write_text("""package
{
   public dynamic class C
   {
      public function repeat() : void
      {
         trace("super();");
         super();
         trace(2);
      }
   }
}
""")
            view, sites = avm2_inputs(root, work, [])
            self.assertEqual(sites, {":C.repeat super"})
            staged = (view / "C.as").read_text()
            self.assertIn('trace("super();");\n         this.__avm2_constructsuper0();\n         trace(2);', staged)
            path.write_text(path.read_text().replace("trace(2);", "super();"))
            with self.assertRaisesRegex(ValueError, "ambiguous constructsuper"):
                avm2_inputs(root, work, [])

    def test_method_fidelity_is_explicit_and_independent_of_marker_sites(self):
        with TemporaryDirectory() as tmp:
            work = Path(tmp)
            root = work / "src"
            root.mkdir()
            source = root / "C.as"
            source.write_text("package p { public class C {public function run():void {}} }")
            for names in [[], ["p:C.run", "p:C.run"], ["p:C"], ["C.run"]]:
                with self.assertRaises(ValueError):
                    avm2_inputs(root, work, [], preserve=names)
            view, sites = avm2_inputs(root, work, [], preserve=["p:C.run"])
            self.assertFalse(sites)
            self.assertEqual((view / "C.as").read_bytes(), source.read_bytes())

    @unittest.skipUnless(os.environ.get("SWF_ANIMATE") and os.environ.get("SWF_FFDEC_CLASSPATH"),
                         "requires Animate Compc and FFDec")
    def test_fidelity_imports_literals_missing_from_compiled_pool(self):
        with TemporaryDirectory() as tmp:
            work = Path(tmp)
            source = work / "src"
            source.mkdir()
            reference = work / "reference.swf"

            def compile_pair(value, name, *options):
                (source / "Pair.as").write_text("""
package {
   public class Pair {
      public var x:String;
      public function selected():void { x = "%s"; }
      public function read():String { return x; }
   }
}
""" % value)
                output = work / (name + ".swc")
                result = subprocess.run([
                    sys.executable, "-B", Path(__file__).with_name("verify_compc.py"),
                    source, output, "--animate", os.environ["SWF_ANIMATE"], *options,
                ], capture_output=True)
                return output, result

            initial, result = compile_pair("referenceOnly", "initial")
            self.assertEqual(result.returncode, 0, result.stderr)
            with zipfile.ZipFile(initial) as z:
                reference.write_bytes(z.read("library.swf"))
            flags = ["--link-avm2", os.environ["SWF_FFDEC_CLASSPATH"],
                     "--original-swf", reference, "--preserve-method"]
            linked, result = compile_pair("compiledOnly", "linked", *flags, ":Pair.selected")
            self.assertEqual(result.returncode, 0, result.stderr)
            self.assertIn(b"Verified method fidelity: :Pair.selected", result.stdout)
            with zipfile.ZipFile(linked) as z:
                self.assertIsNone(z.testzip())
            bad, result = compile_pair("compiledOnly", "bad", *flags, ":Pair.read")
            self.assertNotEqual(result.returncode, 0)
            self.assertIn(b"Unsupported signature", result.stderr)
            self.assertFalse(bad.exists())

    def test_existing_link_symbol_rejected(self):
        with TemporaryDirectory() as tmp:
            root = Path(tmp)
            (root / "C.as").write_text("var __avm2_coerce:Function;")
            with self.assertRaises(ValueError):
                avm2_inputs(root, root, [])


if __name__ == "__main__":
    unittest.main()
