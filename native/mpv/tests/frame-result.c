#include <assert.h>
#include <stdio.h>

#include "video/out/lwe_frame_result.h"

int main(void)
{
    struct lwe_frame_result result = {0};
    assert(lwe_finish_frame(result) == LWE_FRAME_NO_FRAME);
    result.has_video = true;
    assert(lwe_finish_frame(result) == LWE_FRAME_FAILED);
    result.pending = true;
    assert(lwe_finish_frame(result) == LWE_FRAME_PENDING);
    result.final_draw = true;
    result.needs_blit = true;
    assert(lwe_finish_frame(result) == LWE_FRAME_PENDING);
    result.pending = false;
    assert(lwe_finish_frame(result) == LWE_FRAME_FAILED);
    result.final_blit = true;
    assert(lwe_finish_frame(result) == LWE_FRAME_COMPLETE);
    result.failed = true;
    assert(lwe_finish_frame(result) == LWE_FRAME_FAILED);
    puts("PASS frame status requires successful final raster and selected blit");
}
