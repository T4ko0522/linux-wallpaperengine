#pragma once
#include <algorithm>
#include <cmath>
#include <cstdint>
#include <numeric>
#include <optional>
#include <span>

namespace WallpaperEngine::Render::Objects {
// A script detaches this object from the scene clock until join() is called.
class TextureAnimationClock {
public:
    [[nodiscard]] double time (double sceneTime) const {
	return m_joined ? sceneTime : m_position + (m_playing ? (sceneTime - m_anchor) * m_rate : 0);
    }
    [[nodiscard]] bool playing () const { return m_playing; }
    [[nodiscard]] double rate () const { return m_rate; }
    // setFrame must select the requested frame even at an exact duration boundary.
    [[nodiscard]] std::optional<uint32_t> forcedFrame (double sceneTime) const {
	return !m_joined && (!m_playing || sceneTime == m_anchor) ? m_frame : std::nullopt;
    }
    [[nodiscard]] uint32_t frame (double sceneTime, std::span<const float> durations) const {
	if (const auto forced = forcedFrame (sceneTime)) {
	    return *forced;
	}
	const double duration = std::accumulate (durations.begin (), durations.end (), 0.0);
	double remaining = std::fmod (time (sceneTime), duration);
	for (uint32_t index = 0; index < durations.size (); ++index) {
	    remaining -= durations[index];
	    if (!(remaining > 0)) {
		return index;
	    }
	}
	return 0;
    }
    void play (double sceneTime) {
	detach (sceneTime);
	m_playing = true;
    }
    void pause (double sceneTime) {
	detach (sceneTime);
	m_playing = false;
    }
    void stop (double sceneTime) {
	detach (sceneTime);
	m_position = 0;
	m_frame = 0;
	m_playing = false;
    }
    void setRate (double sceneTime, double rate) {
	detach (sceneTime);
	m_rate = rate;
    }
    void setFrame (double sceneTime, uint32_t frame, std::span<const float> durations) {
	detach (sceneTime);
	if (durations.empty ()) {
	    return;
	}
	frame = std::min (frame, static_cast<uint32_t> (durations.size () - 1));
	m_position = std::accumulate (durations.begin (), durations.begin () + frame, 0.0);
	m_frame = frame;
    }
    void join () { *this = TextureAnimationClock {}; }

private:
    void detach (double sceneTime) {
	const auto frame = forcedFrame (sceneTime);
	m_position = time (sceneTime);
	m_anchor = sceneTime;
	m_frame = frame;
	m_joined = false;
    }
    bool m_joined = true;
    bool m_playing = true;
    double m_position = 0;
    double m_anchor = 0;
    double m_rate = 1;
    std::optional<uint32_t> m_frame;
};
}
