# MDL files

This documents the known puppet-model layouts read by [PuppetParser.cpp](../../../src/WallpaperEngine/Data/Parsers/PuppetParser.cpp) and the Rust [MDL input parser](../../../crates/scene/src/input/mdl.rs). It is not a complete specification of Wallpaper Engine models. Supported markers are `MDLV0013/0021/0023`, `MDLS0001/0003` and `MDLA0001/0006`. MDLV0017/0019 remain unsupported; issues #626 and #669 are unresolved.

All numeric fields are little-endian; floats are IEEE 754 binary32. Markers occupy nine bytes: parsers compare the first eight ASCII bytes and consume, but do not validate, byte nine. Strings below are NUL-terminated byte strings. Section-offset fields are read but not used for navigation.

## Mesh (MDLV)

The prefix before the mesh varies. Starting at file offset 9, the parsers scan bytewise before the first `MDLS` marker (or EOF) for this block:

| Field | Representation |
| --- | --- |
| Section offset | u32, ignored |
| Vertex payload length | u32 bytes, nonzero and divisible by the version's stride |
| Vertices | Vertex payload |
| Index payload length | u32 bytes, nonzero and divisible by 6 |
| Triangle indices | u16 values, each less than the vertex count |

Payloads must fit within the mesh region. The first candidate satisfying these structural checks is decoded; there is no fixed JSON/header prefix layout.

| Vertex field | MDLV0013 offset | MDLV0021/0023 offset | Representation |
| --- | --- | --- | --- |
| Position | 0 | 0 | 3 floats |
| Opaque bytes | — | 12 | 28 bytes |
| Bone indices | 12 | 40 | 4 u32 |
| Bone weights | 28 | 56 | 4 floats |
| UV | 44 | 72 | 2 floats |
| Total stride | 52 | 80 | Bytes |

Weights are retained without normalization. Rust rejects negative weights and nonfinite decoded floats. A nonzero-weight bone index outside the parsed skeleton invalidates the optional rig.

## Skeleton (MDLS)

After the marker come a u32 section offset and a u32 bone count (1–256). Each bone contains, in order:

| Field | Representation |
| --- | --- |
| Name | NUL-terminated bytes |
| Flags | u32 |
| Parent | i32: -1 for root, otherwise an earlier bone index |
| Matrix length | u32, must be 64 |
| Local bind matrix | 16 floats, column-major |
| MDLS0001 suffix | One opaque separator byte |
| MDLS0003 suffix | NUL-terminated metadata, treated as opaque bytes by Rust |

World bind matrices are `parent_world * local`, or `local` for a root. The inverse world bind matrix is derived from this hierarchy. Rust requires finite, invertible world matrices and finite inverses. Names, flags and metadata are retained without assigning additional semantics.

## Animation (MDLA)

After the skeleton, parsers scan for `MDLA`. Its marker is followed by a u32 section offset and a u32 clip count (at most 64). Each clip contains:

1. u32 ID, u32 flags, NUL-terminated name and NUL-terminated mode.
2. Float FPS, u32 last-frame value, one opaque u32, then u32 track count equal to the skeleton's bone count.
3. For each bone, an ignored u32 track offset and u32 payload length, followed by frames. Each frame is 36 bytes: position, rotation and scale, each three floats.

A mode exactly equal to `loop` enables looping. Finite FPS values at or below zero become 30. Track payload lengths must be divisible by 36. A clip is retained only when all tracks have the same nonzero frame count; inconsistent or empty clips are skipped without discarding later clips. Between clips, consume four opaque bytes for MDLA0001 or 35 for MDLA0006; no such suffix is required after the last clip. Parsing does not evaluate animation or skinning.

## Rust validation and ownership

`RawMdl::parse` retains the remaining standalone input bytes. `validate` returns owned mesh, bones and clips while preserving that source, absolute mesh offsets, and name/metadata byte ranges. Opaque prefixes, padding and unknown fields remain available in the source.

The rig is optional: absent MDLS or MDLA produces mesh only, including when a skeleton was parsed before discovering that MDLA is absent. Semantic rig errors, including unsupported rig versions, produce mesh only with `rig_diagnostic`. Bounds, I/O, cancellation, configured-limit and allocation failures propagate as errors. This deliberately differs from C++, which catches rig `runtime_error` broadly. After a semantic rig error, remaining opaque bytes are not validated.

Input size, output allocation requests, vertex/index/frame counts, string lengths and scan work have explicit limits. `ReadBudget` accounts for cumulative input bytes; it is not a live-heap budget. Raw input and decoded output coexist, and integration must account for both. This parser does not yet supply Scene AST, animation evaluation, a native adapter or replacement of the C++ parser.

The [validation record](../../rewrite/VALIDATION.md#p3--入力基盤2026-11-13) separates fixture/oracle agreement from product acceptance.
