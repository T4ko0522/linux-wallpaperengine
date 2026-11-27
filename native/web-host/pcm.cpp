#include "pcm.h"
#include "session_wake.h"

#include <algorithm>
#include <array>
#include <bit>
#include <cinttypes>
#include <cmath>
#include <cstring>
#include <fcntl.h>
#include <limits>
#include <stdexcept>
#include <sys/mman.h>
#include <sys/stat.h>
#include <time.h>

namespace web_host {
namespace {
    constexpr size_t header = 64, slot_count = 16, stride = 4096;
    constexpr size_t bytes = header + slot_count * stride;
    constexpr size_t error_offset = 24, active_offset = 28, packets_offset = 32, stops_offset = 36;
    constexpr size_t close_errors_offset = 40;
    constexpr uint32_t free = 0, writing = 1, ready = 2, reading = 3;
    constexpr uint64_t payload_bytes = Pcm::channels * Pcm::frames * sizeof (float);
    static_assert (std::endian::native == std::endian::little);
    static_assert (sizeof (float) == 4 && std::numeric_limits<float>::is_iec559);
    static_assert (__atomic_always_lock_free (sizeof (uint32_t), nullptr));

    uint32_t* word (uint8_t* data, size_t offset) noexcept { return reinterpret_cast<uint32_t*> (data + offset); }

    template <class T> T get (const uint8_t* data, size_t offset) noexcept {
	T value;
	std::memcpy (&value, data + offset, sizeof value);
	return value;
    }

    template <class T> void put (uint8_t* data, size_t offset, T value) noexcept {
	std::memcpy (data + offset, &value, sizeof value);
    }

    // CEF serializes start, delivery and stop across its capture and UI
    // threads. Detect a contract violation without waiting on either thread.
    class Callback {
    public:
	explicit Callback (std::atomic_flag& flag) :
	    flag_ (flag), entered_ (!flag.test_and_set (std::memory_order_acquire)) { }
	~Callback () {
	    if (entered_) {
		flag_.clear (std::memory_order_release);
	    }
	}
	explicit operator bool () const { return entered_; }

    private:
	std::atomic_flag& flag_;
	const bool entered_;
    };
}

class Pcm::Trace {
public:
    static constexpr uint64_t packet_limit = 16;
    enum Event { Parameters, Loaded, Start, Packet, Stop, Failure, ClosingSocket };

    static uint64_t now () noexcept {
	timespec time {};
	if (clock_gettime (CLOCK_MONOTONIC, &time) != 0) {
	    return 0;
	}
	return uint64_t (time.tv_sec) * 1'000'000'000 + uint64_t (time.tv_nsec);
    }

    void event (Event kind, uint64_t generation = 0, uint64_t sequence = 0, uint32_t error = 0) noexcept {
	append ({ .kind = kind, .mono_ns = now (), .generation = generation, .sequence = sequence, .error = error });
    }

    void
    packet (uint64_t mono_ns, uint64_t generation, uint64_t sequence, int64_t pts, const float* const* data) noexcept {
	Record record {
	    .kind = Packet, .mono_ns = mono_ns, .generation = generation, .sequence = sequence, .pts = pts
	};
	// Non-cryptographic FNV-1a over the exact little-endian planar f32 bytes.
	record.checksum = 14695981039346656037ULL;
	for (int channel = 0; channel < channels; ++channel) {
	    const auto* bytes = reinterpret_cast<const unsigned char*> (data[channel]);
	    for (size_t i = 0; i < frames * sizeof (float); ++i) {
		record.checksum = (record.checksum ^ bytes[i]) * 1099511628211ULL;
	    }
	    for (int frame = 0; frame < frames; ++frame) {
		const double sample = data[channel][frame];
		record.peak[channel] = std::max (record.peak[channel], std::abs (sample));
		record.energy[channel] += sample * sample;
		record.nonzero[channel] += sample != 0;
	    }
	}
	append (record);
    }

    void dump (std::FILE* output, uint64_t session) const noexcept {
	constexpr auto prefix = "LWE_WEB_AUDIO_TRACE v=1";
	std::fprintf (
	    output, "%s event=header session=%" PRIu64 " clock=CLOCK_MONOTONIC packet_limit=%" PRIu64 "\n", prefix,
	    session, packet_limit
	);
	const uint32_t count = claimed_.load (std::memory_order_relaxed);
	for (uint32_t i = 0; i < count; ++i) {
	    const auto& record = records_[i];
	    constexpr const char* names[]
		= { "parameters", "loaded", "start", "packet", "stop", "failure", "closing_socket" };
	    if (record.kind == Packet) {
		std::fprintf (
		    output,
		    "%s event=packet session=%" PRIu64 " mono_ns=%" PRIu64 " generation=%" PRIu64 " sequence=%" PRIu64
		    " pts_ms=%" PRId64 " frames=%d nonzero_l=%u nonzero_r=%u"
		    " peak_l=%.17g peak_r=%.17g energy_l=%.17g energy_r=%.17g fnv1a64=%" PRIu64 "\n",
		    prefix, session, record.mono_ns, record.generation, record.sequence, record.pts, frames,
		    record.nonzero[0], record.nonzero[1], record.peak[0], record.peak[1], record.energy[0],
		    record.energy[1], record.checksum
		);
	    } else {
		std::fprintf (
		    output,
		    "%s event=%s session=%" PRIu64 " mono_ns=%" PRIu64 " generation=%" PRIu64 " sequence=%" PRIu64
		    " error=%u\n",
		    prefix, names[record.kind], session, record.mono_ns, record.generation, record.sequence,
		    record.error
		);
	    }
	}
	std::fprintf (
	    output, "%s event=footer session=%" PRIu64 " records=%u truncated=%d\n", prefix, session, count,
	    truncated_.test (std::memory_order_relaxed)
	);
    }

private:
    struct Record {
	Event kind;
	uint64_t mono_ns, generation, sequence;
	int64_t pts = 0;
	uint64_t checksum = 0;
	uint32_t error = 0;
	std::array<unsigned, channels> nonzero {};
	std::array<double, channels> peak {}, energy {};
    };

    void append (Record record) noexcept {
	auto index = claimed_.load (std::memory_order_relaxed);
	// A concurrent writer or a full buffer may drop a diagnostic record.
	// The worker reads these slots only after CEF has joined its threads.
	if (index == records_.size ()
	    || !claimed_.compare_exchange_strong (index, index + 1, std::memory_order_relaxed)) {
	    truncated_.test_and_set (std::memory_order_relaxed);
	    return;
	}
	records_[index] = record;
    }

    static_assert (std::atomic<uint32_t>::is_always_lock_free);
    std::array<Record, 128> records_ {};
    std::atomic<uint32_t> claimed_ { 0 };
    std::atomic_flag truncated_;
};

Pcm::Pcm (int fd, uint64_t session, bool trace_enabled, std::shared_ptr<WakeSignal> wake) :
    data_ (nullptr), session_ (session), trace_ (trace_enabled ? std::make_unique<Trace> () : nullptr),
    wake_ (std::move (wake)) {
    struct stat st {};
    const int seals = fcntl (fd, F_GET_SEALS);
    if (!session || fstat (fd, &st) || st.st_size != bytes || seals < 0
	|| (seals & (F_SEAL_SHRINK | F_SEAL_GROW)) != (F_SEAL_SHRINK | F_SEAL_GROW)) {
	throw std::runtime_error ("invalid sealed PCM descriptor");
    }
    void* mapping = mmap (nullptr, bytes, PROT_READ | PROT_WRITE, MAP_SHARED, fd, 0);
    if (mapping == MAP_FAILED) {
	throw std::runtime_error ("PCM mmap failed");
    }
    data_ = static_cast<uint8_t*> (mapping);
    if (get<uint32_t> (data_, 0) != 0x57455043 || get<uint32_t> (data_, 4) != 1
	|| get<uint32_t> (data_, 8) != slot_count || get<uint32_t> (data_, 12) != stride
	|| get<uint64_t> (data_, 16) != session_ || error () || active ()
	|| __atomic_load_n (word (data_, packets_offset), __ATOMIC_RELAXED)
	|| __atomic_load_n (word (data_, stops_offset), __ATOMIC_RELAXED)
	|| __atomic_load_n (word (data_, close_errors_offset), __ATOMIC_RELAXED)) {
	munmap (data_, bytes);
	throw std::runtime_error ("invalid PCM mapping header");
    }
    // Touch the fixed slot pages before invoking CEF, so first delivery does
    // not need to fault in an unallocated shared-memory page.
    for (size_t i = 0; i < slot_count; ++i) {
	auto* slot = word (data_, header + i * stride);
	if (__atomic_load_n (slot, __ATOMIC_RELAXED) != free) {
	    munmap (data_, bytes);
	    throw std::runtime_error ("invalid initial PCM slot state");
	}
	__atomic_store_n (slot, free, __ATOMIC_RELAXED);
    }
}

Pcm::~Pcm () { munmap (data_, bytes); }

bool Pcm::active () const noexcept { return __atomic_load_n (word (data_, active_offset), __ATOMIC_ACQUIRE) != 0; }

uint32_t Pcm::error () const noexcept { return __atomic_load_n (word (data_, error_offset), __ATOMIC_ACQUIRE); }

void Pcm::fail (Error code) noexcept {
    uint32_t expected = 0;
    const bool first_error = __atomic_compare_exchange_n (
	word (data_, error_offset), &expected, code, false, __ATOMIC_RELEASE, __ATOMIC_RELAXED
    );
    if (first_error && wake_) {
        wake_->notify ();
    }
    if (trace_ && first_error) {
	trace_->event (Trace::Failure, 0, 0, code);
    }
}

void Pcm::start (int actual_channels, int actual_rate, int actual_frames) noexcept {
    Callback callback (callback_);
    if (!callback || active () || generation_ == std::numeric_limits<uint64_t>::max ()) {
	fail (Invalid);
	return;
    }
    ++generation_;
    sequence_ = 0;
    last_pts_ = 0;
    if (trace_) {
	trace_->event (Trace::Start, generation_);
    }
    __atomic_store_n (word (data_, active_offset), 1, __ATOMIC_RELEASE);
    if (wake_) {
        wake_->notify ();
    }
    if (actual_channels != channels || actual_rate != rate || actual_frames != frames) {
	fail (Invalid);
    }
}

void Pcm::packet (const float* const* data, int actual_frames, int64_t pts) noexcept {
    const uint32_t delivered = __atomic_fetch_add (word (data_, packets_offset), 1, __ATOMIC_RELAXED);
    Callback callback (callback_);
    if (!callback || !active () || delivered == std::numeric_limits<uint32_t>::max ()) {
	fail (Invalid);
	return;
    }
    if (error ()) {
	return;
    }
    if (actual_frames != frames || pts <= 0 || pts < last_pts_ || !data || !data[0] || !data[1]) {
	fail (Invalid);
	return;
    }
    const bool trace_packet = trace_ && sequence_ < Trace::packet_limit;
    const uint64_t mono_ns = trace_packet ? Trace::now () : 0;
    for (int channel = 0; channel < channels; ++channel) {
	for (int frame = 0; frame < frames; ++frame) {
	    if (!std::isfinite (data[channel][frame])) {
		fail (Invalid);
		return;
	    }
	}
    }
    auto* slot = data_ + header + next_slot_ * stride;
    uint32_t expected = free;
    if (!__atomic_compare_exchange_n (word (slot, 0), &expected, writing, false, __ATOMIC_ACQUIRE, __ATOMIC_RELAXED)) {
	fail (expected == ready || expected == reading ? Overflow : Invalid);
	return;
    }
    put<uint32_t> (slot, 4, 1);
    put<uint32_t> (slot, 8, channels);
    put<uint32_t> (slot, 12, rate);
    put<uint32_t> (slot, 16, frames);
    put<uint32_t> (slot, 20, 1); // Unix epoch milliseconds, per CefAudioHandler.
    put (slot, 24, session_);
    put (slot, 32, generation_);
    put (slot, 40, ++sequence_);
    put (slot, 48, pts);
    put (slot, 56, payload_bytes);
    for (int channel = 0; channel < channels; ++channel) {
	std::memcpy (slot + 64 + channel * frames * sizeof (float), data[channel], frames * sizeof (float));
    }
    __atomic_store_n (word (slot, 0), ready, __ATOMIC_RELEASE);
    if (wake_) {
        wake_->notify ();
    }
    if (trace_packet) {
	trace_->packet (mono_ns, generation_, sequence_, pts, data);
    }
    next_slot_ = (next_slot_ + 1) % slot_count;
    last_pts_ = pts;
}

void Pcm::stop () noexcept {
    Callback callback (callback_);
    if (!callback || !active ()) {
	fail (Invalid);
	return;
    }
    auto* count = word (data_, stops_offset);
    const uint32_t stopped = __atomic_load_n (count, __ATOMIC_RELAXED);
    if (stopped == std::numeric_limits<uint32_t>::max ()) {
	fail (Invalid);
    } else {
	__atomic_store_n (count, stopped + 1, __ATOMIC_RELAXED);
    }
    __atomic_store_n (word (data_, active_offset), 0, __ATOMIC_RELEASE);
    if (wake_) {
        wake_->notify ();
    }
    if (trace_) {
	trace_->event (Trace::Stop, generation_, sequence_);
    }
}

void Pcm::beginClose () noexcept { closing_.test_and_set (std::memory_order_release); }

void Pcm::captureError (std::u16string_view message) noexcept {
    // CEF 135 destroys WebContents before stopping its audio capturer, so
    // normal browser closure can disconnect the capture socket first.
    if (closing_.test (std::memory_order_acquire) && active () && message == u"Socket closed unexpectedly") {
	__atomic_fetch_add (word (data_, close_errors_offset), 1, __ATOMIC_RELAXED);
	if (trace_) {
	    trace_->event (Trace::ClosingSocket);
	}
	return;
    }
    fail (Capture);
}

void Pcm::traceParameters () noexcept {
    if (trace_) {
	trace_->event (Trace::Parameters);
    }
}

void Pcm::traceLoaded () noexcept {
    if (trace_) {
	trace_->event (Trace::Loaded);
    }
}

void Pcm::dumpTrace (std::FILE* output) const noexcept {
    if (trace_) {
	trace_->dump (output, session_);
    }
}
}
