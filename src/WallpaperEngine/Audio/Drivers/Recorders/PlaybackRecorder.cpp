#include "PlaybackRecorder.h"

#include <algorithm>
#include <numeric>

namespace WallpaperEngine::Audio::Drivers::Recorders {
void PlaybackRecorder::update () { }

const Spectrum& PlaybackRecorder::spectrum (AudioChannel channel) const {
    switch (channel) {
	case AudioChannel::Left:
	    return m_left;
	case AudioChannel::Right:
	    return m_right;
	default:
	    return m_average;
    }
}

void PlaybackRecorder::setBands (const Spectrum& left, const Spectrum& right) {
    m_left = left;
    m_right = right;
    const auto average = [] (float l, float r) { return std::midpoint (l, r); };
    std::ranges::transform (left.audio16, right.audio16, m_average.audio16.begin (), average);
    std::ranges::transform (left.audio32, right.audio32, m_average.audio32.begin (), average);
    std::ranges::transform (left.audio64, right.audio64, m_average.audio64.begin (), average);
}
} // namespace WallpaperEngine::Audio::Drivers::Recorders
