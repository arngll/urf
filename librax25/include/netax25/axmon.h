/* SPDX-License-Identifier: ISC */

/*
 * cbindgen generated this file from librax25's Rust source.  To regenerate
 * it, run this in the directory librax25:
 *
 *	cbindgen --config cbindgen/axmon.toml --output include/netax25/axmon.h cbindgen/axmon.rs
 */

#ifndef RAX25_NETAX25_AXMON_H
#define RAX25_NETAX25_AXMON_H

#include <sys/types.h>
#include <sys/socket.h>

#define AXMON_HDR_LEN 5

#define AXMON_FRAME_MAX 1500

#define AXMON_MAX_FD 3

#define AXMON_KERNEL 0

#define AXMON_MONITOR 1

#define AXMON_WAMPES 2

#define AXMON_FRAMED_NONE 0

#define AXMON_FRAMED_SHIM 1

#define AXMON_FRAMED_WAMPES 2

#define AXMON_MASK_I 1

#define AXMON_MASK_UI 2

#define AXMON_MASK_NONE 0

#define AXMON_MASK_ALL (AXMON_MASK_I | AXMON_MASK_UI)

struct axmon {
        int fd[AXMON_MAX_FD];
        int framed[AXMON_MAX_FD];
        int kind[AXMON_MAX_FD];
        unsigned char mask;
        int nfd;
};

#ifdef __cplusplus
extern "C" {
#endif // __cplusplus

int axmon_framed(int);

int axmon_open(int protocol, const char *port, struct axmon *monitor);

int axmon_open_mask(int protocol, const char *port, unsigned char, struct axmon *monitor);

int axmon_poll(struct axmon *monitor, int timeout, unsigned int *ready_sources);

int axmon_alive(const struct axmon *monitor);

const char *axmon_source_name(const struct axmon *monitor, int index);

int axmon_retire(struct axmon *monitor, int index);

void axmon_close(struct axmon *monitor);

ssize_t axmon_read(int fd,
                   int framed,
                   void *buffer,
                   size_t room,
                   struct sockaddr *address,
                   socklen_t *address_length);

#ifdef __cplusplus
}  // extern "C"
#endif  // __cplusplus

#endif  /* RAX25_NETAX25_AXMON_H */
