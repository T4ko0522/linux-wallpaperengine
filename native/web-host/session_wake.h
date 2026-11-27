#pragma once
#include <array>
#include <cerrno>
#include <cstdint>
#include <cstdio>
#include <cstring>
#include <fcntl.h>
#include <memory>
#include <stdexcept>
#include <sys/socket.h>
#include <unistd.h>
#include <utility>

namespace web_host {
class OwnedFd {
public:
    explicit OwnedFd (int fd = -1) noexcept : fd_ (fd) { }
    ~OwnedFd () {
	if (fd_ >= 0) {
	    close (fd_);
	}
    }
    OwnedFd (const OwnedFd&) = delete;
    OwnedFd& operator= (const OwnedFd&) = delete;
    OwnedFd (OwnedFd&& other) noexcept : fd_ (std::exchange (other.fd_, -1)) { }
    OwnedFd& operator= (OwnedFd&& other) noexcept {
	if (this != &other) {
	    if (fd_ >= 0) {
		close (fd_);
	    }
	    fd_ = std::exchange (other.fd_, -1);
	}
	return *this;
    }
    int get () const noexcept { return fd_; }

private:
    int fd_;
};

// Kept alive through CEF shutdown by the worker and its PCM callbacks.
class WakeSignal {
public:
    explicit WakeSignal (OwnedFd fd) : fd_ (std::move (fd)) {
	const auto flags = fcntl (fd_.get (), F_GETFL);
	std::array<char, 64> path {};
	std::array<char, 64> target {};
	std::snprintf (path.data (), path.size (), "/proc/self/fd/%d", fd_.get ());
	const auto count = readlink (path.data (), target.data (), target.size ());
	constexpr char eventfd_name[] = "anon_inode:[eventfd]";
	if (flags < 0 || !(flags & O_NONBLOCK) || count != sizeof (eventfd_name) - 1
	    || std::memcmp (target.data (), eventfd_name, sizeof (eventfd_name) - 1)) {
	    throw std::runtime_error ("notification descriptor must be a nonblocking eventfd");
	}
    }
    void notify () const noexcept {
	const uint64_t one = 1;
	ssize_t count;
	do {
	    count = write (fd_.get (), &one, sizeof one);
	} while (count < 0 && errno == EINTR);
	// EAGAIN means the counter already contains an unconsumed wake.
	// The worker owns the descriptor until CEF joins callback threads.
    }

private:
    OwnedFd fd_;
};

// Version 3 attaches PCM memory then an eventfd to the first init byte.
class SessionDescriptors {
public:
    void receive (msghdr& message, bool first_byte) {
	std::array<OwnedFd, 2> received;
	size_t count = 0;
	bool valid = !(message.msg_flags & MSG_CTRUNC);
	for (auto* control = CMSG_FIRSTHDR (&message); control; control = CMSG_NXTHDR (&message, control)) {
	    if (control->cmsg_level != SOL_SOCKET || control->cmsg_type != SCM_RIGHTS
		|| control->cmsg_len < CMSG_LEN (0)) {
		valid = false;
		continue;
	    }
	    const auto bytes = control->cmsg_len - CMSG_LEN (0);
	    valid &= bytes % sizeof (int) == 0;
	    for (size_t i = 0; i < bytes / sizeof (int); ++i) {
		int fd;
		std::memcpy (&fd, CMSG_DATA (control) + i * sizeof (int), sizeof fd);
		OwnedFd descriptor (fd);
		if (count < received.size ()) {
		    received[count] = std::move (descriptor);
		} else {
		    valid = false;
		}
		++count;
	    }
	}
	if (!valid || (first_byte ? count != 2 || pcm_.get () >= 0 || wake_ : count != 0)) {
	    throw std::runtime_error ("invalid init descriptor data");
	}
	if (first_byte) {
	    auto wake = std::make_shared<WakeSignal> (std::move (received[1]));
	    pcm_ = std::move (received[0]);
	    wake_ = std::move (wake);
	}
    }
    int pcmFd () const {
	if (pcm_.get () < 0) {
	    throw std::runtime_error ("missing PCM descriptor");
	}
	return pcm_.get ();
    }
    void closePcm () noexcept { pcm_ = OwnedFd (); }
    std::shared_ptr<WakeSignal> wake () const {
	if (!wake_) {
	    throw std::runtime_error ("missing notification descriptor");
	}
	return wake_;
    }

private:
    OwnedFd pcm_;
    std::shared_ptr<WakeSignal> wake_;
};
}
