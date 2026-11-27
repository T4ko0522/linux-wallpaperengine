#include "image_pool.h"
#include <cstring>
#include <fcntl.h>
#include <limits>
#include <stdexcept>
#include <sys/mman.h>
#include <sys/stat.h>

namespace web_host {
namespace {
    uint32_t* state (uint8_t* data, size_t slot) { return reinterpret_cast<uint32_t*> (data + 64 + slot * 64); }
    template <class T> T get (const uint8_t* data, size_t offset) {
	T value;
	std::memcpy (&value, data + offset, sizeof value);
	return value;
    }
    template <class T> void put (uint8_t* data, size_t offset, T value) {
	std::memcpy (data + offset, &value, sizeof value);
    }
    Damage enclosing_damage (Damage a, Damage b) {
	const uint32_t left = std::min (a.x, b.x), top = std::min (a.y, b.y);
	const uint32_t right = std::max (a.x + a.width, b.x + b.width);
	const uint32_t bottom = std::max (a.y + a.height, b.y + b.height);
	return { left, top, right - left, bottom - top };
    }
    void copy_pixels (uint8_t* target, const uint8_t* source, uint32_t width, uint32_t height, Damage area) {
	if (area.width == 0) {
	    area = { 0, 0, width, height };
	}
	const size_t stride = size_t (width) * 4;
	const size_t row_bytes = size_t (area.width) * 4;
	size_t offset = size_t (area.y) * stride + size_t (area.x) * 4;
	if (area.width == width) {
	    std::memcpy (target + offset, source + offset, row_bytes * area.height);
	    return;
	}
	for (uint32_t row = 0; row < area.height; ++row, offset += stride) {
	    std::memcpy (target + offset, source + offset, row_bytes);
	}
    }
}
ImagePool::ImagePool (int fd) {
    static_assert (__atomic_always_lock_free (4, nullptr));
    static_assert (__BYTE_ORDER__ == __ORDER_LITTLE_ENDIAN__);
    struct stat st {};
    const int seals = fcntl (fd, F_GET_SEALS);
    if (fstat (fd, &st) || st.st_size < 128 || seals < 0
	|| (seals & (F_SEAL_SHRINK | F_SEAL_GROW)) != (F_SEAL_SHRINK | F_SEAL_GROW)) {
	throw std::runtime_error ("invalid sealed image descriptor");
    }
    size_ = st.st_size;
    void* address = mmap (nullptr, size_, PROT_READ | PROT_WRITE, MAP_SHARED, fd, 0);
    if (address == MAP_FAILED) {
	throw std::runtime_error ("image mmap failed");
    }
    data_ = static_cast<uint8_t*> (address);
    capacity_ = get<uint64_t> (data_, 8);
    slots_ = get<uint32_t> (data_, 24);
    const bool validRows = slots_ > 0 && slots_ <= (size_ - 64) / 64;
    header_ = validRows ? (slots_ + 1) * 64 : 0;
    if (get<uint32_t> (data_, 0) != 0x5745494d || get<uint32_t> (data_, 4) != 3 || capacity_ == 0 || capacity_ % 64
	|| !validRows || capacity_ > (size_ - header_) / slots_ || header_ + slots_ * capacity_ != size_
	|| get<uint64_t> (data_, 16) != size_) {
	munmap (data_, size_);
	data_ = nullptr;
	throw std::runtime_error ("invalid image mapping header");
    }
}
ImagePool::~ImagePool () {
    if (data_) {
	munmap (data_, size_);
    }
}
bool ImagePool::writable () const {
    for (size_t i = 0; i < slots_; ++i) {
	const auto value = __atomic_load_n (state (data_, i), __ATOMIC_ACQUIRE);
	if (value == 0 || value == 2) {
	    return true;
	}
    }
    return false;
}
bool ImagePool::fits (uint32_t width, uint32_t height) const {
    return width > 0 && height > 0 && width <= INT32_MAX / 4 && height <= INT32_MAX
	&& uint64_t (width) * height <= capacity_ / 4;
}
bool ImagePool::publish (const void* pixels, uint32_t width, uint32_t height, uint64_t generation, Damage damage) {
    if (!pixels || !fits (width, height) || generation == 0 || frame_ == UINT64_MAX) {
	throw std::runtime_error ("invalid image publication");
    }
    if (damage.width == 0 || damage.height == 0 || damage.x >= width || damage.y >= height
	|| damage.width > width - damage.x || damage.height > height - damage.y
	|| (damage.x == 0 && damage.y == 0 && damage.width == width && damage.height == height)) {
	damage = {};
    }
    // Every paint updates the history, even if no slot can be acquired.
    // Each slot is still published as a complete snapshot for a lagging reader.
    if (damage.width == 0 || generation != generation_ || width != width_ || height != height_) {
	pending_damage_.assign (slots_, Damage {});
	width_ = width;
	height_ = height;
	generation_ = generation;
    } else {
	for (auto& pending : pending_damage_) {
	    if (!pending) {
		pending = damage;
	    } else if (pending->width != 0) {
		*pending = enclosing_damage (*pending, damage);
	    }
	}
    }
    ++frame_;
    size_t selected = slots_;
    // Reclaim only unclaimed READY slots; never touch a reader's pixels or metadata.
    for (size_t i = 0; i < slots_; ++i) {
	uint32_t expected = 0;
	if (__atomic_compare_exchange_n (state (data_, i), &expected, 1, false, __ATOMIC_ACQUIRE, __ATOMIC_RELAXED)) {
	    selected = i;
	    break;
	}
    }
    if (selected == slots_) {
	uint64_t oldest = UINT64_MAX;
	size_t candidate = slots_;
	for (size_t i = 0; i < slots_; ++i) {
	    if (__atomic_load_n (state (data_, i), __ATOMIC_ACQUIRE) == 2
		&& get<uint64_t> (data_, 64 + i * 64 + 32) < oldest) {
		oldest = get<uint64_t> (data_, 64 + i * 64 + 32);
		candidate = i;
	    }
	}
	if (candidate < slots_) {
	    uint32_t expected = 2;
	    if (__atomic_compare_exchange_n (
		    state (data_, candidate), &expected, 1, false, __ATOMIC_ACQUIRE, __ATOMIC_RELAXED
		)) {
		selected = candidate;
	    }
	}
    }
    if (selected == slots_) {
	return false;
    }
    const size_t base = 64 + selected * 64;
    const uint64_t len = uint64_t (width) * height * 4;
    copy_pixels (data_ + header_ + selected * capacity_, static_cast<const uint8_t*> (pixels), width, height,
		 *pending_damage_[selected]);
    pending_damage_[selected].reset ();
    put<uint32_t> (data_, base + 4, 1);
    put<uint32_t> (data_, base + 8, width);
    put<uint32_t> (data_, base + 12, height);
    put<uint32_t> (data_, base + 16, width * 4);
    put<uint64_t> (data_, base + 24, generation);
    put<uint64_t> (data_, base + 32, frame_);
    put<uint64_t> (data_, base + 40, len);
    put<uint32_t> (data_, base + 48, damage.x);
    put<uint32_t> (data_, base + 52, damage.y);
    put<uint32_t> (data_, base + 56, damage.width);
    put<uint32_t> (data_, base + 60, damage.height);
    __atomic_store_n (state (data_, selected), 2, __ATOMIC_RELEASE);
    return true;
}
}
