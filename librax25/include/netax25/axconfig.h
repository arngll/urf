/* SPDX-License-Identifier: ISC */

/*
 * cbindgen generated this file from librax25's Rust source.  To regenerate
 * it, run this in the directory librax25:
 *
 *	cbindgen --config cbindgen/axconfig.toml --output include/netax25/axconfig.h cbindgen/axconfig.rs
 */

#ifndef RAX25_NETAX25_AXCONFIG_H
#define RAX25_NETAX25_AXCONFIG_H

#include <stddef.h>
#include <netax25/ax25.h>

#if !defined(TRUE)
#define TRUE 1
#endif

#if !defined(FALSE)
#define FALSE 0
#endif

enum ax25_port_backend {
        AX25_PORT_NONE = 0,
        AX25_PORT_KERNEL,
        AX25_PORT_WAMPES,
        AX25_PORT_AGWPE,
};

struct ax25_port_info {
        enum ax25_port_backend backend;
        char call[16];
        char dev[64];
        char desc[80];
        int baud;
        int window;
        int paclen;
        int port;
        int channel;
        char upstream[24];
        char node[32];
};

#ifdef __cplusplus
extern "C" {
#endif // __cplusplus

int ax25_config_load_ports(void);

char *ax25_config_get_next(const char *name);

char *ax25_config_get_name(const char *device);

char *ax25_config_get_addr(const char *name);

char *ax25_config_get_dev(const char *name);

char *ax25_config_get_conf_dev(const char *name);

char *ax25_config_get_port(const ax25_address *address);

const char *ax25_config_ports_file(void);

int ax25_config_port_is_kernel(const char *name);

int ax25_config_kernel_ports(void);

int ax25_config_get_window(const char *name);

int ax25_config_get_paclen(const char *name);

int ax25_config_get_baud(const char *name);

char *ax25_config_get_desc(const char *name);

int ax25_port_info(const char *name, struct ax25_port_info *info);

int ax25_port_number(const char *name);

#ifdef __cplusplus
}  // extern "C"
#endif  // __cplusplus

#endif  /* RAX25_NETAX25_AXCONFIG_H */
