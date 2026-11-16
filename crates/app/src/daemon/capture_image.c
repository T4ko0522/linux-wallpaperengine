#include <png.h>
#include <stddef.h>

#define STB_IMAGE_WRITE_STATIC
#define STB_IMAGE_WRITE_IMPLEMENTATION
#include <stb_image_write.h>

struct PngWriter {
    stbi_write_func *write;
    void *context;
    size_t remaining;
};

union Allocation {
    max_align_t alignment;
    size_t total;
};

static void *allocate_png(png_structp png, png_alloc_size_t bytes) {
    struct PngWriter *writer = png_get_mem_ptr(png);
    if (writer->remaining < sizeof(union Allocation) ||
        bytes > writer->remaining - sizeof(union Allocation)) {
        return NULL;
    }
    size_t total = sizeof(union Allocation) + bytes;
    union Allocation *allocation = malloc(total);
    if (allocation == NULL) {
        return NULL;
    }
    allocation->total = total;
    writer->remaining -= total;
    return allocation + 1;
}

static void free_png(png_structp png, png_voidp data) {
    if (data == NULL) {
        return;
    }
    struct PngWriter *writer = png_get_mem_ptr(png);
    union Allocation *allocation = (union Allocation *)data - 1;
    writer->remaining += allocation->total;
    free(allocation);
}

static void write_png_chunk(png_structp png, png_bytep data, size_t bytes) {
    struct PngWriter *writer = png_get_io_ptr(png);
    writer->write(writer->context, data, (int)bytes);
}

static int write_png(struct PngWriter *writer, int width, int height,
                     const unsigned char *rgba) {
    png_structp png = png_create_write_struct_2(
        PNG_LIBPNG_VER_STRING, NULL, NULL, NULL, writer, allocate_png, free_png);
    if (png == NULL) {
        return 0;
    }
    png_infop info = png_create_info_struct(png);
    if (info == NULL) {
        png_destroy_write_struct(&png, NULL);
        return 0;
    }
    if (setjmp(png_jmpbuf(png))) {
        png_destroy_write_struct(&png, &info);
        return 0;
    }
    png_set_write_fn(png, writer, write_png_chunk, NULL);
    png_set_IHDR(png, info, width, height, 8, PNG_COLOR_TYPE_RGBA,
                 PNG_INTERLACE_NONE, PNG_COMPRESSION_TYPE_DEFAULT, PNG_FILTER_TYPE_DEFAULT);
    png_write_info(png, info);
    for (int y = 0; y < height; ++y) {
        png_write_row(png, rgba + (size_t)y * width * 4);
    }
    png_write_end(png, info);
    png_destroy_write_struct(&png, &info);
    return 1;
}

/* Matches ImageFormat in playback_capture.rs. */
enum ImageFormat { FORMAT_PNG = 0, FORMAT_BMP = 1, FORMAT_JPEG = 2 };

int lwe_write_capture(int format, stbi_write_func *write, void *context,
                      int width, int height, const unsigned char *rgba, size_t memory_limit) {
    switch (format) {
    case FORMAT_PNG: {
        struct PngWriter writer = {write, context, memory_limit};
        return write_png(&writer, width, height, rgba);
    }
    case FORMAT_BMP:
        return stbi_write_bmp_to_func(write, context, width, height, 4, rgba);
    case FORMAT_JPEG:
        return stbi_write_jpg_to_func(write, context, width, height, 4, rgba, 100);
    default:
        return 0;
    }
}
