#define _POSIX_C_SOURCE 200809L

#include <assert.h>
#include <stdbool.h>
#include <stdio.h>
#include <time.h>

#include "mpv/client.h"
#include "mpv/render.h"

static void expect_size(mpv_handle *mpv, mpv_render_context *render,
                        int64_t width, int64_t height)
{
    int size[] = {128, 96};
    size_t stride = 128 * 4;
    _Alignas(64) unsigned char pixels[96 * 128 * 4];
    int no_block = 0;
    mpv_render_param params[] = {
        {MPV_RENDER_PARAM_SW_SIZE, size},
        {MPV_RENDER_PARAM_SW_FORMAT, "rgb0"},
        {MPV_RENDER_PARAM_SW_STRIDE, &stride},
        {MPV_RENDER_PARAM_SW_POINTER, pixels},
        {MPV_RENDER_PARAM_BLOCK_FOR_TARGET_TIME, &no_block},
        {0},
    };

    for (int i = 0; i < 500; i++) {
        bool matched = false;
        const mpv_event *event;
        while ((event = mpv_wait_event(mpv, 0))->event_id != MPV_EVENT_NONE) {
            if (event->event_id != MPV_EVENT_VIDEO_RECONFIG)
                continue;
            int64_t actual_width, actual_height;
            if (mpv_get_property(mpv, "dwidth", MPV_FORMAT_INT64, &actual_width) == 0 &&
                mpv_get_property(mpv, "dheight", MPV_FORMAT_INT64, &actual_height) == 0 &&
                actual_width == width && actual_height == height) {
                matched = true;
                break;
            }
        }
        assert(mpv_render_context_render(render, params) == 0);
        mpv_render_context_report_swap(render);
        if (matched)
            return;
        nanosleep(&(struct timespec){.tv_nsec = 10000000}, NULL);
    }
    assert(!"libmpv did not report the expected display dimensions");
}

int main(void)
{
    mpv_handle *mpv = mpv_create();
    assert(mpv);
    assert(mpv_set_option_string(mpv, "config", "no") == 0);
    assert(mpv_set_option_string(mpv, "vo", "libmpv") == 0);
    assert(mpv_set_option_string(mpv, "audio", "no") == 0);
    assert(mpv_set_option_string(mpv, "pause", "yes") == 0);
    assert(mpv_initialize(mpv) == 0);

    mpv_render_param init[] = {
        {MPV_RENDER_PARAM_API_TYPE, (void *)MPV_RENDER_API_TYPE_SW},
        {0},
    };
    mpv_render_context *render = NULL;
    assert(mpv_render_context_create(&render, mpv, init) == 0);

    int64_t size;
    assert(mpv_get_property(mpv, "dwidth", MPV_FORMAT_INT64, &size) == MPV_ERROR_PROPERTY_UNAVAILABLE);

    const char *first[] = {"loadfile", "av://lavfi:testsrc=size=48x32,setsar=2/1", NULL};
    assert(mpv_command(mpv, first) == 0);
    expect_size(mpv, render, 96, 32);

    const char *filter[] = {"vf", "add", "hflip", NULL};
    assert(mpv_command(mpv, filter) == 0);
    expect_size(mpv, render, 96, 32);

    const char *second[] = {"loadfile", "av://lavfi:testsrc=size=64x48,setsar=1/2", NULL};
    assert(mpv_command(mpv, second) == 0);
    expect_size(mpv, render, 64, 96);

    mpv_render_context_free(render);
    assert(mpv_get_property(mpv, "dwidth", MPV_FORMAT_INT64, &size) == MPV_ERROR_PROPERTY_UNAVAILABLE);
    assert(mpv_get_property(mpv, "dheight", MPV_FORMAT_INT64, &size) == MPV_ERROR_PROPERTY_UNAVAILABLE);
    mpv_terminate_destroy(mpv);
    puts("PASS display dimensions follow libmpv video reconfiguration");
}
