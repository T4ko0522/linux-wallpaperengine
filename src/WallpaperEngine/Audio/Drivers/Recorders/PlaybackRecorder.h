#pragma once

#include <array>

namespace WallpaperEngine::Audio::Drivers::Recorders {
enum class AudioChannel { Left, Right, Average };

struct Spectrum {
    std::array<float, 16> audio16 {};
    std::array<float, 32> audio32 {};
    std::array<float, 64> audio64 {};
};

class PlaybackRecorder {
public:
    virtual ~PlaybackRecorder () = default;

    virtual void update ();

    [[nodiscard]] const Spectrum& spectrum (AudioChannel channel) const;
    void setBands (const Spectrum& left, const Spectrum& right);

private:
    Spectrum m_left;
    Spectrum m_right;
    Spectrum m_average;
};
} // namespace WallpaperEngine::Audio::Drivers::Recorders
