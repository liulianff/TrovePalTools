"""Checks for the Compc source layout and catalog checks."""
from pathlib import Path
from tempfile import TemporaryDirectory
import unittest

import zipfile

from verify_compc import avm2_inputs, layout_definitions, check_assets, flex_inputs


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

    def test_existing_link_symbol_rejected(self):
        with TemporaryDirectory() as tmp:
            root = Path(tmp)
            (root / "C.as").write_text("var __avm2_coerce:Function;")
            with self.assertRaises(ValueError):
                avm2_inputs(root, root, [])


if __name__ == "__main__":
    unittest.main()
