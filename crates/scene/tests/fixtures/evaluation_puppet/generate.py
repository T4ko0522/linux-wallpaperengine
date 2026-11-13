"""Generate two small MDLV0013 fixtures for the native and Rust evaluators."""
from pathlib import Path
import struct

ROOT = Path(__file__).resolve().parent


def fixture(with_rig):
    data = bytearray()

    def string(value):
        data.extend(value.encode("ascii") + b"\0")

    def u32(*values):
        data.extend(struct.pack("<" + "I" * len(values), *values))

    def floats(*values):
        data.extend(struct.pack("<" + "f" * len(values), *values))

    string("MDLV0013")
    vertices = [
        ((1, 2, 3), (0, 1, 0, 0), (2, 3, 0, 0)),
        ((-3, 4, 7), (1, 0, 0, 0), (5, 0, 0, 0)),
        ((8, -1, 2), (0, 1, 0, 0), (0, 0, 0, 0)),
    ]
    u32(0, len(vertices) * 52)
    for position, indices, weights in vertices:
        floats(*position)
        u32(*indices)
        floats(*weights, 0.25, 0.75)
    u32(6)
    data.extend(struct.pack("<3H", 0, 1, 2))
    if not with_rig:
        return data

    string("MDLS0001")
    u32(0, 2)
    root = (-2, 0, 0, 0, 0, 3, 0, 0, 0, 0, 4, 0, 4, -2, 1, 1)
    child = (1, 0, 0, 0, 0, 0.5, 0, 0, 0, 0, 2, 0, -1, 1, 3, 1)
    for name, parent, matrix in (("root", 0xffffffff, root), ("child", 0, child)):
        string(name)
        u32(0, parent, 64)
        floats(*matrix)
        data.append(0)

    # Keyframes contain position XYZ, Euler XYZ, and scale XYZ.
    # Clip 8 crosses ±π and has zero and negative reference scale axes.
    # The final clip deliberately reuses id 7 and has distinct motion.
    clips = [
        (7, "loop", [
            [(4,-2,1, 0,0,0, -2,3,4), (8,1,2, 0.25,-0.5,1, -1,2,3), (2,4,3, -0.5,0.25,2, -3,4,2)],
            [(-1,1,3, 0,0,0, 1,0.5,2), (2,-3,4, -0.25,0.5,0.7, 2,1,1), (4,5,2, 0.7,0.5,-1, 1,3,1)],
        ]),
        (8, "once", [
            [(4,-2,1, 0,0,3, 0,-2,1), (2,7,0, 0,0,-3, 9,-4,2), (8,2,5, 0.7,0.4,-2.5, 4,0,3)],
            [(1,2,3, 0,0,0, 1e-7,1,-1), (0,5,2, 0.8,-0.2,0.5, 3,4,-2), (1,2,6, -0.4,1,0.8, 4,1,-3)],
        ]),
        (9, "once", [
            [(7,1,3, 1,0.25,-0.5, -1,2,5)],
            [(2,4,-1, 0.2,0.75,0.25, 2,2,1)],
        ]),
        (7, "loop", [
            [(55,0,0, 0,0,0, 1,1,1), (55,0,0, 0,0,0, 1,1,1)],
            [(20,0,0, 0,0,0, 1,1,1), (20,0,0, 0,0,0, 1,1,1)],
        ]),
    ]
    string("MDLA0001")
    u32(0, len(clips))
    for clip_id, mode, tracks in clips:
        u32(clip_id, 0)
        string("evaluation")
        string(mode)
        floats(2)
        u32(len(tracks[0]) - 1, 0, len(tracks))
        for frames in tracks:
            u32(0, len(frames) * 36)
            for frame in frames:
                floats(*frame)
        u32(0)
    return data


if __name__ == "__main__":
    (ROOT / "layered.mdl").write_bytes(fixture(with_rig=True))
    (ROOT / "mesh-only.mdl").write_bytes(fixture(with_rig=False))
