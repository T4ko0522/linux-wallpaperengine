#include <stddef.h>
#include <stdint.h>
#include <string.h>
#include "pic.h"

#define STB_IMAGE_STATIC
#define STBI_NO_STDIO
#define STBI_MAX_DIMENSIONS 32768
#define STB_IMAGE_IMPLEMENTATION
#include "stb_image.h"

int lwe_embedded_image_info(const uint8_t *source, int size, int *width, int *height) {
    if (size >= 0 && lwe_pic_is(source, (size_t)size)) {
        return lwe_pic_info(source, (size_t)size, width, height);
    }
    int channels;
    return stbi_info_from_memory(source, size, width, height, &channels);
}

int lwe_embedded_image_rgba(const uint8_t *source, int size, int width, int height, uint8_t *output) {
    if (size >= 0 && lwe_pic_is(source, (size_t)size)) {
        return lwe_pic_decode(source, (size_t)size, width, height, output);
    }
    int decoded_width, decoded_height, channels;
    stbi_uc * pixels = stbi_load_from_memory(source, size, &decoded_width, &decoded_height, &channels, 4);
    if (!pixels) {
        return 0;
    }
    const int matches = decoded_width == width && decoded_height == height;
    if (matches) {
        memcpy(output, pixels, (size_t)width * height * 4);
    }
    stbi_image_free(pixels);
    return matches;
}
