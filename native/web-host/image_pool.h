#pragma once
#include <cstddef>
#include <cstdint>
#include <algorithm>
#include <optional>
#include <vector>

namespace web_host {
// Native little-endian Linux contract shared with crates/media/src/web/image.rs.
// Version 3: slot count at offset 24, one 64-byte metadata row per slot.
// Header size is 64*(slot_count+1); the default three slots use 256 bytes.
// Row offsets 48, 52, 56 and 60 contain x, y, width and height. All zero means full frame.
// Pixels are BGRA8 premultiplied, top-left, stride=width*4. No process pointers cross IPC.
struct Damage {
    uint32_t x = 0, y = 0, width = 0, height = 0;
};
template <class Rectangles> Damage merge_damage (const Rectangles& rectangles, uint32_t width, uint32_t height) {
    if (rectangles.empty ()) {
	return {};
    }
    uint32_t left = width, top = height, right = 0, bottom = 0;
    for (const auto& rect : rectangles) {
	const uint32_t x = static_cast<uint32_t> (rect.x);
	const uint32_t y = static_cast<uint32_t> (rect.y);
	const uint32_t rectWidth = static_cast<uint32_t> (rect.width);
	const uint32_t rectHeight = static_cast<uint32_t> (rect.height);
	if (rectWidth == 0 || rectHeight == 0 || x >= width || y >= height || rectWidth > width - x
	    || rectHeight > height - y) {
	    return {};
	}
	left = std::min (left, x);
	top = std::min (top, y);
	right = std::max (right, x + rectWidth);
	bottom = std::max (bottom, y + rectHeight);
    }
    if (left == 0 && top == 0 && right == width && bottom == height) {
	return {};
    }
    return { left, top, right - left, bottom - top };
}
class ImagePool {
public:
    explicit ImagePool (int fd);
    ~ImagePool ();
    ImagePool (const ImagePool&) = delete;
    ImagePool& operator= (const ImagePool&) = delete;
    bool writable () const;
    bool fits (uint32_t width, uint32_t height) const;
    bool publish (const void* pixels, uint32_t width, uint32_t height, uint64_t generation, Damage damage = {});

private:
    uint8_t* data_ = nullptr;
    size_t size_ = 0;
    size_t capacity_ = 0;
    size_t header_ = 0;
    size_t slots_ = 0;
    uint64_t frame_ = 0;
    uint32_t width_ = 0, height_ = 0;
    uint64_t generation_ = 0;
    // No value means current; zero-sized damage means all pixels are stale.
    std::vector<std::optional<Damage>> pending_damage_;
};
}
