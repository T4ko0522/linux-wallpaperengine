#pragma once

#include <stddef.h>
#include <stdint.h>

#ifdef __cplusplus
extern "C" {
#endif

typedef size_t (*lwe_pic_read_fn)(void *context, uint8_t *data, size_t size);

int lwe_pic_is(const uint8_t *data, size_t size);
int lwe_pic_info(const uint8_t *data, size_t size, int *width, int *height);
int lwe_pic_decode(const uint8_t *data, size_t size, int width, int height, uint8_t *rgba);
uint8_t *lwe_pic_load(lwe_pic_read_fn read, void *context, int *width, int *height);

#ifdef __cplusplus
}
#endif
