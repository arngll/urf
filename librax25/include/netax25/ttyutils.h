/* SPDX-License-Identifier: ISC */

/*
 * cbindgen generated this file from librax25's Rust source.  To regenerate
 * it, run this in the directory librax25:
 *
 *	cbindgen --config cbindgen/ttyutils.toml --output include/netax25/ttyutils.h cbindgen/ttyutils.rs
 */

#ifndef RAX25_NETAX25_TTYUTILS_H
#define RAX25_NETAX25_TTYUTILS_H

#if !defined(TRUE)
#define TRUE 1
#endif

#if !defined(FALSE)
#define FALSE 0
#endif

#ifdef __cplusplus
extern "C" {
#endif // __cplusplus

int tty_raw(int fd, int handshake);

int tty_speed(int fd, int speed);

int tty_is_locked(char *line);

int tty_lock(char *line);

int tty_unlock(char *line);

#ifdef __cplusplus
}  // extern "C"
#endif  // __cplusplus

#endif  /* RAX25_NETAX25_TTYUTILS_H */
