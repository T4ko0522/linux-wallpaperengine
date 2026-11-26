#pragma once
#include <cstddef>
#include <cstdint>

namespace web_host {
// Native little-endian Linux contract shared with crates/media/src/web/image.rs.
// Version 2: slot count at offset 24, one 64-byte metadata row per slot.
// Header size is 64*(slot_count+1); the default three slots use 256 bytes.
// Pixels are BGRA8 premultiplied, top-left, stride=width*4. No process pointers cross IPC.
class ImagePool {
public:
    explicit ImagePool (int fd);
    ~ImagePool ();
    ImagePool (const ImagePool&) = delete;
    ImagePool& operator= (const ImagePool&) = delete;
    bool writable () const;
    bool fits (uint32_t width, uint32_t height) const;
    bool publish (const void* pixels, uint32_t width, uint32_t height, uint64_t generation);

private:
    uint8_t* data_ = nullptr;
    size_t size_ = 0;
    size_t capacity_ = 0;
    size_t header_ = 0;
    size_t slots_ = 0;
    uint64_t frame_ = 0;
};
}
