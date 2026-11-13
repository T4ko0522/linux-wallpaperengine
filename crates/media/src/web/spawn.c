#define _GNU_SOURCE
#include <errno.h>
#include <limits.h>
#include <linux/sched.h>
#include <poll.h>
#include <signal.h>
#include <stddef.h>
#include <stdint.h>
#include <sys/mount.h>
#include <sys/prctl.h>
#include <sys/syscall.h>
#include <time.h>
#include <unistd.h>

static _Noreturn void child_failure (const char* message, size_t length, int status) {
    (void)syscall (SYS_write, STDERR_FILENO, message, length);
    (void)syscall (SYS_exit, status);
    __builtin_unreachable ();
}

#define CHILD_FAILURE(message, status) child_failure (message "\n", sizeof (message "\n") - 1, status)

int lwe_web_spawn (
    const char* executable, const char* const argv[], const char* const envp[], int control, int supervision, int image,
    int parent_pidfd, int gate_read, int gate_write, int* pidfd
) {
    struct clone_args args = {
	.flags = CLONE_NEWUSER | CLONE_NEWPID | CLONE_NEWNS | CLONE_PIDFD | CLONE_CLEAR_SIGHAND,
	.pidfd = (uintptr_t)pidfd,
	.exit_signal = SIGCHLD,
    };
    int* volatile error = &errno;
    const long child = syscall (SYS_clone3, &args, sizeof (args));
    if (child != 0) {
	return (int)child;
    }

    // The caller is multithreaded. Use only syscalls on the child path.
    // The creating Rust reaper thread stays alive until this child exits.
    if (syscall (SYS_prctl, PR_SET_PDEATHSIG, SIGKILL, 0, 0, 0) < 0) {
	CHILD_FAILURE ("web host namespace parent-death setup failed", 125);
    }
    struct pollfd parent = { .fd = parent_pidfd, .events = POLLIN };
    long ready;
    do {
	ready = syscall (SYS_ppoll, &parent, 1, &(struct timespec) { 0 }, NULL, 0);
    } while (ready < 0 && *error == EINTR);
    if (ready != 0) {
	CHILD_FAILURE ("web host parent process unavailable", 125);
    }
    (void)syscall (SYS_close, parent_pidfd);

    // The kernel installed the pidfd for the parent before making us runnable.
    // The gate opens after the parent has installed both ID mappings.
    (void)syscall (SYS_close, gate_write);
    char gate;
    long count;
    do {
	count = syscall (SYS_read, gate_read, &gate, 1);
    } while (count < 0 && *error == EINTR);
    if (count != 1 || gate != 'A') {
	CHILD_FAILURE ("web host namespace startup gate closed", 125);
    }
    (void)syscall (SYS_close, gate_read);

    if (syscall (SYS_mount, NULL, "/", NULL, MS_PRIVATE | MS_REC, NULL) < 0) {
	CHILD_FAILURE ("web host private mount propagation setup failed", 125);
    }
    if (syscall (SYS_mount, "proc", "/proc", "proc", MS_NOSUID | MS_NODEV | MS_NOEXEC, NULL) < 0) {
	CHILD_FAILURE ("web host namespace procfs mount failed", 125);
    }
    // Mount on the private procfs to avoid creating a host pathname or
    // obscuring wallpaper roots under /tmp. Keep the budget in sync with Rust.
    if (syscall (
	    SYS_mount, "tmpfs", "/proc/driver", "tmpfs", MS_NOSUID | MS_NODEV | MS_NOEXEC,
	    "size=67108864,nr_inodes=8192,mode=0700"
	)
	< 0) {
	CHILD_FAILURE ("web host namespace profile tmpfs mount failed", 125);
    }

    // The three sources are distinct CLOEXEC descriptors above the targets.
    if (syscall (SYS_dup3, control, STDIN_FILENO, 0) < 0 || syscall (SYS_dup3, supervision, STDOUT_FILENO, 0) < 0
	|| syscall (SYS_dup3, image, 3, 0) < 0) {
	CHILD_FAILURE ("web host namespace session descriptor setup failed", 125);
    }
    // No other application descriptors may cross this process boundary.
    if (syscall (SYS_close_range, 4U, UINT_MAX, 0U) < 0) {
	CHILD_FAILURE ("web host namespace descriptor isolation failed", 125);
    }
    // A privileged exec can clear PDEATHSIG. Disallow gaining credentials
    // during the supervisor's exec and all subsequent worker execs.
    if (syscall (SYS_prctl, PR_SET_NO_NEW_PRIVS, 1, 0, 0, 0) < 0) {
	CHILD_FAILURE ("web host namespace no-new-privileges setup failed", 125);
    }
    (void)syscall (SYS_execve, executable, argv, envp);
    CHILD_FAILURE ("web host namespace supervisor exec failed", 127);
}
