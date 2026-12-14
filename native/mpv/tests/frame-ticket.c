#include <assert.h>
#include <stdio.h>

#include "video/out/lwe_frame_ticket.h"

int main(void)
{
    struct lwe_frame_ticket current = {0};
    struct lwe_frame_ticket pending = current;
    assert(lwe_same_frame(current, pending));

    // The VO can advance during an asynchronous attempt. A later success
    // for the old ticket must not commit the new candidate.
    lwe_invalidate_frame(&current);
    assert(!lwe_same_frame(current, pending));
    struct lwe_frame_ticket newer = current;
    assert(lwe_same_frame(current, newer));

    // Reset/reconfigure invalidates the ticket even if a retained frame
    // still has the same libmpv frame_id.
    lwe_invalidate_frame(&current);
    assert(!lwe_same_frame(current, newer));
    int64_t deadline = lwe_frame_deadline(true, false, 650, 50);
    assert(deadline == 700);
    assert(!lwe_frame_expired(deadline, 699));
    assert(lwe_frame_expired(deadline, 700)); // expires during draw
    assert(lwe_frame_expired(deadline, 844)); // late numbered frame
    assert(lwe_flip_deadline(deadline, 650, 200) == 700);
    assert(lwe_flip_deadline(1000, 650, 200) == 850);
    assert(lwe_flip_deadline(0, 650, 200) == 850);
    assert(lwe_flip_deadline(0, INT64_MAX - 1, 200) == INT64_MAX);

    assert(!lwe_frame_deadline(false, false, 650, 50));
    assert(!lwe_frame_deadline(true, true, 650, 50)); // paused or still
    assert(!lwe_frame_deadline(true, false, 0, 50));
    assert(!lwe_frame_deadline(true, false, 650, -1));
    assert(!lwe_frame_deadline(true, false, 650, 0));
    assert(!lwe_frame_deadline(true, false, INT64_MAX - 1, 50));
    assert(!lwe_frame_deadline(true, false, 650, 0x1p63));
    assert(lwe_unconsumed_frame(700, 701, false) == LWE_DROP_FRAME);
    assert(lwe_unconsumed_frame(700, 701, true) == LWE_DEFER_FRAME);
    assert(lwe_unconsumed_frame(700, 701, false) == LWE_DROP_FRAME); // resumed
    assert(lwe_unconsumed_frame(0, 850, false) == LWE_KEEP_STILL_FRAME);
    assert(lwe_unconsumed_frame(1000, 850, false) == LWE_DEFER_FRAME);
    assert(lwe_unconsumed_frame(1000, 1000, false) == LWE_DROP_FRAME);

    // The VO can discard a timed frame while GL is still drawing it.
    // Its completed image is usable, but it no longer owns the queue slot.
    struct lwe_frame_ticket drawing = current;
    lwe_advance_frame(&current); // deadline
    lwe_advance_frame(&current); // newer frame queued
    assert(!lwe_same_frame(current, drawing));
    assert(lwe_same_playback(current, drawing));
    lwe_invalidate_frame(&current); // seek or reconfigure
    assert(!lwe_same_playback(current, drawing));

    struct lwe_swap_credit credit = {0};
    assert(!lwe_report_swap(&credit));
    lwe_offer_swap(&credit, false, true); // retained redraw
    assert(!lwe_report_swap(&credit));
    lwe_offer_swap(&credit, true, false); // queued redraw, repeat or no image
    assert(!lwe_report_swap(&credit));
    lwe_offer_swap(&credit, true, true);
    assert(lwe_report_swap(&credit));
    assert(!lwe_report_swap(&credit));

    lwe_offer_swap(&credit, true, true);
    lwe_expire_swap(&credit); // superseded render, reset, or expired wait
    assert(!lwe_report_swap(&credit));
    puts("PASS retained frame ticket invalidation and one-shot swap credit and frame deadline");
}
