"""Regenerate the bundled UI font with fonttools 4.64.0. Not required for builds."""
from pathlib import Path

from fontTools import subset
from fontTools.ttLib import TTFont

root = Path(__file__).resolve().parent
font = TTFont(root / "NotoSans-Regular.ttf", recalcTimestamp=False)
cmap = font.getBestCmap()
# Latin, combining marks, Greek, Cyrillic, Vietnamese, punctuation and currency.
ranges = [(0, 0x024F), (0x0300, 0x052F), (0x1E00, 0x1EFF), (0x2000, 0x22FF)]
keep = {code for code in cmap if any(lo <= code <= hi for lo, hi in ranges)}
shared = root.parent / "crates/app/src"
sources = [*sorted((root / "src").glob("*.rs")), shared / "shared_ui.rs", shared / "widgets.rs"]
for source in sources:
    keep.update(ord(c) for c in source.read_text(encoding="utf-8") if ord(c) in cmap)

options = subset.Options()
options.layout_features = ["*"]
options.name_IDs = ["*"]
options.name_languages = ["*"]
subsetter = subset.Subsetter(options)
subsetter.populate(unicodes=keep)
subsetter.subset(font)
output = root / "NotoSans-UI.ttf"
font.save(output)
assert set(TTFont(output).getBestCmap()) == keep
print(f"{len(keep)} code points, {output.stat().st_size} bytes")
