#include <ft2build.h>
#include FT_FREETYPE_H
#include FT_MODULE_H
#include FT_SYSTEM_H
#include <limits.h>
#include <stddef.h>
#include <stdint.h>
#include <stdlib.h>
#include <fontconfig/fontconfig.h>

/* The state and FreeType allocations stay within the caller's CPU reservation. */
struct text_face {
    FT_Library library;
    FT_Face face;
    struct FT_MemoryRec_ memory;
    size_t used;
    size_t limit;
    int exhausted;
};

union allocation_header {
    size_t bytes;
    max_align_t alignment;
};

static void *text_alloc(FT_Memory memory, long size) {
    struct text_face *state = memory->user;
    if (size <= 0) return NULL;
    size_t bytes = (size_t)size;
    if (bytes > SIZE_MAX - sizeof(union allocation_header)) return NULL;
    bytes += sizeof(union allocation_header);
    if (bytes > state->limit - state->used) {
        state->exhausted = 1;
        return NULL;
    }
    union allocation_header *header = malloc(bytes);
    if (header == NULL) {
        state->exhausted = 1;
        return NULL;
    }
    header->bytes = bytes;
    state->used += bytes;
    return header + 1;
}

static void text_free(FT_Memory memory, void *block) {
    if (block == NULL) return;
    struct text_face *state = memory->user;
    union allocation_header *header = (union allocation_header *)block - 1;
    state->used -= header->bytes;
    free(header);
}

static void *text_realloc(FT_Memory memory, long current_size, long new_size, void *block) {
    (void)current_size;
    if (block == NULL) return text_alloc(memory, new_size);
    if (new_size <= 0) {
        text_free(memory, block);
        return NULL;
    }
    struct text_face *state = memory->user;
    union allocation_header *header = (union allocation_header *)block - 1;
    size_t old_bytes = header->bytes;
    size_t bytes = (size_t)new_size;
    if (bytes > SIZE_MAX - sizeof(union allocation_header)) return NULL;
    bytes += sizeof(union allocation_header);
    if (bytes > state->limit - (state->used - old_bytes)) {
        state->exhausted = 1;
        return NULL;
    }
    header = realloc(header, bytes);
    if (header == NULL) {
        state->exhausted = 1;
        return NULL;
    }
    header->bytes = bytes;
    state->used = state->used - old_bytes + bytes;
    return header + 1;
}

size_t lwe_text_ft_state_bytes(void) {
    return sizeof(struct text_face);
}

void lwe_text_ft_close(void *opaque) {
    struct text_face *state = opaque;
    if (state == NULL) return;
    if (state->face != NULL) FT_Done_Face(state->face);
    if (state->library != NULL) FT_Done_Library(state->library);
    free(state);
}

int lwe_text_ft_open(const unsigned char *font, size_t length, int64_t face_index,
                     uint32_t character_size, size_t allocation_limit, void **result) {
    *result = NULL;
    if (font == NULL || length == 0 || length > LONG_MAX || face_index < 0 || face_index > LONG_MAX)
        return -1;
    struct text_face *state = calloc(1, sizeof(*state));
    if (state == NULL) return -1;
    state->limit = allocation_limit;
    state->memory.user = state;
    state->memory.alloc = text_alloc;
    state->memory.free = text_free;
    state->memory.realloc = text_realloc;
    if (FT_New_Library(&state->memory, &state->library) != 0) goto failed;
    FT_Add_Default_Modules(state->library);
    FT_Set_Default_Properties(state->library);
    if (FT_New_Memory_Face(state->library, font, (FT_Long)length, (FT_Long)face_index, &state->face) != 0)
        goto failed;
    if (FT_Set_Char_Size(state->face, 0, character_size, 300, 300) != 0) goto failed;
    if (state->exhausted) goto failed;
    *result = state;
    return 0;
failed:
    lwe_text_ft_close(state);
    return -1;
}

void lwe_text_ft_metrics(void *opaque, int64_t *ascender, int64_t *descender) {
    struct text_face *state = opaque;
    *ascender = state->face->size->metrics.ascender >> 6;
    *descender = state->face->size->metrics.descender >> 6;
}

struct text_glyph {
    int64_t advance;
    int32_t left;
    int32_t top;
    uint32_t width;
    uint32_t height;
    int32_t pitch;
    const unsigned char *buffer;
};

/* The borrowed buffer is valid until the next load or close call. */
int lwe_text_ft_load(void *opaque, uint32_t codepoint, struct text_glyph *result) {
    struct text_face *state = opaque;
    if (FT_Load_Char(state->face, codepoint, FT_LOAD_RENDER) != 0)
        return state->exhausted ? -1 : 1;
    FT_GlyphSlot glyph = state->face->glyph;
    const FT_Bitmap *bitmap = &glyph->bitmap;
    if (bitmap->width != 0 && bitmap->rows != 0 &&
        (bitmap->pixel_mode != FT_PIXEL_MODE_GRAY || bitmap->num_grays != 256 || bitmap->buffer == NULL))
        return -1;
    result->advance = glyph->advance.x >> 6;
    result->left = glyph->bitmap_left;
    result->top = glyph->bitmap_top;
    result->width = bitmap->width;
    result->height = bitmap->rows;
    result->pitch = bitmap->pitch;
    result->buffer = bitmap->buffer;
    return 0;
}

/* The returned filename is borrowed from the returned matching pattern. */
void *lwe_text_fc_match(const char *family, const uint32_t *codepoints, size_t count,
                        const char **file, int32_t *face_index) {
    FcPattern *request = FcPatternCreate();
    FcCharSet *characters = FcCharSetCreate();
    FcPattern *match = NULL;
    *file = NULL;
    if (request == NULL || characters == NULL) goto done;
    for (size_t index = 0; index < count; ++index) {
        if (!FcCharSetAddChar(characters, codepoints[index])) goto done;
    }
    if (!FcPatternAddString(request, FC_FAMILY, (const FcChar8 *)family) ||
        !FcPatternAddBool(request, FC_SCALABLE, FcTrue) ||
        !FcPatternAddCharSet(request, FC_CHARSET, characters) ||
        !FcConfigSubstitute(NULL, request, FcMatchPattern)) goto done;
    FcDefaultSubstitute(request);
    FcResult result;
    match = FcFontMatch(NULL, request, &result);
    FcChar8 *filename = NULL;
    int index = 0;
    if (match == NULL ||
        FcPatternGetString(match, FC_FILE, 0, &filename) != FcResultMatch ||
        FcPatternGetInteger(match, FC_INDEX, 0, &index) != FcResultMatch) {
        if (match != NULL) FcPatternDestroy(match);
        match = NULL;
        goto done;
    }
    *file = (const char *)filename;
    *face_index = index;
done:
    if (request != NULL) FcPatternDestroy(request);
    if (characters != NULL) FcCharSetDestroy(characters);
    return match;
}

void lwe_text_fc_close(void *match) {
    if (match != NULL) FcPatternDestroy(match);
}
