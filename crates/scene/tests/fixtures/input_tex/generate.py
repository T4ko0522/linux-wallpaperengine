"""Generate synthetic TEX inputs for the C++ parser comparison."""

import argparse
import ctypes
import ctypes.util
from pathlib import Path
import struct
import zlib


UNKNOWN = 0xFFFFFFFF


def u32(*values):
    return struct.pack(f"<{len(values)}I", *values)


def magic(kind, version):
    return f"TEX{kind}{version:04d}\0".encode("ascii")


def lz4_compressor(path):
    lz4 = ctypes.CDLL(path)
    bound = lz4.LZ4_compressBound
    bound.argtypes = (ctypes.c_int,)
    bound.restype = ctypes.c_int
    compress = lz4.LZ4_compress_default
    compress.argtypes = (
        ctypes.c_char_p,
        ctypes.POINTER(ctypes.c_char),
        ctypes.c_int,
        ctypes.c_int,
    )
    compress.restype = ctypes.c_int

    def block(data):
        output = ctypes.create_string_buffer(bound(len(data)))
        size = compress(data, output, len(data), len(output))
        if size == 0:
            raise RuntimeError("liblz4 failed to compress fixture")
        return output.raw[:size]

    return block


def mip(version, width, height, data, *, compress=None, metadata=b""):
    header = b""
    if version == 4:
        header = u32(11, 22) + metadata + b"\0" + u32(33)
    header += u32(width, height)
    stored = compress(data) if compress else data
    if version > 1:
        # The expansion length of an uncompressed mip is taken from stored_size.
        header += u32(int(compress is not None), len(data) if compress else 0)
    return header + u32(len(stored)) + stored


def tex(
    version, images, *, width=8, height=4, dimensions=None, fmt=9, flags=0,
    fif=UNKNOWN, video=0, animation=b"",
):
    dimensions = dimensions or (width, height)
    result = magic("V", 5) + magic("I", 1)
    result += u32(fmt, flags, *dimensions, width, height, 0)
    result += magic("B", version) + u32(len(images))
    if version >= 3:
        result += u32(fif)
    if version == 4:
        result += u32(video)
    for mipmaps in images:
        result += u32(len(mipmaps)) + b"".join(mipmaps)
    return result + animation


def animation(version, frames, gif_size=None):
    header = magic("S", version) + u32(len(frames))
    if version == 3:
        header += u32(*gif_size)
    layout = "<If6I" if version == 1 else "<I7f"
    return header + b"".join(struct.pack(layout, *frame) for frame in frames)


def png():
    def chunk(kind, payload):
        return (struct.pack(">I", len(payload)) + kind + payload
                + struct.pack(">I", zlib.crc32(kind + payload)))

    return (
        b"\x89PNG\r\n\x1a\n"
        + chunk(b"IHDR", struct.pack(">IIBBBBB", 2, 2, 8, 0, 0, 0, 0))
        + chunk(b"IDAT", zlib.compress(b"\0\x15\xe0\0\x42\x7f"))
        + chunk(b"IEND", b"")
    )


def fixtures(compress):
    rows = bytes(range(8)) * 4
    images = [[mip(1, 8, 4, rows)], [mip(1, 8, 4, rows[::-1])]]
    return {
        "b1-raw.tex": tex(
            1, [[mip(1, 8, 4, rows)]], width=6, height=3, dimensions=(8, 4), flags=3,
        ),
        "b2-mixed.tex": tex(2, [
            [mip(2, 8, 4, rows, compress=compress), mip(2, 4, 2, b"smaller!")],
            [mip(2, 8, 4, rows[::-1]), mip(2, 4, 2, b"AB" * 4, compress=compress)],
        ]),
        "b3-png.tex": tex(
            3, [[mip(3, 2, 2, png(), compress=compress)]],
            width=2, height=2, fmt=UNKNOWN, fif=13,
        ),
        # A B4 header with PNG uses the B3 mip layout in the current parser.
        "b4-png.tex": tex(
            4, [[mip(3, 2, 2, png())]], width=2, height=2, fmt=UNKNOWN, fif=13,
        ),
        # The payload is only an ftyp box. This fixture tests TEX container reading.
        "b4-mp4.tex": tex(
            4, [[mip(4, 8, 4, b"\x00\x00\x00\x10ftypmp42\x00\x00\x00\x00",
                     metadata=b'{"source":"synthetic","frameRate":30}')]],
            fmt=UNKNOWN, flags=32, video=1,
        ),
        # FIF_WEBP and FIF_MP4 share code 35. B4 uses the extended layout even
        # without the MP4 flag. The payload is a synthetic marker.
        "b4-webp.tex": tex(
            4, [[mip(4, 8, 4, b"RIFF\x04\x00\x00\x00WEBP", metadata=b"{}")]],
            fmt=UNKNOWN, fif=35,
        ),
        "s1.tex": tex(1, images, flags=4, animation=animation(1, [
            (0, 0.125, 0, 0, 4, 123, 456, 2),
            (1, 0.25, 4, 2, 4, 789, 321, 2),
        ])),
        "s2.tex": tex(1, images, flags=4, animation=animation(2, [
            (0, 0.25, 0.5, 0.25, 3.5, -0.25, 0.75, 2.5),
            (1, 0.375, 3.75, 1.5, 3.5, -0.25, 0.75, 2.5),
        ])),
        "s3.tex": tex(1, images, flags=4, animation=animation(3, [
            (0, 0.5, 0, 0, 8, 0, 0, 4),
            (1, 0.25, 0, 0, 8, 0, 0, 4),
        ], gif_size=(6, 3))),
        "s3-empty.tex": tex(
            1, images, flags=4, animation=animation(3, [], gif_size=(6, 3)),
        ),
    }


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--lz4", default=ctypes.util.find_library("lz4"))
    parser.add_argument("--output", type=Path, default=Path(__file__).resolve().parent)
    args = parser.parse_args()
    if args.lz4 is None:
        parser.error("liblz4 was not found. Pass its shared library path via --lz4.")
    args.output.mkdir(parents=True, exist_ok=True)
    for name, data in fixtures(lz4_compressor(args.lz4)).items():
        (args.output / name).write_bytes(data)


if __name__ == "__main__":
    main()
