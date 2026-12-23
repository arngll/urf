/* SPDX-License-Identifier: ISC */

/*
 * cbindgen generated this file from librax25's Rust source.  To regenerate
 * it, run this in the directory librax25:
 *
 *	cbindgen --config cbindgen/daemon.toml --output include/netax25/daemon.h cbindgen/daemon.rs
 */

#ifndef RAX25_NETAX25_DAEMON_H
#define RAX25_NETAX25_DAEMON_H

#if !defined(TRUE)
#define TRUE 1
#endif

#if !defined(FALSE)
#define FALSE 0
#endif

#ifdef __cplusplus
extern "C" {
#endif // __cplusplus

int daemon_start(int ignore_children);

#ifdef __cplusplus
}  // extern "C"
#endif  // __cplusplus

#endif  /* RAX25_NETAX25_DAEMON_H */
