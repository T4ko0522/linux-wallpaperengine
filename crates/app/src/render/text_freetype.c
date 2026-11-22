#include <ft2build.h>
#include FT_FREETYPE_H
#include FT_MODULE_H
#include FT_SYSTEM_H
#include <stddef.h>
#include <stdint.h>
#include <stdlib.h>
#include <string.h>
#include <limits.h>

typedef union {
    max_align_t alignment;
    size_t bytes;
} Allocation;

typedef struct {
    struct FT_MemoryRec_ memory;
    FT_Library library;
    FT_Face face;
    size_t used;
    size_t limit;
} LweTextFace;

typedef struct {
    const unsigned char *pixels;
    uint32_t width;
    uint32_t rows;
    int32_t pitch;
    int32_t left;
    int32_t top;
    int64_t advance;
    uint32_t gray;
} LweTextGlyph;

static void *face_alloc(FT_Memory memory, long size) {
    LweTextFace *owner = memory->user;
    if (size <= 0 || (size_t)size > SIZE_MAX - sizeof(Allocation)) return NULL;
    size_t bytes = sizeof(Allocation) + (size_t)size;
    if (bytes > owner->limit - owner->used) return NULL;
    Allocation *allocation = malloc(bytes);
    if (!allocation) return NULL;
    allocation->bytes = bytes;
    owner->used += bytes;
    return allocation + 1;
}

static void face_free(FT_Memory memory, void *block) {
    if (!block) return;
    LweTextFace *owner = memory->user;
    Allocation *allocation = (Allocation *)block - 1;
    owner->used -= allocation->bytes;
    free(allocation);
}

static void *face_realloc(FT_Memory memory, long current, long size, void *block) {
    if (size <= 0) {
        face_free(memory, block);
        return NULL;
    }
    void *next = face_alloc(memory, size);
    if (!next) return NULL;
    if (block && current > 0) memcpy(next, block, (size_t)(current < size ? current : size));
    face_free(memory, block);
    return next;
}

void lwe_text_face_destroy(LweTextFace *owner) {
    if (!owner) return;
    if (owner->face) FT_Done_Face(owner->face);
    if (owner->library) FT_Done_Library(owner->library);
    free(owner);
}

LweTextFace *lwe_text_face_create(const unsigned char *font, size_t length,
                                  uint32_t pixel_size, size_t memory_limit) {
    if (!font || length == 0 || length > LONG_MAX || memory_limit < sizeof(LweTextFace)) return NULL;
    LweTextFace *owner = calloc(1, sizeof(*owner));
    if (!owner) return NULL;
    owner->used = sizeof(*owner);
    owner->limit = memory_limit;
    owner->memory.user = owner;
    owner->memory.alloc = face_alloc;
    owner->memory.free = face_free;
    owner->memory.realloc = face_realloc;
    if (FT_New_Library(&owner->memory, &owner->library)) goto failure;
    FT_Add_Default_Modules(owner->library);
    if (FT_New_Memory_Face(owner->library, font, (FT_Long)length, 0, &owner->face)) goto failure;
    if (FT_Set_Pixel_Sizes(owner->face, 0, pixel_size)) goto failure;
    return owner;
failure:
    lwe_text_face_destroy(owner);
    return NULL;
}

int lwe_text_face_load(LweTextFace *owner, uint32_t codepoint, LweTextGlyph *output) {
    if (FT_Load_Char(owner->face, codepoint, FT_LOAD_RENDER)) return 0;
    FT_GlyphSlot glyph = owner->face->glyph;
    *output = (LweTextGlyph) {
        .pixels = glyph->bitmap.buffer,
        .width = glyph->bitmap.width,
        .rows = glyph->bitmap.rows,
        .pitch = glyph->bitmap.pitch,
        .left = glyph->bitmap_left,
        .top = glyph->bitmap_top,
        .advance = glyph->advance.x >> 6,
        .gray = glyph->bitmap.pixel_mode == FT_PIXEL_MODE_GRAY && glyph->bitmap.num_grays == 256,
    };
    return 1;
}
