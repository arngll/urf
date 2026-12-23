/* SPDX-License-Identifier: ISC */

/*
 * cbindgen generated this file from librax25's Rust source.  To regenerate
 * it, run this in the directory librax25:
 *
 *	cbindgen --config cbindgen/rsconfig.toml --output include/netax25/rsconfig.h cbindgen/rsconfig.rs
 */

#ifndef RAX25_NETAX25_RSCONFIG_H
#define RAX25_NETAX25_RSCONFIG_H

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

int rs_config_load_ports(void);

char *rs_config_get_next(const char *name);

char *rs_config_get_name(const char *device);

char *rs_config_get_addr(const char *name);

char *rs_config_get_dev(const char *name);

char *rs_config_get_port(const rose_address *address);

int rs_config_get_paclen(const char*);

char *rs_config_get_desc(const char *name);

#ifdef __cplusplus
}  // extern "C"
#endif  // __cplusplus

#endif  /* RAX25_NETAX25_RSCONFIG_H */
