#include "image_pool.h"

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
void check (uint32_t slots) {
    const size_t header = 64 * (slots + 1);
    const size_t size = header + slots * 64;
    const int fd = memfd_create ("variable-image-test", MFD_CLOEXEC | MFD_ALLOW_SEALING);
    assert (fd >= 0 && ftruncate (fd, size) == 0);
    assert (fcntl (fd, F_ADD_SEALS, F_SEAL_SHRINK | F_SEAL_GROW | F_SEAL_SEAL) == 0);
    auto* data = static_cast<uint8_t*> (mmap (nullptr, size, PROT_READ | PROT_WRITE, MAP_SHARED, fd, 0));
    assert (data != MAP_FAILED);
    put<uint32_t> (data, 0, 0x5745494d);
    put<uint32_t> (data, 4, 2);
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
	assert (pool.publish (pixels, 2, 2, 1));
	assert (std::memcmp (data + header + (slots - 1) * 64, pixels, sizeof (pixels)) == 0);
	for (uint32_t slot = 0; slot + 1 < slots; ++slot) {
	    uint32_t state;
	    std::memcpy (&state, data + 64 + slot * 64, sizeof (state));
	    assert (state == 3);
	}
    }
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
    for (const uint32_t slots : { 1u, 2u, 3u, 5u }) {
	check (slots);
    }
}
