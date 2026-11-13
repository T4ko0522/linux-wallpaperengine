# Texture storage format
Wallpaper Engine uses a custom texture format. This describes the layout read by [TextureParser.cpp](../../../src/WallpaperEngine/Data/Parsers/TextureParser.cpp); it is not a complete upstream specification.

Numeric fields are little-endian; floats are 32-bit IEEE 754 values.

## Header
| Information | Size | Default value |
|---|---|---|
| __File type indicator__ | 8 bytes | TEXV0005 |
| __Padding__ | 1 byte | Null terminator for string |
| __Extra file type indicator?__ | 8 bytes | TEXI0001 |
| __Padding__ | 1 byte | Null terminator for string |
| __Texture type__ | 4 bytes | See Texture formats below |
| __Texture flags__ | 4 bytes | 1 => NoInterpolation, 2 => ClampUVs, 4 => IsGif, 8 => ClampUVsBorder, 32 => Video, 524288 => AlphaChannelPriority |
| __Texture Width__ | 4 bytes | Texture's full width |
| __Texture Height__ | 4 bytes | Texture's full height |
| __Width__ | 4 bytes | Image's width |
| __Height__ | 4 bytes | Image's height |
| __Unknown data__ | 4 bytes | To be reversed |
| __Container version__ | 8 bytes | TEXB0001 through TEXB0004 |
| __Padding__ | 1 byte | Null terminator for string |
| __Texture information__ | x bytes | Varies depending on the container version |

## Texture formats

Values follow [Texture.h](../../../src/WallpaperEngine/Data/Assets/Texture.h): 0 ARGB8888, 1 RGB888, 2 RGB565, 4 DXT5, 6 DXT3, 7 DXT1, 8 RG88, 9 R8, 10 RG1616f, 11 R16f, 12 BC7, 13 RGBa1010102, 14 RGBA16161616f, 15 RGB161616f, and 0xFFFFFFFF UNKNOWN. Acceptance by the container parser does not establish codec or GPU support.

## Container and images

After the 9-byte NUL-terminated TEXB tag, fields occur in this order:

| Container | Fields before the image array |
| --- | --- |
| B1 / B2 | imageCount (u32) |
| B3 | imageCount (u32), FreeImage format (u32) |
| B4 | imageCount (u32), FreeImage format (u32), video indicator (u32; 1 means video) |

Each of imageCount images contains a mipmapCount (u32), followed by that many mipmap entries. The unknown word before the TEXB tag in the common header remains ignored.

For B4, UNKNOWN FreeImage format with video indicator 1 becomes MP4. The current enum assigns both MP4 and WEBP the value 35. Only this resulting format uses the B4 mipmap layout; other B4 formats use the B3 layout after reading the video indicator.

## Mipmap entries

| Order | Size | Meaning |
| --- | --- | --- |
| B4 prefix only | 8 bytes | Two ignored u32 values |
| B4 prefix only | Variable | NUL-terminated metadata string; retained without JSON parsing |
| B4 prefix only | 4 bytes | Ignored u32 value |
| Width, height | 4 bytes each | u32 dimensions |
| Compression (B2 / B3 / B4 only) | 4 bytes | u32; 0 uncompressed, 1 LZ4 |
| Expanded size (B2 / B3 / B4 only) | 4 bytes | Signed size before container decompression |
| Stored size | 4 bytes | Signed payload length |
| Payload | Stored size bytes | Container data |

B1 has neither compression nor expanded-size fields. With compression 0, the stored size is also the expanded size. Container decompression does not necessarily produce pixels: the result can still be encoded image, block-compressed texture or video data.

## Animation (TEXS0001–0003)

When IsGif is set, the image array is followed by a 9-byte NUL-terminated TEXS tag and frameCount (u32). S3 then stores gifWidth and gifHeight (u32 each). Each frame is 32 bytes:

| Version | Fields in storage order |
| --- | --- |
| S1 | frameNumber (u32), frametime (float), x, y, width1, ignored, ignored, height1 (six u32) |
| S2 / S3 | frameNumber (u32), frametime, x, y, width1, width2, height2, height1 (seven floats) |

S1 converts its integer coordinates to floats and leaves width2/height2 at zero. S1/S2 derive GIF dimensions from the first frame; S3 uses the explicit dimensions. Optional external `.tex-json` spritesheet overrides belong to a separate parser overload, not this binary layout.
