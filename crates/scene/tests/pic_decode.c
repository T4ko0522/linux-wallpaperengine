#include <assert.h>
#include <stdint.h>
#include <string.h>
#include <stdlib.h>
#include "pic.h"

int lwe_embedded_image_info(const uint8_t *, int, int *, int *);
int lwe_embedded_image_rgba(const uint8_t *, int, int, int, uint8_t *);

struct input { const uint8_t *data; size_t size; };

static size_t read_input(void *context, uint8_t *out, size_t size) {
    struct input *input = context;
    if (size > input->size) size = input->size;
    memcpy(out, input->data, size);
    input->data += size;
    input->size -= size;
    return size;
}

int main(void) {
    uint8_t pic[112] = {0};
    memcpy(pic, "\x53\x80\xf6\x34", 4);
    memcpy(pic + 88, "PICT", 4);
    pic[93] = 1;
    pic[95] = 1;
    pic[105] = 8;
    pic[107] = 0xf0;
    pic[108] = 12;
    pic[109] = 34;
    pic[110] = 56;
    pic[111] = 78;
    int width = 0, height = 0;
    uint8_t rgba[4] = {0};
    assert(lwe_embedded_image_info(pic, sizeof(pic), &width, &height));
    assert(width == 1 && height == 1);
    assert(lwe_embedded_image_rgba(pic, sizeof(pic), width, height, rgba));
    assert(memcmp(rgba, "\x0c\x22\x38\x4e", 4) == 0);

    struct input input = {pic, sizeof(pic)};
    uint8_t *streamed = lwe_pic_load(read_input, &input, &width, &height);
    assert(streamed && width == 1 && height == 1);
    assert(memcmp(streamed, rgba, 4) == 0);
    free(streamed);

    for (size_t size = 0; size < sizeof(pic); ++size) {
        if (lwe_embedded_image_info(pic, (int)size, &width, &height)) {
            assert(!lwe_embedded_image_rgba(pic, (int)size, width, height, rgba));
        }
    }
    pic[106] = 1;
    pic[108] = 0;
    assert(!lwe_embedded_image_rgba(pic, sizeof(pic), 1, 1, rgba));
    pic[106] = 2;
    pic[108] = 128;
    pic[109] = 0;
    pic[110] = 2;
    assert(!lwe_embedded_image_rgba(pic, sizeof(pic), 1, 1, rgba));
    pic[110] = 0;
    assert(!lwe_embedded_image_rgba(pic, sizeof(pic), 1, 1, rgba));

    uint8_t rle[115] = {0};
    memcpy(rle, "\x53\x80\xf6\x34", 4);
    memcpy(rle + 88, "PICT", 4);
    rle[93] = 2;
    rle[95] = 1;
    rle[105] = 8;
    rle[106] = 1;
    rle[107] = 0xe0;
    rle[108] = 2;
    rle[109] = 12;
    rle[110] = 34;
    rle[111] = 56;
    uint8_t pixels[8];
    assert(lwe_embedded_image_rgba(rle, 112, 2, 1, pixels));
    assert(memcmp(pixels, "\x0c\x22\x38\xff\x0c\x22\x38\xff", 8) == 0);
    rle[106] = 2;
    rle[108] = 1;
    rle[112] = 90;
    rle[113] = 80;
    rle[114] = 70;
    assert(lwe_embedded_image_rgba(rle, sizeof(rle), 2, 1, pixels));
    assert(memcmp(pixels, "\x0c\x22\x38\xff\x5a\x50\x46\xff", 8) == 0);
    rle[108] = 129;
    assert(lwe_embedded_image_rgba(rle, 112, 2, 1, pixels));
    assert(memcmp(pixels, "\x0c\x22\x38\xff\x0c\x22\x38\xff", 8) == 0);

    uint8_t chained[116] = {0};
    memcpy(chained, rle, 104);
    chained[104] = 1;
    chained[105] = 8;
    chained[107] = 0xe0;
    chained[109] = 8;
    chained[111] = 0x10;
    memcpy(chained + 112, "\x01\x02\x03\x04", 4);
    /* One RGB pixel followed by one alpha pixel for a one-pixel scanline. */
    chained[93] = 1;
    assert(lwe_embedded_image_rgba(chained, sizeof(chained), 1, 1, rgba));
    assert(memcmp(rgba, "\x01\x02\x03\x04", 4) == 0);
    return 0;
}
