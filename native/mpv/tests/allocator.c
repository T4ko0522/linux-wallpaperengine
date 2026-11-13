#include <assert.h>

#include "video/out/lwe_program.h"

struct fixture {
    uint32_t kind;
    uint64_t bytes;
    uint64_t released;
};

static uint64_t reserve(void *userdata, uint32_t kind, uint64_t bytes)
{
    struct fixture *f = userdata;
    f->kind = kind;
    f->bytes = bytes;
    return bytes <= 1024 ? 7 : 0;
}

static void release(void *userdata, uint64_t id)
{
    struct fixture *f = userdata;
    assert(!f->released);
    f->released = id;
}

int main(void)
{
    struct fixture f = {0};
    assert(mpv_lwe_set_allocator_v1(reserve, NULL, &f) ==
           MPV_ERROR_INVALID_PARAMETER);
    assert(mpv_lwe_set_allocator_v1(reserve, release, &f) == 0);
    assert(mpv_lwe_set_compiler_v1(NULL, NULL, NULL) == 0);
    struct lwe_allocator_registration a = lwe_take_allocator();
    assert(a.reserve == reserve && a.userdata == &f);
    assert(!lwe_take_allocator().reserve);

    struct lwe_program_lease lease = {0};
    assert(!lwe_reserve_lease(&a, LWE_RESOURCE_TEXTURE, 2048, &lease));
    assert(!lease.id && !f.released);
    assert(f.kind == LWE_RESOURCE_TEXTURE && f.bytes == 2048);
    assert(lwe_reserve_lease(&a, LWE_RESOURCE_BUFFER, 512, &lease));
    assert(lease.id == 7 && f.kind == LWE_RESOURCE_BUFFER && f.bytes == 512);
    lwe_release_lease(&lease);
    lwe_release_lease(&lease);
    assert(f.released == 7);

    uint64_t bytes;
    assert(lwe_texture_bytes(3, 32, 16, 8, 4, &bytes) && bytes == 16384);
    assert(lwe_texture_bytes(1, 32, 0, 0, 4, &bytes) && bytes == 128);
    assert(!lwe_texture_bytes(2, 32, 0, 0, 4, &bytes));
    assert(!lwe_texture_bytes(3, INT32_MAX, INT32_MAX, INT32_MAX, 4, &bytes));
}
