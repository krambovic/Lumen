# Run with fonttools installed. Pass the fonts directory from
# https://github.com/microsoft/fluentui-system-icons (MIT, see LICENSE-Fluent.txt).
from pathlib import Path
import json
import sys

from fontTools import subset
from fontTools.ttLib import TTFont

assets = Path(__file__).resolve().parent
source = Path(sys.argv[1]) / "FluentSystemIcons-Filled"
font = TTFont(source.with_suffix(".ttf"))
names = json.loads(source.with_suffix(".json").read_bytes())
original = font.getBestCmap()
glyphs = {}
for line in (assets / "fluent-filled.txt").read_text().splitlines():
    code, name = line.split()
    variants = (f"ic_fluent_{name}_{size}_filled" for size in (16, 20, 24, 28, 32))
    glyphs[int(code, 16)] = original[next(names[key] for key in variants if key in names)]

# Keep the existing UI code points without claiming ordinary text or emoji.
for table in font["cmap"].tables:
    if table.isUnicode():
        table.cmap = glyphs.copy()
subsetter = subset.Subsetter()
subsetter.populate(unicodes=glyphs)
subsetter.subset(font)

# All buttons share an em-square slot. Align the ink, including asymmetric
# arrows, to the centre and keep equal optical padding at 14-20 px.
em = font["head"].unitsPerEm
for glyph_name in set(glyphs.values()):
    glyph = font["glyf"][glyph_name]
    assert not glyph.isComposite()
    width, height = glyph.xMax - glyph.xMin, glyph.yMax - glyph.yMin
    scale = em * 0.875 / max(width, height)
    cx = (glyph.xMax + glyph.xMin) / 2
    cy = (glyph.yMax + glyph.yMin) / 2
    for i, (x, y) in enumerate(glyph.coordinates):
        glyph.coordinates[i] = (round((x - cx) * scale + em / 2),
                                round((y - cy) * scale + em / 2))
    glyph.recalcBounds(font["glyf"])
    font["hmtx"][glyph_name] = (em, glyph.xMin)
font.recalcTimestamp = False
font.save(assets / "fluent-filled.ttf")
