#include "pcm.h"
#include "session_wake.h"
#include <array>
#include <cassert>
#include <cstring>
#include <dirent.h>
#include <limits>
#include <sys/eventfd.h>
#include <sys/mman.h>
#include <sys/socket.h>
#include <thread>

namespace {
int countFds () {
    DIR* entries = opendir ("/proc/self/fd");
    assert (entries);
    int count = 0;
    while (readdir (entries)) {
	++count;
    }
    closedir (entries);
    return count;
}
uint64_t take (int fd) {
    uint64_t value = 0;
    const auto bytes = read (fd, &value, sizeof value);
    assert (bytes == sizeof value || (bytes < 0 && errno == EAGAIN));
    return value;
}
void descriptorContract () {
    for (int count : { 0, 1, 2, 3, 8 }) {
	const auto before = countFds ();
	int sockets[2];
	assert (socketpair (AF_UNIX, SOCK_STREAM | SOCK_CLOEXEC, 0, sockets) == 0);
	const int pcm = memfd_create ("pcm-test", MFD_CLOEXEC);
	const int wake = eventfd (0, EFD_CLOEXEC | EFD_NONBLOCK);
	std::array<int, 8> fds;
	fds.fill (wake);
	fds[0] = pcm;
	char byte = 1;
	iovec data { &byte, 1 };
	alignas (cmsghdr) char control[CMSG_SPACE (sizeof (int) * 8)] {};
	msghdr sent {};
	sent.msg_iov = &data;
	sent.msg_iovlen = 1;
	if (count) {
	    sent.msg_control = control;
	    sent.msg_controllen = CMSG_SPACE (sizeof (int) * count);
	    auto* header = CMSG_FIRSTHDR (&sent);
	    header->cmsg_level = SOL_SOCKET;
	    header->cmsg_type = SCM_RIGHTS;
	    header->cmsg_len = CMSG_LEN (sizeof (int) * count);
	    std::memcpy (CMSG_DATA (header), fds.data (), sizeof (int) * count);
	}
	assert (sendmsg (sockets[0], &sent, MSG_NOSIGNAL) == 1);
	alignas (cmsghdr) char received[CMSG_SPACE (sizeof (int) * 2)] {};
	msghdr msg {};
	msg.msg_iov = &data;
	msg.msg_iovlen = 1;
	msg.msg_control = received;
	msg.msg_controllen = sizeof received;
	assert (recvmsg (sockets[1], &msg, MSG_CMSG_CLOEXEC) == 1);
	{
	    web_host::SessionDescriptors descriptors;
	    bool accepted = false;
	    try {
		descriptors.receive (msg, true);
		accepted = true;
	    } catch (const std::runtime_error&) { }
	    assert (accepted == (count == 2));
	    if (accepted) {
		assert (fcntl (descriptors.pcmFd (), F_GETFD) & FD_CLOEXEC);
		auto signal = descriptors.wake ();
		std::thread writer ([signal] { signal->notify (); });
		writer.join ();
		assert (take (wake) == 1);
		msghdr empty {};
		descriptors.receive (empty, false);
		// Ancillary data is valid only on the isolated first byte.
		assert (sendmsg (sockets[0], &sent, MSG_NOSIGNAL) == 1);
		msg.msg_controllen = sizeof received;
		assert (recvmsg (sockets[1], &msg, MSG_CMSG_CLOEXEC) == 1);
		const auto held = countFds ();
		bool rejected = false;
		try {
		    descriptors.receive (msg, false);
		} catch (const std::runtime_error&) {
		    rejected = true;
		}
		assert (rejected && countFds () == held - 2);
		signal->notify ();
		assert (take (wake) == 1);
	    }
	}
	close (pcm);
	close (wake);
	close (sockets[0]);
	close (sockets[1]);
	assert (countFds () == before);
    }
}
void saturatedWakeDoesNotBlock () {
    const int fd = eventfd (0, EFD_CLOEXEC | EFD_NONBLOCK);
    web_host::WakeSignal signal { web_host::OwnedFd (fd) };
    uint64_t maximum = std::numeric_limits<uint64_t>::max () - 1;
    assert (write (fd, &maximum, sizeof maximum) == sizeof maximum);
    signal.notify ();
    assert (take (fd) == maximum);
    signal.notify ();
    assert (take (fd) == 1);
}
void requiresNonblockingEventfd () {
    for (bool blocking : { false, true }) {
	const auto before = countFds ();
	bool accepted = false;
	try {
	    const int fd = blocking ? eventfd (0, EFD_CLOEXEC) : memfd_create ("not-an-eventfd", MFD_CLOEXEC);
	    assert (fd >= 0);
	    if (!blocking) {
		assert (fcntl (fd, F_SETFL, O_NONBLOCK) == 0);
	    }
	    web_host::WakeSignal signal { web_host::OwnedFd (fd) };
	    accepted = true;
	} catch (const std::runtime_error&) { }
	assert (!accepted);
	assert (countFds () == before);
    }
}
void pcmPublicationWakesAfterStateIsVisible () {
    constexpr size_t bytes = 65600;
    const int pcm = memfd_create ("pcm-wake-test", MFD_CLOEXEC | MFD_ALLOW_SEALING);
    assert (ftruncate (pcm, bytes) == 0);
    assert (fcntl (pcm, F_ADD_SEALS, F_SEAL_SHRINK | F_SEAL_GROW | F_SEAL_SEAL) == 0);
    auto* data = static_cast<unsigned char*> (mmap (nullptr, bytes, PROT_READ | PROT_WRITE, MAP_SHARED, pcm, 0));
    assert (data != MAP_FAILED);
    const uint32_t header[] = { 0x57455043, 1, 16, 4096 };
    std::memcpy (data, header, sizeof header);
    const uint64_t identity = 7;
    std::memcpy (data + 16, &identity, sizeof identity);
    const int wake = eventfd (0, EFD_NONBLOCK | EFD_CLOEXEC);
    auto signal = std::make_shared<web_host::WakeSignal> (web_host::OwnedFd (wake));
    {
	web_host::Pcm stream (pcm, identity, false, signal);
	assert (take (wake) == 0);
	stream.start (2, 48000, 480);
	assert (take (wake) == 1);
	assert (__atomic_load_n (reinterpret_cast<uint32_t*> (data + 28), __ATOMIC_ACQUIRE) == 1);
	std::array<float, 480> left {}, right {};
	const float* channels[] = { left.data (), right.data () };
	stream.packet (channels, 480, 1000);
	assert (take (wake) == 1);
	assert (__atomic_load_n (reinterpret_cast<uint32_t*> (data + 64), __ATOMIC_ACQUIRE) == 2);
	stream.stop ();
	assert (take (wake) == 1);
	assert (__atomic_load_n (reinterpret_cast<uint32_t*> (data + 28), __ATOMIC_ACQUIRE) == 0);
	stream.captureError (u"failure");
	assert (take (wake) == 1 && stream.error () != 0);
	stream.captureError (u"again");
	assert (take (wake) == 0);
    }
    munmap (data, bytes);
    close (pcm);
}
}
int main () {
    descriptorContract ();
    saturatedWakeDoesNotBlock ();
    requiresNonblockingEventfd ();
    pcmPublicationWakesAfterStateIsVisible ();
}
