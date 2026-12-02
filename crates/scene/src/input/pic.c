#include "pic.h"

#include <limits.h>
#include <stdlib.h>
#include <string.h>

struct pic_reader {
    lwe_pic_read_fn read;
    void *context;
};

struct pic_memory {
    const uint8_t *data;
    size_t remaining;
};

struct pic_packet {
    uint8_t type;
    uint8_t channels;
};

struct pic_header {
    int width;
    int height;
    size_t packet_count;
    struct pic_packet packets[10];
};

static size_t read_memory(void *context, uint8_t *data, size_t size) {
    struct pic_memory *memory = context;
    if (size > memory->remaining) size = memory->remaining;
    memcpy(data, memory->data, size);
    memory->data += size;
    memory->remaining -= size;
    return size;
}

static int read_exact(struct pic_reader *reader, uint8_t *data, size_t size) {
    return reader->read(reader->context, data, size) == size;
}

int lwe_pic_is(const uint8_t *data, size_t size) {
    return size >= 4 && memcmp(data, "\x53\x80\xf6\x34", 4) == 0;
}

static int read_header(struct pic_reader *reader, struct pic_header *header) {
    uint8_t bytes[104];
    if (!read_exact(reader, bytes, sizeof(bytes)) || !lwe_pic_is(bytes, sizeof(bytes)) ||
        memcmp(bytes + 88, "PICT", 4) != 0) return 0;
    header->width = (int)bytes[92] * 256 + bytes[93];
    header->height = (int)bytes[94] * 256 + bytes[95];
    if (header->width == 0 || header->height == 0 || header->width > 32768 ||
        header->height > 32768 || (size_t)header->width * (size_t)header->height > INT_MAX / 4)
        return 0;
    header->packet_count = 0;
    do {
        uint8_t packet[4];
        if (header->packet_count == 10 || !read_exact(reader, packet, sizeof(packet)) ||
            packet[1] != 8 || packet[2] > 2) return 0;
        header->packets[header->packet_count++] = (struct pic_packet){packet[2], packet[3]};
        if (!packet[0]) break;
    } while (1);
    return 1;
}

static int read_pixel(struct pic_reader *reader, uint8_t channels, uint8_t value[4]) {
    for (int channel = 0; channel < 4; ++channel) {
        if ((channels & (0x80 >> channel)) && !read_exact(reader, &value[channel], 1)) return 0;
    }
    return 1;
}

static void write_pixel(uint8_t *dest, uint8_t channels, const uint8_t value[4]) {
    for (int channel = 0; channel < 4; ++channel) {
        if (channels & (0x80 >> channel)) dest[channel] = value[channel];
    }
}

static int decode(struct pic_reader *reader, const struct pic_header *header, uint8_t *rgba) {
    memset(rgba, 255, (size_t)header->width * (size_t)header->height * 4);
    for (int y = 0; y < header->height; ++y) {
        for (size_t p = 0; p < header->packet_count; ++p) {
            const struct pic_packet *packet = &header->packets[p];
            int x = 0;
            while (x < header->width) {
                unsigned count = 1;
                int repeated = 0;
                if (packet->type != 0) {
                    uint8_t code;
                    if (!read_exact(reader, &code, 1)) return 0;
                    if (packet->type == 1) {
                        count = code;
                        repeated = 1;
                        if (count > (unsigned)(header->width - x)) count = (unsigned)(header->width - x);
                    } else if (code >= 128) {
                        repeated = 1;
                        if (code == 128) {
                            uint8_t extended[2];
                            if (!read_exact(reader, extended, 2)) return 0;
                            count = (unsigned)extended[0] * 256 + extended[1];
                        } else count = (unsigned)code - 127;
                    } else count = (unsigned)code + 1;
                }
                if (count == 0 || count > (unsigned)(header->width - x)) return 0;
                uint8_t value[4] = {0};
                if (repeated && !read_pixel(reader, packet->channels, value)) return 0;
                for (unsigned i = 0; i < count; ++i) {
                    if (!repeated && !read_pixel(reader, packet->channels, value)) return 0;
                    write_pixel(rgba + ((size_t)y * (size_t)header->width + (size_t)x) * 4,
                                packet->channels, value);
                    ++x;
                }
            }
        }
    }
    return 1;
}

int lwe_pic_info(const uint8_t *data, size_t size, int *width, int *height) {
    struct pic_memory memory = {data, size};
    struct pic_reader reader = {read_memory, &memory};
    struct pic_header header;
    if (!read_header(&reader, &header)) return 0;
    *width = header.width;
    *height = header.height;
    return 1;
}

int lwe_pic_decode(const uint8_t *data, size_t size, int width, int height, uint8_t *rgba) {
    struct pic_memory memory = {data, size};
    struct pic_reader reader = {read_memory, &memory};
    struct pic_header header;
    return read_header(&reader, &header) && header.width == width && header.height == height &&
           decode(&reader, &header, rgba);
}

uint8_t *lwe_pic_load(lwe_pic_read_fn read, void *context, int *width, int *height) {
    struct pic_reader reader = {read, context};
    struct pic_header header;
    if (!read_header(&reader, &header)) return NULL;
    uint8_t *rgba = malloc((size_t)header.width * (size_t)header.height * 4);
    if (!rgba) return NULL;
    if (!decode(&reader, &header, rgba)) {
        free(rgba);
        return NULL;
    }
    *width = header.width;
    *height = header.height;
    return rgba;
}
