/* SPDX-License-Identifier: ISC */

/*
 * cbindgen generated this file from librax25's Rust source.  To regenerate
 * it, run this in the directory librax25:
 *
 *	cbindgen --config cbindgen/axlib.toml --output include/netax25/axlib.h cbindgen/axlib.rs
 */

#ifndef RAX25_NETAX25_AXLIB_H
#define RAX25_NETAX25_AXLIB_H

#include <netax25/ax25.h>
#include <netrose/rose.h>

#if !defined(TRUE)
#define TRUE 1
#endif

#if !defined(FALSE)
#define FALSE 0
#endif

#ifdef __cplusplus
extern "C" {
#endif // __cplusplus

extern ax25_address null_ax25_address;

int ax25_aton_entry(const char *text, char *address);

void ax25_aton_entry_or_exit(const char *text, char *address);

int ax25_aton(const char *text, struct full_sockaddr_ax25 *path);

void ax25_aton_or_exit(const char *text, struct full_sockaddr_ax25 *path);

int ax25_aton_arglist(const char *const *words, struct full_sockaddr_ax25 *path);

void ax25_aton_arglist_or_exit(const char *const *words, struct full_sockaddr_ax25 *path);

char *ax25_ntoa(const ax25_address *address);

int ax25_cmp(const ax25_address *one, const ax25_address *other);

int ax25_validate(const char *address);

int rose_aton(const char *text, char *address);

char *rose_ntoa(const rose_address *address);

int rose_cmp(const rose_address *one, const rose_address *other);

char *strupr(char *text);

char *strlwr(char *text);

#ifdef __cplusplus
}  // extern "C"
#endif  // __cplusplus

#endif  /* RAX25_NETAX25_AXLIB_H */
