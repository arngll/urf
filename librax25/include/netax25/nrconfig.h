/* SPDX-License-Identifier: ISC */

/*
 * cbindgen generated this file from librax25's Rust source.  To regenerate
 * it, run this in the directory librax25:
 *
 *	cbindgen --config cbindgen/nrconfig.toml --output include/netax25/nrconfig.h cbindgen/nrconfig.rs
 */

#ifndef RAX25_NETAX25_NRCONFIG_H
#define RAX25_NETAX25_NRCONFIG_H

#include <netax25/ax25.h>

#if !defined(TRUE)
#define TRUE 1
#endif

#if !defined(FALSE)
#define FALSE 0
#endif

#ifdef __cplusplus
extern "C" {
#endif // __cplusplus

int nr_config_load_ports(void);

char *nr_config_get_next(const char *name);

char *nr_config_get_name(const char *device);

char *nr_config_get_addr(const char *name);

char *nr_config_get_dev(const char *name);

char *nr_config_get_port(const ax25_address *address);

char *nr_config_get_alias(const char *name);

int nr_config_get_paclen(const char *name);

char *nr_config_get_desc(const char *name);

#ifdef __cplusplus
}  // extern "C"
#endif  // __cplusplus

#endif  /* RAX25_NETAX25_NRCONFIG_H */
