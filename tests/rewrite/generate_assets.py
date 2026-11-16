#!/usr/bin/env python3
"""Recreate the textures, mesh, and font for the synthetic scene fixtures."""

from pathlib import Path
from struct import pack


FIXTURES = Path(__file__).resolve().parent / "fixtures"
ORANGE = bytes((224, 80, 32, 255))
TEAL = bytes((32, 184, 144, 255))


def texture(row, height):
    width = len(row) // 4
    pixels = row * height
    rgba8888, flags = 0, 0
    return (
        b"TEXV0005\0TEXI0001\0"
        + pack("<7I", rgba8888, flags, width, height, width, height, 0)
        + b"TEXB0001\0"
        + pack("<5I", 1, 1, width, height, len(pixels))  # One image and one mipmap.
        + pixels
    )


def puppet():
    # The quad samples only the left half of the card. Each vertex uses the root bone.
    corners = [(-12, -12, 0, 0), (12, -12, 0.5, 0), (12, 12, 0.5, 1), (-12, 12, 0, 1)]
    vertices = b"".join(
        pack("<3f28x4I4f2f", x, y, 0, 0, 0, 0, 0, 1, 0, 0, 0, u, v)
        for x, y, u, v in corners
    )
    indices = pack("<6H", 0, 2, 1, 0, 3, 2)
    mesh = b"MDLV0021\0" + pack("<2I", 0, len(vertices)) + vertices + pack("<I", len(indices)) + indices

    identity = (1, 0, 0, 0, 0, 1, 0, 0, 0, 0, 1, 0, 0, 0, 0, 1)
    root = b"root\0" + pack("<3I16f", 0, 0xFFFFFFFF, 64, *identity) + b"{}\0"
    skeleton = b"MDLS0003\0" + pack("<2I", 0, 1) + root

    # Each clip keeps the same translation in both keys. At 50% blend each,
    # the first layer moves 20 pixels and the second brings the total to 32.
    animation = b"MDLA0006\0" + pack("<2I", 0, 2)
    for clip_id, translation in [(7, 40), (256, 44)]:
        key = pack("<9f", translation, 0, 0, 0, 0, 0, 1, 1, 1)
        track = pack("<2I", 0, 2 * len(key)) + key * 2
        animation += pack("<2I", clip_id, 0) + b"slide\0loop\0" + pack("<f3I", 2, 1, 0, 1) + track + bytes(35)
    return mesh + skeleton + animation


def write_font(path):
    from fontTools.fontBuilder import FontBuilder
    from fontTools.pens.ttGlyphPen import TTGlyphPen

    em = 1024
    pen = TTGlyphPen(None)
    empty = pen.glyph()
    # At 16 ppem this is a 16x16 F with strokes four pixels thick.
    pen.moveTo((0, 0))
    for corner in [(0, 1024), (1024, 1024), (1024, 768), (256, 768),
                   (256, 512), (768, 512), (768, 256), (256, 256), (256, 0)]:
        pen.lineTo(corner)
    pen.closePath()

    builder = FontBuilder(em, isTTF=True)
    builder.setupGlyphOrder([".notdef", "F"])
    builder.setupCharacterMap({ord("F"): "F", 0x811A: "F"})
    builder.setupGlyf({".notdef": empty, "F": pen.glyph()})
    builder.setupHorizontalMetrics({".notdef": (em, 0), "F": (em, 0)})
    builder.setupHorizontalHeader(ascent=em, descent=0)
    builder.setupNameTable({"familyName": "Rewrite Fixture", "styleName": "Regular"})
    builder.setupOS2(sTypoAscender=em, sTypoDescender=0, usWinAscent=em, usWinDescent=0)
    builder.setupPost()
    builder.font.recalcTimestamp = False
    builder.font["head"].created = builder.font["head"].modified = 2082844800  # 1970-01-01 UTC
    builder.save(path)


def main():
    (FIXTURES / "authored-size/materials/rectangle.tex").write_bytes(texture(ORANGE * 8, 4))
    (FIXTURES / "puppet-effects/materials/stripes.tex").write_bytes(texture(ORANGE * 4 + TEAL * 4, 4))
    (FIXTURES / "puppet-effects/models/card.mdl").write_bytes(puppet())
    write_font(FIXTURES / "parented-text/materials/fonts/fixture.ttf")


if __name__ == "__main__":
    main()
