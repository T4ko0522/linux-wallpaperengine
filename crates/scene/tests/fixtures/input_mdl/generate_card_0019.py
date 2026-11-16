#!/usr/bin/env python3
"""Re-encode the repository's puppet-effects card in the observed MDLV0019 layout."""
from pathlib import Path
import struct


def convert(source):
    skeleton = source.index(b'MDLS0003\0')
    animation = source.index(b'MDLA0006\0')
    mask = struct.pack('<I', 0x0180000f)
    mesh = (
        b'MDLV0019\0' + mask + struct.pack('<II', 1, 1)
        + b'materials/card.json\0' + bytes(28) + mask + source[13:skeleton]
    )
    # Preserve the existing single bone and use an empty MDLS0002 tail.
    rig = source[skeleton + 13:animation] + bytes(13)
    animation_offset = len(mesh) + 13 + len(rig)
    data = mesh + b'MDLS0002\0' + struct.pack('<I', animation_offset) + rig

    position = animation + 17
    clips = bytearray()
    for _ in range(2):
        start = position
        position += 8
        for _ in range(2):  # Name and playback mode.
            position = source.index(0, position) + 1
        position += 16
        track_bytes = struct.unpack_from('<I', source, position + 4)[0]
        position += 8 + track_bytes
        clips.extend(source[start:position] + bytes(34))
        position += 35

    end = len(data) + 17 + len(clips)
    return data + b'MDLA0005\0' + struct.pack('<II', end, 2) + clips + b'\0'


if __name__ == '__main__':
    root = Path(__file__).resolve().parents[5]
    source = root / 'tests/rewrite/fixtures/puppet-effects/models/card.mdl'
    Path(__file__).with_name('card-0019.mdl').write_bytes(convert(source.read_bytes()))
