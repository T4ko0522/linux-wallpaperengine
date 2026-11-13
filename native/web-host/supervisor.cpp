#include "supervisor.h"

#include <algorithm>
#include <array>
#include <cerrno>
#include <chrono>
#include <csignal>
#include <cstdint>
#include <cstdio>
#include <cstdlib>
#include <fcntl.h>
#include <linux/magic.h>
#include <memory>
#include <optional>
#include <poll.h>
#include <sys/prctl.h>
#include <sys/socket.h>
#include <sys/statfs.h>
#include <sys/wait.h>
#include <unistd.h>

namespace {
constexpr int WorkerChannel = STDIN_FILENO;
constexpr int SupervisorChannel = STDOUT_FILENO;
constexpr int FrameMemory = 3;
constexpr char ProfilePath[] = "/proc/driver";
constexpr char DisabledBus[] = "unix:path=/proc/driver/.disabled-dbus";
constexpr uint32_t Started = 0x53545254;
constexpr uint32_t Done = 0x444f4e45;
constexpr int PollIntervalMs = 10;
using Clock = std::chrono::steady_clock;
using Milliseconds = std::chrono::milliseconds;

enum class Reason : uint32_t {
    Graceful = 0,
    Deadline = 1,
    ParentGone = 2,
    WorkerFailure = 3,
    Forced = 4,
    Protocol = 5,
};

volatile sig_atomic_t stopSignal = 0;

void noteSignal(int) { stopSignal = 1; }

bool configureSignals() {
    // Restore waitable children even if the launching process ignored SIGCHLD.
    struct sigaction action {};
    sigemptyset(&action.sa_mask);
    action.sa_handler = SIG_DFL;
    if (sigaction(SIGCHLD, &action, nullptr) < 0) return false;

    sigset_t signals;
    sigemptyset(&signals);
    action.sa_handler = noteSignal;
    for (const int signal : {SIGINT, SIGTERM, SIGHUP}) {
        if (sigaction(signal, &action, nullptr) < 0) return false;
    }
    // Do not pass an application thread's signal mask on to Chromium.
    return sigprocmask(SIG_SETMASK, &signals, nullptr) == 0;
}

template <size_t Size>
bool report(const std::array<uint32_t, Size>& words) {
    std::array<unsigned char, Size * 4> bytes {};
    for (size_t i = 0; i < words.size(); ++i) {
        for (size_t j = 0; j < 4; ++j) bytes[4 * i + j] = words[i] >> (8 * j);
    }
    // Only 20 bytes total are sent on this private channel. A missing or
    // stalled reader must never hold up process cleanup.
    size_t sent = 0;
    while (sent < bytes.size()) {
        const auto count = send(SupervisorChannel, bytes.data() + sent, bytes.size() - sent,
                                MSG_DONTWAIT | MSG_NOSIGNAL);
        if (count < 0 && errno == EINTR) continue;
        if (count <= 0) return false;
        sent += static_cast<size_t>(count);
    }
    return true;
}

class Control {
public:
    bool stopping() const { return deadline_.has_value(); }

    std::optional<Reason> poll() {
        const int timeout = deadline_
            ? std::clamp<int64_t>(std::chrono::ceil<Milliseconds>(*deadline_ - Clock::now()).count(),
                                  0, PollIntervalMs)
            : PollIntervalMs;
        pollfd event {SupervisorChannel, POLLIN | POLLRDHUP, 0};
        if (::poll(&event, 1, timeout) < 0 && errno != EINTR) return Reason::Protocol;
        if (stopSignal) return Reason::Forced;
        if (event.revents & (POLLHUP | POLLRDHUP)) return Reason::ParentGone;
        if (event.revents & (POLLERR | POLLNVAL)) return Reason::Protocol;
        if (!(event.revents & POLLIN)) return std::nullopt;

        const auto count = recv(SupervisorChannel, command_.data() + used_,
                                command_.size() - used_, MSG_DONTWAIT);
        if (count == 0) return Reason::ParentGone;
        if (count < 0) {
            if (errno == EINTR || errno == EAGAIN || errno == EWOULDBLOCK) return std::nullopt;
            return Reason::Protocol;
        }
        used_ += static_cast<size_t>(count);
        if (command_[0] == 'K') return used_ == 1 ? Reason::Forced : Reason::Protocol;
        if (command_[0] != 'S' || stopping()) return Reason::Protocol;
        if (used_ == command_.size()) {
            uint32_t milliseconds = 0;
            for (size_t i = 1; i < command_.size(); ++i) {
                milliseconds |= uint32_t{command_[i]} << (8 * (i - 1));
            }
            deadline_ = Clock::now() + Milliseconds(milliseconds);
            used_ = 0;
        }
        return std::nullopt;
    }

    bool expired() const { return deadline_ && Clock::now() >= *deadline_; }

private:
    std::array<unsigned char, 5> command_ {};
    size_t used_ = 0;
    std::optional<Clock::time_point> deadline_;
};

std::optional<Reason> watchWorker(pid_t worker, bool stopping) {
    // Adopted descendants can also exit during playback. Keep the worker PID
    // reserved until its process group has been signalled during cleanup.
    for (int i = 0; i < 16; ++i) {
        siginfo_t exit {};
        if (waitid(P_ALL, 0, &exit, WEXITED | WNOHANG | WNOWAIT | __WALL) < 0) {
            if (errno == EINTR) break;
            return Reason::WorkerFailure;
        }
        if (exit.si_pid == 0) break;
        if (exit.si_pid == worker) {
            return stopping && exit.si_code == CLD_EXITED && exit.si_status == 0
                ? Reason::Graceful : Reason::WorkerFailure;
        }
        (void)waitpid(exit.si_pid, nullptr, WNOHANG | __WALL);
    }
    return std::nullopt;
}

Reason watch(pid_t worker) {
    Control control;
    for (;;) {
        if (const auto reason = control.poll()) return *reason;
        if (const auto reason = watchWorker(worker, control.stopping())) return *reason;
        if (control.expired()) return Reason::Deadline;
    }
}

void signalAdoptedChildren(FILE* children) {
    rewind(children);
    pid_t child;
    while (fscanf(children, "%d", &child) == 1) {
        // Only signal direct children, even if a procfs mount uses a different
        // PID namespace. This process is single threaded and is the only reaper.
        siginfo_t status {};
        if (child > 0 && waitid(P_PID, child, &status, WEXITED | WNOHANG | WNOWAIT | __WALL) == 0) {
            (void)kill(child, SIGKILL);
        }
    }
}

bool reapTree(pid_t worker, FILE* children, int& workerStatus) {
    // Use the group only while the worker PID is still owned. After reaping it,
    // the group number can be reused and only direct children may be signalled.
    (void)kill(-worker, SIGKILL);
    (void)kill(worker, SIGKILL);
    for (;;) {
        int status = 0;
        const pid_t child = waitpid(-1, &status, WNOHANG | __WALL);
        if (child > 0) {
            if (child == worker) workerStatus = status;
            continue;
        }
        if (child < 0) {
            if (errno == EINTR) continue;
            return errno == ECHILD;
        }

        // Descendants that moved to another group are reparented to this
        // namespace init. Rescan as intermediate parents exit and expose new ones.
        signalAdoptedChildren(children);
        (void)::poll(nullptr, 0, PollIntervalMs);
    }
}

[[noreturn]] void execWorker(const char* executable, pid_t supervisor) {
    close(SupervisorChannel);
    if (dup2(STDERR_FILENO, STDOUT_FILENO) >= 0 && setpgid(0, 0) == 0 &&
        prctl(PR_SET_PDEATHSIG, SIGKILL) == 0 && getppid() == supervisor) {
        execl(executable, executable, "--worker", static_cast<char*>(nullptr));
    }
    _exit(127);
}

} // namespace

int namespaceInit(const char* executable) {
    struct statfs proc {}, profile {};
    char procSelf[2];
    if (getpid() != 1 || statfs("/proc", &proc) < 0 || proc.f_type != PROC_SUPER_MAGIC ||
        readlink("/proc/self", procSelf, sizeof(procSelf)) != 1 || procSelf[0] != '1' ||
        statfs(ProfilePath, &profile) < 0 || profile.f_type != TMPFS_MAGIC) {
        std::fputs("web host requires PID 1 and private procfs/profile mounts\n", stderr);
        return 1;
    }
    if (!configureSignals() || setsid() < 0 || fcntl(FrameMemory, F_GETFD) < 0) {
        std::perror("web host namespace supervisor setup");
        return 1;
    }
    // A CEF integration can send its inner PID to a host service. An
    // explicit absent address prevents reaching the host bus or autolaunch.
    if (setenv("WEB_HOST_PROFILE", ProfilePath, 1) < 0 ||
        setenv("DBUS_SESSION_BUS_ADDRESS", DisabledBus, 1) < 0 ||
        setenv("DBUS_SYSTEM_BUS_ADDRESS", DisabledBus, 1) < 0) {
        std::perror("web host namespace environment");
        return 1;
    }
    const auto closeFile = [](FILE* file) { fclose(file); };
    const std::unique_ptr<FILE, decltype(closeFile)> children(fopen("/proc/thread-self/children", "re"), closeFile);
    if (!children || setvbuf(children.get(), nullptr, _IONBF, 0) != 0) {
        std::perror("web host supervisor child enumeration");
        return 1;
    }

    const pid_t supervisor = getpid();
    const pid_t worker = fork();
    if (worker < 0) {
        std::perror("web host supervisor fork");
        return 1;
    }
    if (worker == 0) execWorker(executable, supervisor);

    close(WorkerChannel);
    close(FrameMemory);
    // Both sides establish the same group so an immediate stop can safely
    // signal it even if the child hasn't started running yet.
    const bool group = setpgid(worker, worker) == 0 || errno == EACCES || errno == ESRCH;
    Reason reason = Reason::WorkerFailure;
    if (group) {
        reason = report(std::array{Started, static_cast<uint32_t>(worker)}) ? watch(worker) : Reason::ParentGone;
    } else {
        std::perror("web host supervisor worker group");
    }
    int status = 0;
    if (!reapTree(worker, children.get(), status)) {
        std::perror("web host supervisor wait");
        return 1;
    }
    const bool reported = report(std::array{Done, static_cast<uint32_t>(reason), static_cast<uint32_t>(status)});
    return reported || reason == Reason::ParentGone ? 0 : 1;
}
