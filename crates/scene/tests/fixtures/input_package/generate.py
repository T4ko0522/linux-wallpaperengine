#!/usr/bin/env python3
"""Generate the repository-authored PKG compatibility fixture (no external assets)."""
from pathlib import Path
import struct
u32 = lambda value: struct.pack('<I', value)
entries = [(b'a', 2, 3), (b'a', 5, 3), (b'dir/b', 0, 2)]
output = u32(8) + b'PKGVtest' + u32(len(entries))
for name, offset, size in entries:
    output += u32(len(name)) + name + u32(offset) + u32(size)
output += b'BConeTWO'
Path(__file__).with_name('minimal.pkg').write_bytes(output)
# These names are PKG lookup keys, not paths to open on the host filesystem.
raw_entries = entries + [(name, 0, 0) for name in (b'./unused', b'../unused', b'/unused', b'', b'x\0y', b'\xff')]
output = u32(8) + b'PKGVtest' + u32(len(raw_entries))
for name, offset, size in raw_entries:
    output += u32(len(name)) + name + u32(offset) + u32(size)
output += b'BConeTWO'
Path(__file__).with_name('raw-names.pkg').write_bytes(output)
