#pragma once
#include <cstddef>
#include <cstdint>

namespace web_host {
// Native little-endian Linux contract shared with crates/media/src/web/image.rs.
// Header 256 bytes; three 64-byte slot records at offsets 64/128/192.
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
    uint64_t frame_ = 0;
};
}
