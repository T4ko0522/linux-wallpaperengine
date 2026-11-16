# MDL files

The legacy layouts below are read by both [PuppetParser.cpp](../../../src/WallpaperEngine/Data/Parsers/PuppetParser.cpp) and the [Rust MDL input parser](../../../crates/scene/src/input/mdl.rs). Rust also reads the observed MDLV0014, MDLV0017 and MDLV0019 layouts and MDLS0004 with MDLA0006. Issues #626 and #669 remain unresolved.

Numbers are little-endian and floats are IEEE 754 binary32. Strings are NUL-terminated byte strings. The legacy parsers compare the first eight ASCII bytes of each marker and consume byte nine. Rust requires a NUL at byte nine for the additional layouts.

## Legacy mesh (MDLV0013/0021/0023)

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

## Legacy skeleton (MDLS0001/0003)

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

## Legacy animation (MDLA0001/0006)

After the skeleton, parsers scan for `MDLA`. Its marker is followed by a u32 section offset and a u32 clip count (at most 64). Each clip contains:

1. u32 ID, u32 flags, NUL-terminated name and NUL-terminated mode.
2. Float FPS, u32 last-frame value, one opaque u32, then u32 track count equal to the skeleton's bone count.
3. For each bone, an ignored u32 track offset and u32 payload length, followed by frames. Each frame is 36 bytes: position, rotation and scale, each three floats.

A mode exactly equal to `loop` enables looping. Finite FPS values at or below zero become 30. Track payload lengths must be divisible by 36. A clip is retained only when all tracks have the same nonzero frame count; inconsistent or empty clips are skipped without discarding later clips. Rust reads an event count in MDLA0001 after the main tracks. A legacy final clip may end before that count. The C++ reader skips 35 bytes between MDLA0006 clips. The Rust reader parses the MDLA0006 trailer, including the final clip when an explicit section end is present.

## Observed MDLV0014 layout

The Rust reader uses the early mask `0x01800009`, a single material and mesh, a NUL-terminated material name and a zero flags field. The vertex payload length follows immediately. Vertex records use the 52-byte layout in the legacy mesh table. The observed rig uses MDLS0002 and MDLA0002. Each clip ends with the counted float/string list described below.

## Observed MDLV0017 and MDLV0019 layouts

The Rust reader accepts a single material and mesh. After the marker it reads three u32 values (early mask, material count, mesh count), the material string, flags, an extra u32 when flag bit 1 is set, and six floats. The next u32 is the vertex mask. The two observed masks are `0x0000000f` (48 bytes, position at 0 and UV at 40) and `0x0180000f` (80 bytes, same vertex fields as MDLV0021/0023). Length-prefixed vertex and u16 triangle index buffers follow. Other masks need evidence for the field offsets.

The observed rig has MDLS0002 followed by MDLA0005. The MDLS0002 bone suffix is NUL-terminated, and flags in the skeleton tail determine the presence of per-bone arrays of 64, 76 and 4 bytes. The 64-byte entries are local reference matrices in bone order. Rust uses them for the initial layer pose and as the additive reference, and computes inverse bind matrices from the main bone records. Rust bounds each section using the u32 after its marker. In the observed files these offsets point to MDLA0005 and the final NUL, respectively. MDLA0005 uses the main tracks above with `last_frame + 1` keys per bone. The reader checks the trailing counts and flags for every clip, including the final clip. The final counted list stores a finite float and NUL-terminated string per record. The reader preserves these values while their playback semantics remain under investigation. Other unverified record layouts are rejected. The [binary analysis and sample values](../../rewrite/VALIDATION.md#wallpaper-engine-本体の-mdl-読込分岐2026-11-14) identify the tested build and layouts.

## Observed MDLS0004 and MDLA0006 layouts

MDLS0004 starts with the same bone records as MDLS0003. A u16 count after the bones gives the number of auxiliary records. Each starts with a NUL-terminated name followed by a u32 reference key, a u32 kind and a 64-byte matrix. Rust retains the name range, both values and the matrix. The section offset bounds these records and identifies the next section or the file terminator.

In MDLA0006 the auxiliary tracks follow the main bone tracks in every clip. Each has a u32 flag field and a u32 byte length followed by `last_frame + 1` packed 36-byte keys. Tracks follow the order of the skeleton auxiliary elements. Rust retains each track's source range and decodes the position, rotation and scale keys. The clip trailer follows the tracks. With zero optional flags, it occupies 35 bytes before any float/string records. When the section end is explicit, the reader checks the trailer of the last clip and stops at that boundary. The purpose of the auxiliary tracks in pose evaluation remains under investigation.

## Rust validation and ownership

`RawMdl::parse` retains the remaining standalone input bytes. `validate` returns owned mesh, bones and clips while preserving that source, absolute mesh offsets, and name/metadata byte ranges. Opaque prefixes, padding and unknown fields remain available in the source.

For legacy layouts, absent MDLS or MDLA produces a mesh-only result. Semantic rig errors produce mesh only with `rig_diagnostic`. For MDLV0014/0017/0019, a rig is optional, but an invalid or unsupported rig rejects the model. Bounds, I/O, cancellation, configured-limit and allocation failures propagate as errors.

Input size, output allocation requests, vertex/index/frame counts, string lengths and scan work have explicit limits. `ReadBudget` accounts for cumulative input bytes. Raw input and decoded output coexist.

The [validation record](../../rewrite/VALIDATION.md#p3--入力基盤2026-11-13) separates fixture/oracle agreement from product acceptance.
