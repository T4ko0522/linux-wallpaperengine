#include "pcm.h"

#include <array>
#include <cstring>
#include <fcntl.h>
#include <iostream>
#include <limits>
#include <memory>
#include <stdexcept>
#include <string>
#include <sys/mman.h>
#include <unistd.h>

namespace {
constexpr size_t bytes = 65'600;
constexpr uint64_t session = 0xdeadbeef;
constexpr int64_t pts = 1'794'508'800'123;

void check (bool condition, const char* message) {
    if (!condition) {
	throw std::runtime_error (message);
    }
}

template <class T> T get (const char* ptr, size_t offset) {
    T value;
    std::memcpy (&value, ptr + offset, sizeof value);
    return value;
}

struct Peer {
    Peer () {
	fd = memfd_create ("web-pcm-test", MFD_CLOEXEC | MFD_ALLOW_SEALING);
	check (fd >= 0, "memfd_create");
	check (ftruncate (fd, bytes) == 0, "ftruncate");
	check (fcntl (fd, F_ADD_SEALS, F_SEAL_SHRINK | F_SEAL_GROW | F_SEAL_SEAL) == 0, "seal");
	auto* address = mmap (nullptr, bytes, PROT_READ | PROT_WRITE, MAP_SHARED, fd, 0);
	check (address != MAP_FAILED, "mmap");
	data = static_cast<char*> (address);
	const uint32_t header[] = { 0x57455043, 1, 16, 4096 };
	std::memcpy (data, header, sizeof header);
	std::memcpy (data + 16, &session, sizeof session);
    }

    ~Peer () {
	munmap (data, bytes);
	close (fd);
    }

    uint32_t state (size_t offset) const {
	return __atomic_load_n (reinterpret_cast<const uint32_t*> (data + offset), __ATOMIC_ACQUIRE);
    }

    void release (size_t offset) {
	__atomic_store_n (reinterpret_cast<uint32_t*> (data + offset), 0, __ATOMIC_RELEASE);
    }

    int fd;
    char* data;
};

struct Tone {
    Tone () {
	left.fill (0.125f);
	right.fill (-0.25f);
    }

    std::array<float, 480> left, right;
    const float* channels[2] = { left.data (), right.data () };
};

std::string traceText (const web_host::Pcm& pcm) {
    const auto closeFile = [] (FILE* file) { fclose (file); };
    const std::unique_ptr<FILE, decltype (closeFile)> file (tmpfile (), closeFile);
    check (file != nullptr, "trace tmpfile");
    pcm.dumpTrace (file.get ());
    rewind (file.get ());
    std::string result;
    for (int c; (c = fgetc (file.get ())) != EOF;) {
	result.push_back (static_cast<char> (c));
    }
    return result;
}

void tracesStartupWithoutChangingPcm () {
    {
	Peer peer;
	web_host::Pcm pcm (peer.fd, session);
	pcm.traceParameters ();
	check (traceText (pcm).empty (), "trace is opt-in");
    }
    Peer peer;
    Tone tone;
    Tone silence;
    silence.left.fill (0);
    silence.right.fill (0);
    web_host::Pcm pcm (peer.fd, session, true);
    pcm.traceLoaded ();
    pcm.traceParameters ();
    pcm.start (2, 48'000, 480);
    pcm.packet (silence.channels, 480, pts);
    pcm.packet (tone.channels, 480, pts + 10);
    pcm.stop ();
    check (peer.state (64) == 2 && peer.state (64 + 4096) == 2, "zero and nonzero packets published");
    auto trace = traceText (pcm);
    check (
	trace.starts_with ("LWE_WEB_AUDIO_TRACE v=1 event=header session=3735928559 clock=CLOCK_MONOTONIC"),
	"versioned trace header"
    );
    const auto loaded = trace.find ("event=loaded");
    const auto params = trace.find ("event=parameters");
    const auto start = trace.find ("event=start");
    const auto zero = trace.find ("event=packet");
    const auto signal = trace.find ("event=packet", zero + 1);
    const auto stop = trace.find ("event=stop");
    const auto end = trace.find ("event=footer");
    check (
	loaded < params && params < start && start < zero && zero < signal && signal < stop && stop < end,
	"trace records CEF callback order"
    );
    check (
	trace.substr (zero, signal - zero).find ("nonzero_l=0 nonzero_r=0") != std::string::npos,
	"zero input remains visible"
    );
    check (
	trace.substr (signal, stop - signal).find ("nonzero_l=480 nonzero_r=480") != std::string::npos,
	"tone input remains visible"
    );
    uint64_t fnv = 14695981039346656037ULL;
    const auto* payload = reinterpret_cast<const unsigned char*> (peer.data + 64 + 4096 + 64);
    for (size_t i = 0; i < 3'840; ++i) {
	fnv = (fnv ^ payload[i]) * 1099511628211ULL;
    }
    check (
	trace.substr (signal, stop - signal).find ("fnv1a64=" + std::to_string (fnv)) != std::string::npos,
	"source checksum matches shared PCM"
    );
    for (size_t i = 0; i < 130; ++i) {
	pcm.traceLoaded ();
    }
    check (traceText (pcm).find ("records=128 truncated=1") != std::string::npos, "trace reports saturation");
}

void publishesPlanarAudio () {
    Peer peer;
    Tone tone;
    web_host::Pcm pcm (peer.fd, session);
    pcm.start (2, 48'000, 480);
    pcm.packet (tone.channels, 480, pts);

    check (peer.state (64) == 2, "first slot is ready");
    const auto* slot = peer.data + 64;
    check (get<uint32_t> (slot, 4) == 1 && get<uint32_t> (slot, 8) == 2, "format and channels");
    check (get<uint32_t> (slot, 12) == 48'000 && get<uint32_t> (slot, 16) == 480, "sample rate and frames");
    check (get<uint32_t> (slot, 20) == 1 && get<int64_t> (slot, 48) == pts, "presentation time");
    check (get<uint64_t> (slot, 24) == session && get<uint64_t> (slot, 32) == 1, "session and generation");
    check (get<uint64_t> (slot, 40) == 1 && get<uint64_t> (slot, 56) == 3'840, "sequence and payload bytes");
    check (get<float> (slot, 64) == 0.125f && get<float> (slot, 64 + 480 * 4) == -0.25f, "planar samples");
}

void restartsWithoutReusingUnreadAudio () {
    Peer peer;
    Tone tone;
    web_host::Pcm pcm (peer.fd, session);
    pcm.start (2, 48'000, 480);
    pcm.packet (tone.channels, 480, pts);
    pcm.stop ();
    check (peer.state (28) == 0 && peer.state (36) == 1, "first stream stopped");
    pcm.start (2, 48'000, 480);
    pcm.packet (tone.channels, 480, pts + 50);
    check (peer.state (28) == 1 && peer.state (32) == 2, "second stream active");
    check (peer.state (64) == 2 && get<uint64_t> (peer.data + 64, 32) == 1, "first packet remains readable");
    const size_t second_slot = 64 + 4096;
    check (peer.state (second_slot) == 2, "next slot contains second stream");
    check (
	get<uint64_t> (peer.data + second_slot, 32) == 2 && get<uint64_t> (peer.data + second_slot, 40) == 1,
	"new stream generation restarts sequence"
    );
    pcm.stop ();
    check (peer.state (28) == 0 && peer.state (36) == 2 && peer.state (24) == 0, "second stream stopped");
}

void fullRingDoesNotOverwriteUnreadPacket () {
    Peer peer;
    Tone tone;
    web_host::Pcm pcm (peer.fd, session);
    pcm.start (2, 48'000, 480);
    for (int i = 0; i < 16; ++i) {
	pcm.packet (tone.channels, 480, pts + i * 10);
    }
    check (peer.state (24) == 0, "exact capacity fits");
    tone.left[0] = 0.5f;
    pcm.packet (tone.channels, 480, pts + 160);
    check (peer.state (24) == 1 && peer.state (32) == 17, "overflow signaled");
    check (get<float> (peer.data + 64, 64) == 0.125f, "overflow must not change unread samples");
    peer.release (64);
    pcm.packet (tone.channels, 480, pts + 170);
    check (peer.state (24) == 1 && peer.state (64) == 0, "failure remains sticky after space becomes available");
    pcm.stop ();
}

void rejectsMalformedOrLateAudio () {
    Tone tone;
    {
	Peer peer;
	web_host::Pcm pcm (peer.fd, session);
	pcm.start (1, 48'000, 480);
	pcm.packet (tone.channels, 480, pts);
	check (peer.state (24) == 2 && peer.state (64) == 0, "nonstereo stream rejected");
    }
    {
	Peer peer;
	web_host::Pcm pcm (peer.fd, session);
	pcm.start (2, 48'000, 480);
	pcm.packet (nullptr, 481, pts);
	check (peer.state (24) == 2 && peer.state (64) == 0, "oversized packet rejected");
    }
    {
	Peer peer;
	web_host::Pcm pcm (peer.fd, session);
	pcm.start (2, 48'000, 480);
	tone.right[479] = std::numeric_limits<float>::infinity ();
	pcm.packet (tone.channels, 480, pts);
	check (peer.state (24) == 2 && peer.state (64) == 0, "nonfinite sample rejected");
    }
    {
	Peer peer;
	web_host::Pcm pcm (peer.fd, session);
	pcm.start (2, 48'000, 480);
	pcm.stop ();
	pcm.packet (tone.channels, 480, pts);
	check (
	    peer.state (24) == 2 && peer.state (64) == 0 && peer.state (32) == 1, "late callback detected and counted"
	);
    }
    {
	Peer peer;
	web_host::Pcm pcm (peer.fd, session);
	pcm.captureError (u"capture failed");
	check (peer.state (24) == 3, "CEF capture failure detected");
    }
}

void recognizesOnlyTheExpectedSocketCloseDuringShutdown () {
    {
	Peer peer;
	web_host::Pcm pcm (peer.fd, session);
	pcm.start (2, 48'000, 480);
	pcm.beginClose ();
	pcm.captureError (u"Socket closed unexpectedly");
	check (peer.state (24) == 0 && peer.state (40) == 1, "expected socket close is counted");
	check (peer.state (28) == 1 && peer.state (36) == 0, "socket close does not prove callback shutdown");
	pcm.stop ();
	check (peer.state (28) == 0 && peer.state (36) == 1, "stop callback proves stream stopped");
    }
    {
	Peer peer;
	web_host::Pcm pcm (peer.fd, session);
	pcm.start (2, 48'000, 480);
	pcm.captureError (u"Socket closed unexpectedly");
	pcm.beginClose ();
	check (peer.state (24) == 3 && peer.state (40) == 0, "premature socket close fails");
    }
    {
	Peer peer;
	web_host::Pcm pcm (peer.fd, session);
	pcm.start (2, 48'000, 480);
	pcm.beginClose ();
	pcm.captureError (u"Socket closed unexpectedly: additional detail");
	check (peer.state (24) == 3 && peer.state (40) == 0, "other capture failures remain fatal during close");
    }
    {
	Peer peer;
	web_host::Pcm pcm (peer.fd, session);
	pcm.start (2, 48'000, 480);
	pcm.beginClose ();
	pcm.stop ();
	pcm.captureError (u"Socket closed unexpectedly");
	check (peer.state (24) == 3 && peer.state (40) == 0, "socket error after stream stop is late");
    }
}
}

int main () {
    try {
	publishesPlanarAudio ();
	tracesStartupWithoutChangingPcm ();
	restartsWithoutReusingUnreadAudio ();
	fullRingDoesNotOverwriteUnreadPacket ();
	rejectsMalformedOrLateAudio ();
	recognizesOnlyTheExpectedSocketCloseDuringShutdown ();
    } catch (const std::exception& error) {
	std::cerr << error.what () << '\n';
	return 1;
    }
}
