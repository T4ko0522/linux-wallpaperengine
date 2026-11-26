#include "WallpaperEngine/Render/Objects/TextureAnimationClock.h"
#include <array>
#include <cassert>
#include <cmath>

using WallpaperEngine::Render::Objects::TextureAnimationClock;
int main () {
    const std::array durations { 0.25f, 0.5f, 0.25f };
    TextureAnimationClock first, second;
    assert (first.time (1.5) == second.time (1.5));
    assert (first.frame (0.3, durations) == 1);
    first.pause (0.3);
    assert (!first.playing ());
    assert (first.frame (5, durations) == 1);
    first.setFrame (5, 2, durations);
    assert (first.frame (6, durations) == 2);
    assert (second.frame (6, durations) == 0);
    first.play (6);
    assert (first.frame (6, durations) == 2);
    assert (first.frame (6.1, durations) == 2);
    first.setRate (6.1, 2);
    assert (std::abs (first.time (6.2) - 1.05) < 1e-9);
    first.stop (6.2);
    assert (!first.playing () && first.frame (7, durations) == 0);
    first.play (7);
    assert (std::abs (first.time (7.2) - 0.4) < 1e-9);
    first.join ();
    assert (first.playing () && first.rate () == 1);
    assert (first.time (9) == second.time (9));
    return 0;
}
