// The few system calls Blood 0.0.23 has no binding for, chiefly passing a file
// descriptor over a Unix socket. Each function returns a negated errno on
// failure.
#define _GNU_SOURCE
#include <errno.h>
#include <signal.h>
#include <stddef.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/mman.h>
#include <sys/socket.h>
#include <sys/types.h>
#include <sys/uio.h>
#include <unistd.h>

#ifndef MSG_NOSIGNAL
#define MSG_NOSIGNAL 0
#endif

// Send some of `data`, attaching `fd` to the first byte unless it is negative.
int64_t wb_send(int32_t sock, const uint8_t *data, size_t len, int32_t fd) {
    struct iovec part = {.iov_base = (void *)data, .iov_len = len};
    struct msghdr message = {.msg_iov = &part, .msg_iovlen = 1};
    union {
        struct cmsghdr align;
        char bytes[CMSG_SPACE(sizeof(int))];
    } control;
    if (fd >= 0) {
        memset(&control, 0, sizeof(control));
        message.msg_control = control.bytes;
        message.msg_controllen = sizeof(control.bytes);
        struct cmsghdr *header = CMSG_FIRSTHDR(&message);
        header->cmsg_level = SOL_SOCKET;
        header->cmsg_type = SCM_RIGHTS;
        header->cmsg_len = CMSG_LEN(sizeof(int));
        int descriptor = fd;
        memcpy(CMSG_DATA(header), &descriptor, sizeof(int));
    }
    ssize_t sent;
    do {
        sent = sendmsg(sock, &message, MSG_NOSIGNAL);
    } while (sent < 0 && errno == EINTR);
    return sent < 0 ? -errno : sent;
}

// An anonymous shared-memory file of `size` bytes.
int32_t wb_shm(uint64_t size) {
#ifdef __linux__
    int fd = memfd_create("wayland-bridge", MFD_CLOEXEC);
#else
    char path[] = "/tmp/wayland-bridge.XXXXXX";
    int fd = mkstemp(path);
    if (fd >= 0) unlink(path);
#endif
    if (fd < 0) return -errno;
    if (ftruncate(fd, (off_t)size) < 0) {
        int error = errno;
        close(fd);
        return -error;
    }
    return fd;
}

// Fill `out` from the start of `fd`. A short file is EIO.
int32_t wb_read_shm(int32_t fd, uint8_t *out, size_t len) {
    size_t done = 0;
    while (done < len) {
        ssize_t n = pread(fd, out + done, len - done, (off_t)done);
        if (n < 0 && errno == EINTR) continue;
        if (n < 0) return -errno;
        if (n == 0) return -EIO;
        done += (size_t)n;
    }
    return 0;
}

int32_t wb_write_shm(int32_t fd, const uint8_t *data, size_t len) {
    size_t done = 0;
    while (done < len) {
        ssize_t n = pwrite(fd, data + done, len - done, (off_t)done);
        if (n < 0 && errno == EINTR) continue;
        if (n < 0) return -errno;
        done += (size_t)n;
    }
    return 0;
}

// Whether a signal was already ignored when the agent started, as under nohup.
int32_t wb_ignored(int32_t signal_number) {
    struct sigaction old;
    if (sigaction(signal_number, NULL, &old) < 0) return 0;
    return old.sa_handler == SIG_IGN;
}

// Die by `signal_number`, after cleanup, as an unhandled signal would.
void wb_raise(int32_t signal_number) {
    signal(signal_number, SIG_DFL);
    sigset_t set;
    sigemptyset(&set);
    sigaddset(&set, signal_number);
    sigprocmask(SIG_UNBLOCK, &set, NULL);
    raise(signal_number);
    _exit(128 + signal_number);
}

// The C library's wording for an errno value, without a terminator.
uint64_t wb_strerror(int32_t code, uint8_t *out, size_t len) {
    const char *text = strerror(code);
    size_t n = strlen(text);
    if (n > len) n = len;
    memcpy(out, text, n);
    return n;
}
