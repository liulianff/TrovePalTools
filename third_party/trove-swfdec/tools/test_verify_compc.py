"""Checks for the Compc source layout and catalog checks."""
from pathlib import Path
from tempfile import TemporaryDirectory
import unittest

from verify_compc import layout_definitions


class LayoutTests(unittest.TestCase):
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


if __name__ == "__main__":
    unittest.main()
