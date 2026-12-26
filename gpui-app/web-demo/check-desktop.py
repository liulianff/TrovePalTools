"""Check the desktop renderer used as the browser reference. No desktop launch."""
import argparse
import hashlib
import json
from pathlib import Path

root = Path(__file__).resolve().parent
src = root.parent / "crates/app/src"
parser = argparse.ArgumentParser()
parser.add_argument("--shots", type=Path, help="directory with after-*.png from the isolated Windows fixture")
parser.add_argument("--scaled", type=Path, help="directory with the updated-state DPI and navigation captures")
args = parser.parse_args()
baseline = json.loads((root / "desktop-baseline.json").read_text())
changed = []
for name, digest in baseline["source"].items():
    data = (src / name).read_bytes().replace(b"\r\n", b"\n")
    if hashlib.sha256(data).hexdigest() != digest:
        changed.append(name)
count = 0
for directory, key in ((args.shots, "captures"), (args.scaled, "scaled")):
    if not directory:
        continue
    from PIL import Image

    for name, digest in baseline[key].items():
        count += 1
        with Image.open(directory / ("after-" + name)) as image:
            if hashlib.sha256(image.convert("RGB").tobytes()).hexdigest() != digest:
                changed.append(name)
if changed:
    raise SystemExit("Desktop reference changed. Review native captures before updating baseline: " + ", ".join(changed))
print("Desktop reference matched", len(baseline["source"]), "sources and",
      count, "captures")
