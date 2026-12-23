/* SPDX-License-Identifier: ISC */

/*
 * cbindgen generated this file from librax25's Rust source.  To regenerate
 * it, run this in the directory librax25:
 *
 *	cbindgen --config cbindgen/axcommon.toml --output include/netax25/axcommon.h cbindgen/axcommon.rs
 */

#ifndef RAX25_NETAX25_AXCOMMON_H
#define RAX25_NETAX25_AXCOMMON_H

#include <sys/types.h>

#define AX25COMMON_SOCKET_MAX 108

#define AX25COMMON_GROUP_MAX 64

#define AX25COMMON_TCP_DEFAULT 8200

struct ax25common {
        char loop_socket[AX25COMMON_SOCKET_MAX];
        int loop_tcp_enabled;
        int loop_tcp_port;
        int group_mode;
        char group_name[AX25COMMON_GROUP_MAX];
        mode_t loop_mode;
};

#define AX25COMMON_MODE_DEFAULT 1021

#ifdef __cplusplus
extern "C" {
#endif // __cplusplus

const char *ax25common_default_config(void);

int ax25common_config_load(const char *path, struct ax25common *config);

#ifdef __cplusplus
}  // extern "C"
#endif  // __cplusplus

#endif  /* RAX25_NETAX25_AXCOMMON_H */
