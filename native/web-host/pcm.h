#pragma once

#include <atomic>
#include <cstddef>
#include <cstdint>
#include <cstdio>
#include <memory>
#include <string_view>

namespace web_host {
class WakeSignal;
// PCM shared memory contract, version 1, with crates/media/src/web/pcm.rs.
// Header: 64 bytes. Slots: 16 * 4096 bytes, with 64-byte metadata followed
// by stereo planar float32 PCM. A reader must release a slot before reuse.
class Pcm {
public:
    static constexpr int channels = 2;
    static constexpr int rate = 48'000;
    static constexpr int frames = 480;

    Pcm (int fd, uint64_t session, bool trace_enabled = false, std::shared_ptr<WakeSignal> wake = {});
    ~Pcm ();
    Pcm (const Pcm&) = delete;
    Pcm& operator= (const Pcm&) = delete;

    void start (int actual_channels, int actual_rate, int actual_frames) noexcept;
    void packet (const float* const* data, int actual_frames, int64_t pts) noexcept;
    void stop () noexcept;
    void beginClose () noexcept;
    void captureError (std::u16string_view message) noexcept;
    void traceParameters () noexcept;
    void traceLoaded () noexcept;
    // Call only after the CEF callback threads have stopped.
    void dumpTrace (std::FILE* output) const noexcept;

    bool active () const noexcept;
    uint32_t error () const noexcept;

private:
    class Trace;
    enum Error : uint32_t { Overflow = 1, Invalid = 2, Capture = 3 };
    void fail (Error code) noexcept;

    uint8_t* data_;
    const uint64_t session_;
    const std::unique_ptr<Trace> trace_;
    const std::shared_ptr<WakeSignal> wake_;
    std::atomic_flag callback_;
    std::atomic_flag closing_;
    uint64_t generation_ = 0, sequence_ = 0;
    int64_t last_pts_ = 0;
    size_t next_slot_ = 0;
};
}
