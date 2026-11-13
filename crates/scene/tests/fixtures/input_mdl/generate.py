#!/usr/bin/env python3
"""Reproduce PuppetWarp.cpp's mesh/rig/animation fixture and a transformed rig."""
from pathlib import Path
import itertools
import struct

ROOT = Path(__file__).resolve().parent

def fixture(mesh_version, skeleton_version, animation_version, transformed=False):
    data = bytearray()
    def string(value):
        data.extend(value.encode('ascii') + b'\0')
    def u32(value):
        data.extend(struct.pack('<I', value))
    def floats(*values):
        data.extend(struct.pack('<' + 'f' * len(values), *values))
    string('MDLV' + mesh_version)
    compact = mesh_version == '0013'
    stride = 52 if compact else 80
    u32(0)
    u32(3 * stride)
    for i in range(3):
        floats(i, 2.0, 0.0)
        if not compact:
            data.extend(bytes(28))
        for value in (1, 0, 0, 0):
            u32(value)
        floats(1.0, 0.0, 0.0, 0.0, 0.5, 0.75)
    u32(6)
    data.extend(struct.pack('<3H', 0, 1, 2))
    string('MDLS' + skeleton_version)
    u32(0)
    u32(2)
    identity = (1, 0, 0, 0, 0, 1, 0, 0, 0, 0, 1, 0, 0, 0, 0, 1)
    # Column-major: root 90 degree rotation, nonuniform scale and translation;
    # child independent nonuniform scale and translation.
    root = (0, 2, 0, 0, -3, 0, 0, 0, 0, 0, 4, 0, 5, 6, 7, 1)
    child = (2, 0, 0, 0, 0, 0.5, 0, 0, 0, 0, 1, 0, 1, 2, 3, 1)
    for i in range(2):
        string(('root', 'child')[i])
        u32(0)
        u32(0xffffffff if i == 0 else 0)
        u32(64)
        floats(*((root, child)[i] if transformed else identity))
        string('{"bone":"metadata"}' if skeleton_version == '0003' else '')
    string('MDLA' + animation_version)
    u32(0)
    u32(2)
    for clip_id in (7, 256):
        u32(clip_id)
        u32(0)
        string('animation')
        string('loop')
        floats(2.0)
        u32(1)
        u32(0)
        u32(2)
        for _ in range(2):
            u32(0)
            u32(72)
            for frame in range(2):
                floats(0 if frame == 0 else 4, 0, 0, 0, 0, 0, 1, 1, 1)
        data.extend(bytes(35 if animation_version == '0006' else 4))
    return bytes(data)

def main():
    for mesh, skeleton, animation in itertools.product(('0013', '0021', '0023'), ('0001', '0003'), ('0001', '0006')):
        (ROOT / f'{mesh}-{skeleton}-{animation}.mdl').write_bytes(fixture(mesh, skeleton, animation))
    (ROOT / 'transformed.mdl').write_bytes(fixture('0021', '0003', '0006', True))

if __name__ == '__main__':
    main()
