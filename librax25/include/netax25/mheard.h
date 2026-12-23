/* SPDX-License-Identifier: ISC */

/*
 * cbindgen generated this file from librax25's Rust source.  To regenerate
 * it, run this in the directory librax25:
 *
 *	cbindgen --config cbindgen/mheard.toml --output include/netax25/mheard.h cbindgen/mheard.rs
 */

#ifndef RAX25_NETAX25_MHEARD_H
#define RAX25_NETAX25_MHEARD_H

#include <time.h>
#include <netax25/ax25.h>

#define MHEARD_TYPE_SABM 0

#define MHEARD_TYPE_SABME 1

#define MHEARD_TYPE_DISC 2

#define MHEARD_TYPE_UA 3

#define MHEARD_TYPE_DM 4

#define MHEARD_TYPE_RR 5

#define MHEARD_TYPE_RNR 6

#define MHEARD_TYPE_REJ 7

#define MHEARD_TYPE_FRMR 8

#define MHEARD_TYPE_I 9

#define MHEARD_TYPE_UI 10

#define MHEARD_TYPE_UNKNOWN 11

#define MHEARD_MODE_TEXT 1

#define MHEARD_MODE_ARP 2

#define MHEARD_MODE_IP_DG 4

#define MHEARD_MODE_IP_VC 8

#define MHEARD_MODE_NETROM 16

#define MHEARD_MODE_ROSE 32

#define MHEARD_MODE_FLEXNET 64

#define MHEARD_MODE_TEXNET 128

#define MHEARD_MODE_PSATPB 256

#define MHEARD_MODE_PSATFT 512

#define MHEARD_MODE_SEGMENT 16384

#define MHEARD_MODE_UNKNOWN 32768

struct mheard_struct {
        ax25_address from_call;
        ax25_address to_call;
        char portname[20];
        unsigned int count;
        unsigned int sframes;
        unsigned int uframes;
        unsigned int iframes;
        unsigned int ndigis;
        ax25_address digis[8];
        time_t first_heard;
        time_t last_heard;
        unsigned int type;
        unsigned int mode;
        char spare[128];
};

#endif  /* RAX25_NETAX25_MHEARD_H */
