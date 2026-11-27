#include "dma_paint.h"
#include <array>
#include <cassert>
#include <cstring>
#include <fcntl.h>
#include <sys/mman.h>
#include <sys/wait.h>
#include <thread>
#include <unistd.h>

namespace {
std::array<int, 2> pair () {
    std::array<int, 2> sockets;
    assert (socketpair (AF_UNIX, SOCK_SEQPACKET | SOCK_CLOEXEC | SOCK_NONBLOCK, 0, sockets.data ()) == 0);
    return sockets;
}
web_host::DmaPaint paint () { return { 7, 0x0300000000600010, 1920, 1080, 0x34325241, 0, 7680, 0 }; }
void acknowledge (int fd, uint8_t value) { assert (send (fd, &value, 1, MSG_NOSIGNAL) == 1); }
void receive_frame (int socket, int expected_fd) {
    std::array<uint8_t, 40> bytes {};
    iovec vector { bytes.data (), bytes.size () };
    alignas (cmsghdr) char ancillary[CMSG_SPACE (sizeof (int))] {};
    msghdr message {};
    message.msg_iov = &vector;
    message.msg_iovlen = 1;
    message.msg_control = ancillary;
    message.msg_controllen = sizeof ancillary;
    pollfd pending { socket, POLLIN, 0 };
    assert (poll (&pending, 1, 1000) == 1);
    assert (recvmsg (socket, &message, MSG_CMSG_CLOEXEC) == 40);
    const std::array<uint8_t, 40> expected { 7, 0, 0,    0, 0, 0,    0,    0, 0x10, 0, 0x60, 0,    0,    0,
					     0, 3, 0x80, 7, 0, 0,    0x38, 4, 0,    0, 0x41, 0x52, 0x32, 0x34,
					     0, 0, 0,    0, 0, 0x1e, 0,    0, 0,    0, 0,    0 };
    assert (bytes == expected);
    auto* header = CMSG_FIRSTHDR (&message);
    assert (header && header->cmsg_type == SCM_RIGHTS && header->cmsg_level == SOL_SOCKET);
    assert (header->cmsg_len == CMSG_LEN (sizeof (int)) && !CMSG_NXTHDR (&message, header));
    int fd;
    std::memcpy (&fd, CMSG_DATA (header), sizeof fd);
    assert (fcntl (fd, F_GETFD) & FD_CLOEXEC);
    char result;
    assert (pread (fd, &result, 1, 0) == 1 && result == 'x');
    assert (fd != expected_fd);
    close (fd);
}
void payload_and_ack () {
    auto sockets = pair ();
    int file = memfd_create ("dma-test", MFD_CLOEXEC);
    assert (file >= 0 && write (file, "x", 1) == 1);
    std::thread receiver ([&] {
	receive_frame (sockets[1], file);
	acknowledge (sockets[1], 1);
	receive_frame (sockets[1], file);
	acknowledge (sockets[1], 2);
	receive_frame (sockets[1], file);
	acknowledge (sockets[1], 3);
    });
    web_host::DmaPaintSender sender (sockets[0], 1920 * 1080 * 4);
    assert (sender.fits (1920, 1080) && !sender.fits (1921, 1080) && !sender.fits (0, 1080));
    assert (sender.publish (paint (), file));
    assert (!sender.publish (paint (), file));
    assert (!sender.publish (paint (), file));
    assert (sender.stopped ());
    assert (!sender.publish (paint (), file));
    receiver.join ();
    char byte;
    assert (recv (sockets[1], &byte, 1, MSG_DONTWAIT) < 0 && errno == EAGAIN);
    close (file);
    close (sockets[0]);
    close (sockets[1]);
}
void queued_stop () {
    auto sockets = pair ();
    acknowledge (sockets[1], 3);
    web_host::DmaPaintSender sender (sockets[0], 64);
    assert (!sender.publish (paint (), -1));
    assert (sender.stopped ());
    char byte;
    assert (recv (sockets[1], &byte, 1, MSG_DONTWAIT) < 0 && errno == EAGAIN);
    close (sockets[0]);
    close (sockets[1]);
}
void rejects_unconnected_and_stream_sockets () {
    int stream[2];
    assert (socketpair (AF_UNIX, SOCK_STREAM | SOCK_CLOEXEC, 0, stream) == 0);
    bool rejected = false;
    try {
	web_host::DmaPaintSender sender (stream[0], 64);
    } catch (const std::runtime_error&) {
	rejected = true;
    }
    assert (rejected);
    close (stream[0]);
    close (stream[1]);
    int socket_fd = socket (AF_UNIX, SOCK_SEQPACKET | SOCK_CLOEXEC, 0);
    assert (socket_fd >= 0);
    rejected = false;
    try {
	web_host::DmaPaintSender sender (socket_fd, 64);
    } catch (const std::runtime_error&) {
	rejected = true;
    }
    assert (rejected);
    close (socket_fd);
}
void failed_ack_exits_worker (int scenario) {
    auto sockets = pair ();
    const auto pid = fork ();
    assert (pid >= 0);
    if (!pid) {
	close (sockets[1]);
	int file = open ("/dev/zero", O_RDONLY | O_CLOEXEC);
	web_host::DmaPaintSender sender (sockets[0], 1920 * 1080 * 4);
	sender.publish (paint (), file);
	_exit (99);
    }
    close (sockets[0]);
    std::array<char, 40> data;
    pollfd pending { sockets[1], POLLIN, 0 };
    assert (poll (&pending, 1, 1000) == 1);
    assert (recv (sockets[1], data.data (), data.size (), 0) == 40);
    if (scenario == 1) {
	close (sockets[1]);
    } else if (scenario == 0) {
	acknowledge (sockets[1], 0);
    } else if (scenario == 3) {
	const std::array<uint8_t, 2> oversized { 1, 2 };
	assert (send (sockets[1], oversized.data (), oversized.size (), MSG_NOSIGNAL) == 2);
    }
    int status;
    assert (waitpid (pid, &status, 0) == pid);
    assert (WIFEXITED (status) && WEXITSTATUS (status) == 72);
    if (scenario != 1) {
	close (sockets[1]);
    }
}
}
int main () {
    payload_and_ack ();
    queued_stop ();
    rejects_unconnected_and_stream_sockets ();
    failed_ack_exits_worker (0);
    failed_ack_exits_worker (1);
    failed_ack_exits_worker (2);
    failed_ack_exits_worker (3);
}
