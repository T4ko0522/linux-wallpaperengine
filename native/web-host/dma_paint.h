#pragma once
#include <bit>
#include <cerrno>
#include <chrono>
#include <cstdint>
#include <cstdlib>
#include <cstring>
#include <poll.h>
#include <stdexcept>
#include <sys/socket.h>

namespace web_host {
// Linux little-endian, one plane, premultiplied pixels with a top-left origin.
// The descriptor is borrowed until the parent returns a completion reply.
struct DmaPaint {
    uint64_t generation;
    uint64_t modifier;
    uint32_t width, height, fourcc, offset, stride, reserved;
};
static_assert (sizeof (DmaPaint) == 40 && std::endian::native == std::endian::little);

class DmaPaintSender {
public:
    DmaPaintSender (int fd, uint64_t capacity) : fd_ (fd), capacity_ (capacity) {
	int type;
	socklen_t length = sizeof type;
	sockaddr_storage address {};
	socklen_t address_length = sizeof address;
	if (getsockopt (fd_, SOL_SOCKET, SO_TYPE, &type, &length) < 0 || type != SOCK_SEQPACKET
	    || getsockname (fd_, reinterpret_cast<sockaddr*> (&address), &address_length) < 0
	    || address.ss_family != AF_UNIX
	    || getpeername (fd_, reinterpret_cast<sockaddr*> (&address), &address_length) < 0 || !capacity_) {
	    throw std::runtime_error ("invalid DMA paint socket/capacity");
	}
    }
    bool fits (uint32_t width, uint32_t height) const {
	return width && height && width <= INT32_MAX / 4 && height <= INT32_MAX
	    && static_cast<uint64_t> (width) * height * 4 <= capacity_;
    }
    bool stopped () const { return stopped_; }
    bool publish (const DmaPaint& paint, int descriptor) {
	if (stopped_) {
	    return false;
	}
	uint8_t pending;
	const auto ready = recv (fd_, &pending, 1, MSG_DONTWAIT | MSG_TRUNC);
	if (ready >= 0) {
	    if (ready == 1 && pending == 3) {
		stopped_ = true;
		return false;
	    }
	    fail ();
	}
	if (errno == EINTR) {
	    return false;
	}
	if (errno != EAGAIN && errno != EWOULDBLOCK) {
	    fail ();
	}

	iovec data { const_cast<DmaPaint*> (&paint), sizeof paint };
	alignas (cmsghdr) char ancillary[CMSG_SPACE (sizeof (int))] {};
	msghdr message {};
	message.msg_iov = &data;
	message.msg_iovlen = 1;
	message.msg_control = ancillary;
	message.msg_controllen = sizeof ancillary;
	auto* control = CMSG_FIRSTHDR (&message);
	control->cmsg_level = SOL_SOCKET;
	control->cmsg_type = SCM_RIGHTS;
	control->cmsg_len = CMSG_LEN (sizeof (int));
	std::memcpy (CMSG_DATA (control), &descriptor, sizeof descriptor);
	ssize_t written;
	do {
	    written = sendmsg (fd_, &message, MSG_DONTWAIT | MSG_NOSIGNAL);
	} while (written < 0 && errno == EINTR);
	if (written != sizeof paint) {
	    fail ();
	}

	const auto deadline = std::chrono::steady_clock::now () + std::chrono::seconds (2);
	while (true) {
	    const auto remaining
		= std::chrono::ceil<std::chrono::milliseconds> (deadline - std::chrono::steady_clock::now ()).count ();
	    if (remaining <= 0) {
		fail ();
	    }
	    pollfd socket { fd_, POLLIN, 0 };
	    const auto result = poll (&socket, 1, static_cast<int> (remaining));
	    if (result < 0 && errno == EINTR) {
		continue;
	    }
	    if (result <= 0) {
		fail ();
	    }
	    uint8_t reply;
	    const auto read = recv (fd_, &reply, 1, MSG_DONTWAIT | MSG_TRUNC);
	    if (read < 0 && (errno == EINTR || errno == EAGAIN || errno == EWOULDBLOCK)) {
		continue;
	    }
	    if (read != 1 || reply < 1 || reply > 3) {
		fail ();
	    }
	    stopped_ = reply == 3;
	    return reply == 1;
	}
    }

private:
    // A lost reply gives no proof that the GPU stopped reading the image.
    // Exiting the worker lets the supervisor reap it without returning a
    // borrowed texture to CEF's pool from this callback.
    [[noreturn]] static void fail () { std::_Exit (72); }
    int fd_;
    uint64_t capacity_;
    bool stopped_ = false;
};
}
