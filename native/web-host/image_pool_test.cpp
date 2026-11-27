#include "image_pool.h"

#include <array>
#include <cassert>
#include <cstdint>
#include <cstring>
#include <fcntl.h>
#include <stdexcept>
#include <sys/mman.h>
#include <unistd.h>

namespace {
template <class T> void put (uint8_t* data, size_t offset, T value) {
    std::memcpy (data + offset, &value, sizeof (value));
}
void check_reused_snapshots (int fd, uint8_t* data, size_t header) {
    web_host::ImagePool pool (fd);
    std::array<uint32_t, 16> pixels;
    pixels.fill (0xff112233);
    const auto state = [data] (size_t slot, uint32_t value) { put (data, 64 + slot * 64, value); };
    const auto publish = [&] (size_t slot, web_host::Damage damage, uint64_t generation = 1, uint32_t width = 4) {
	assert (pool.publish (pixels.data (), width, 4, generation, damage));
	assert (std::memcmp (data + header + slot * 64, pixels.data (), width * 4 * sizeof (uint32_t)) == 0);
	std::array<uint32_t, 4> actual;
	std::memcpy (actual.data (), data + 64 + slot * 64 + 48, sizeof actual);
	const std::array expected { damage.x, damage.y, damage.width, damage.height };
	assert (actual == expected);
    };

    publish (0, {});
    state (0, 3);
    pixels[4] = 0xff010203;
    publish (1, { 0, 1, 1, 1 });
    state (1, 3);
    pixels[11] = 0xff040506;
    publish (2, { 3, 2, 1, 1 });
    state (2, 3);
    const auto held = pixels;
    pixels[13] = 0xff070809;
    assert (!pool.publish (pixels.data (), 4, 4, 1, { 1, 3, 1, 1 }));

    state (0, 0);
    pixels[5] = 0xff0a0b0c;
    publish (0, { 1, 1, 1, 1 });
    state (1, 0);
    pixels[6] = 0xff0d0e0f;
    publish (1, { 2, 1, 1, 1 });
    pixels[2] = 0xff101112;
    publish (0, { 2, 0, 1, 1 }); // Reclaim the oldest READY slot.
    assert (std::memcmp (data + header + 2 * 64, held.data (), sizeof held) == 0);

    // Full paint in the same generation, then a partial paint in a different slot.
    state (0, 0);
    pixels.fill (0xffa0b0c0);
    publish (0, {});
    state (2, 0);
    pixels[9] = 0xffccddee;
    publish (2, { 1, 2, 1, 1 });

    // Resize and return to the same extent in a new generation.
    state (0, 0);
    pixels.fill (0xffaabbcc);
    publish (0, { 1, 1, 1, 1 }, 2, 2);
    state (0, 0);
    pixels.fill (0xffb1c2d3);
    publish (0, { 1, 1, 1, 1 }, 3);
    state (0, 0);
    pixels.fill (0xff223344);
    publish (0, { 1, 1, 1, 1 }, 4);
}
void check (uint32_t slots) {
    const size_t header = 64 * (slots + 1);
    const size_t size = header + slots * 64;
    const int fd = memfd_create ("variable-image-test", MFD_CLOEXEC | MFD_ALLOW_SEALING);
    assert (fd >= 0 && ftruncate (fd, size) == 0);
    assert (fcntl (fd, F_ADD_SEALS, F_SEAL_SHRINK | F_SEAL_GROW | F_SEAL_SEAL) == 0);
    auto* data = static_cast<uint8_t*> (mmap (nullptr, size, PROT_READ | PROT_WRITE, MAP_SHARED, fd, 0));
    assert (data != MAP_FAILED);
    put<uint32_t> (data, 0, 0x5745494d);
    put<uint32_t> (data, 4, 3);
    put<uint64_t> (data, 8, 64);
    put<uint64_t> (data, 16, size);
    put<uint32_t> (data, 24, slots);
    {
	web_host::ImagePool pool (fd);
	for (uint32_t slot = 0; slot < slots; ++slot) {
	    put<uint32_t> (data, 64 + slot * 64, 3);
	}
	assert (!pool.writable ());
	put<uint32_t> (data, 64 + (slots - 1) * 64, 0);
	assert (pool.writable ());
	const uint8_t pixels[16] { 1, 2, 3, 4 };
	assert (pool.publish (pixels, 2, 2, 1, { 1, 0, 1, 1 }));
	const size_t row = 64 + (slots - 1) * 64;
	uint32_t damage[4];
	std::memcpy (damage, data + row + 48, sizeof damage);
	assert (damage[0] == 1 && damage[1] == 0 && damage[2] == 1 && damage[3] == 1);
	put<uint32_t> (data, row, 3);
	assert (!pool.publish (pixels, 2, 2, 1, { 0, 0, 1, 1 }));
	put<uint32_t> (data, row, 0);
	assert (pool.publish (pixels, 2, 2, 1, { UINT32_MAX, 0, 1, 1 }));
	uint64_t frame;
	std::memcpy (&frame, data + row + 32, sizeof frame);
	assert (frame == 3);
	std::memcpy (damage, data + row + 48, sizeof damage);
	assert (damage[0] == 0 && damage[1] == 0 && damage[2] == 0 && damage[3] == 0);
	assert (std::memcmp (data + header + (slots - 1) * 64, pixels, sizeof (pixels)) == 0);
	for (uint32_t slot = 0; slot + 1 < slots; ++slot) {
	    uint32_t state;
	    std::memcpy (&state, data + 64 + slot * 64, sizeof (state));
	    assert (state == 3);
	}
    }
    if (slots == 3) {
	std::memset (data + 64, 0, size - 64);
	check_reused_snapshots (fd, data, header);
    }
    put<uint32_t> (data, 4, 2);
    bool old_version_rejected = false;
    try {
	web_host::ImagePool pool (fd);
    } catch (const std::runtime_error&) {
	old_version_rejected = true;
    }
    assert (old_version_rejected);
    put<uint32_t> (data, 4, 3);
    for (const uint32_t invalid : { 0u, UINT32_MAX }) {
	put<uint32_t> (data, 24, invalid);
	bool rejected = false;
	try {
	    web_host::ImagePool pool (fd);
	} catch (const std::runtime_error&) {
	    rejected = true;
	}
	assert (rejected);
    }
    assert (munmap (data, size) == 0);
    assert (close (fd) == 0);
}
}
int main () {
    struct SignedRect { int x, y, width, height; };
    auto merged = web_host::merge_damage (std::array<SignedRect, 2> {{{ 1, 1, 1, 1 }, { 3, 2, 1, 2 }}}, 8, 8);
    assert (merged.x == 1 && merged.y == 1 && merged.width == 3 && merged.height == 3);
    auto invalid = web_host::merge_damage (std::array<SignedRect, 1> {{{ -1, 0, 2, 1 }}}, 8, 8);
    assert (invalid.x == 0 && invalid.y == 0 && invalid.width == 0 && invalid.height == 0);
    auto empty = web_host::merge_damage (std::array<SignedRect, 0> {}, 8, 8);
    assert (empty.width == 0 && empty.height == 0);
    auto full = web_host::merge_damage (std::array<SignedRect, 1> {{{ 0, 0, 8, 8 }}}, 8, 8);
    assert (full.width == 0 && full.height == 0);
    for (const uint32_t slots : { 1u, 2u, 3u, 5u }) {
	check (slots);
    }
}
