#include <assert.h>
#include <stddef.h>
#include <stdio.h>
#include <threads.h>

#include "mpv/lwe_async.h"
#include "video/out/lwe_program.h"

struct calls {
    int mode;
    uint64_t lease;
    unsigned program;
    int releases;
    int requests;
};

static int compile(void *opaque, const char *vertex, const char *fragment,
                   const char *compute, const char *const *attributes,
                   size_t count, unsigned *program, uint64_t *lease_id)
{
    struct calls *calls = opaque;
    calls->requests++;
    assert(vertex && fragment && !compute);
    assert(!attributes && count == 0);
    *program = calls->program;
    *lease_id = calls->lease;
    return calls->mode;
}

static void release(void *opaque, uint64_t lease)
{
    struct calls *calls = opaque;
    assert(lease == calls->lease);
    calls->releases++;
}

static int check_empty(void *unused)
{
    (void)unused;
    struct lwe_compiler_registration taken = lwe_take_compiler();
    return taken.compile != NULL || taken.release != NULL || taken.userdata != NULL;
}

int main(void)
{
    assert(mpv_lwe_async_abi_version() == 1);
    assert(mpv_lwe_frame_status_v1() == LWE_FRAME_NO_FRAME);

    struct calls first = {.mode = LWE_COMPILE_READY, .lease = 11, .program = 123};
    struct calls second = {.mode = LWE_COMPILE_READY, .lease = 21, .program = 456};
    assert(mpv_lwe_set_compiler_v1(compile, NULL, &first) < 0);
    assert(mpv_lwe_set_compiler_v1(compile, release, &first) == 0);

    thrd_t other;
    int thread_result;
    assert(thrd_create(&other, check_empty, NULL) == thrd_success);
    assert(thrd_join(other, &thread_result) == thrd_success);
    assert(thread_result == 0);

    struct lwe_compiler_registration a = lwe_take_compiler();
    assert(a.userdata == &first);
    assert(lwe_take_compiler().compile == NULL);
    assert(mpv_lwe_set_compiler_v1(compile, release, &second) == 0);
    struct lwe_compiler_registration b = lwe_take_compiler();
    assert(b.userdata == &second);
    assert(mpv_lwe_set_compiler_v1(NULL, NULL, NULL) == 0);
    assert(a.userdata == &first);
    assert(lwe_take_compiler().compile == NULL);

    unsigned program;
    struct lwe_program_lease lease;
    assert(lwe_request_lease(&a, "vertex", "fragment", NULL, NULL, 0,
                             &program, &lease) == LWE_COMPILE_READY);
    assert(program == 123 && lease.id == 11);
    lwe_release_lease(&lease);
    lwe_release_lease(&lease);
    assert(first.releases == 1 && second.releases == 0);

    second.program = 0; // Ready failed before the native pass could adopt it.
    assert(lwe_request_lease(&b, "vertex", "fragment", NULL, NULL, 0,
                             &program, &lease) == LWE_COMPILE_FAILED);
    assert(second.releases == 1 && lease.id == 0);

    second.mode = LWE_COMPILE_PENDING;
    second.program = 0;
    second.lease = 0;
    assert(lwe_request_lease(&b, "vertex", "fragment", NULL, NULL, 0,
                             &program, &lease) == LWE_COMPILE_PENDING);
    assert(second.releases == 1 && lease.id == 0);

    second.mode = -7;
    assert(lwe_request_lease(&b, "vertex", "fragment", NULL, NULL, 0,
                             &program, &lease) == LWE_COMPILE_FAILED);
    assert(second.releases == 1 && lease.id == 0);
    struct lwe_compile_attempt attempt = {0};
    first.mode = LWE_COMPILE_PENDING;
    assert(lwe_request_attempt(&attempt, &a, "vertex", "fragment", NULL, NULL,
                               0, &program, &lease) == LWE_COMPILE_PENDING);
    assert(first.requests == 2 && !lease.id && !program);
    assert(lwe_request_attempt(&attempt, &b, "other", "other", NULL, NULL,
                               0, &program, &lease) == LWE_COMPILE_PENDING);
    assert(second.requests == 3 && !lease.id && !program);

    // The next render attempt may retry the first missing request.
    attempt = (struct lwe_compile_attempt){0};
    first.mode = LWE_COMPILE_READY;
    assert(lwe_request_attempt(&attempt, &a, "vertex", "fragment", NULL, NULL,
                               0, &program, &lease) == LWE_COMPILE_READY);
    assert(first.requests == 3 && lease.id == first.lease);
    lwe_release_lease(&lease);
    assert(first.releases == 2);
    puts("PASS borrowed program ownership, per-thread registration and first miss barrier");
}
