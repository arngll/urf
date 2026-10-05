// SPDX-License-Identifier: ISC

// A line-oriented front end to KK4HEJ's il2p-test coder, linked against
// its sources from the reference tree by tools/il2p.sh.  Each input line
// is a command letter and a hex string; each output line answers it.
//
//   E <packet>  encode as il2p-test does, trailing CRC included
//   T <packet>  encode with a Type 0 header regardless of translation
//   D <wire>    decode wire bytes at the sync tolerance given as argv[1]
//
// Encodings print as hex.  A decode prints "ok <packet>" when il2p-test
// reports success, otherwise "err <result>" with its result code.

#include <stdio.h>
#include <stdlib.h>
#include <string.h>

#include "il2p.h"
#include "kiss-frame-handlers.h"

enum { LINE_MAX_BYTES = 4096 };

static int parse_hex(const char *text, uint8_t *out, int capacity) {
    int count = 0;
    while (text[0] != '\0' && text[0] != '\n') {
        unsigned value;
        if (count == capacity || sscanf(text, "%2x", &value) != 1) {
            return -1;
        }
        out[count++] = (uint8_t)value;
        text += 2;
    }
    return count;
}

static void print_hex(const char *prefix, const uint8_t *bytes, int count) {
    fputs(prefix, stdout);
    for (int i = 0; i < count; i++) {
        printf("%02x", bytes[i]);
    }
    putchar('\n');
}

// Each decode starts from a freshly initialized receiver, so no state from
// an earlier input survives into the next.
static void decode(const uint8_t *wire, int count, int sync_tolerance) {
    static IL2P_TRX_struct trx;
    static uint8_t output[sizeof trx.RXBuffer];
    memset(&trx, 0, sizeof trx);
    InitIL2P(&trx);
    trx.SyncTolerance = sync_tolerance;
    IL2PReceive(&trx, (uint8_t *)wire, count, output);
    if (trx.Result == 1) {
        print_hex("ok ", output, trx.RxByteCount);
    } else {
        printf("err %d\n", trx.Result);
    }
}

static void encode(const uint8_t *packet, int count, int transparent) {
    static IL2P_TRX_struct trx;
    static KISS_struct kiss;
    static uint8_t wire[sizeof trx.TXBuffer];
    memset(&trx, 0, sizeof trx);
    memset(&kiss, 0, sizeof kiss);
    InitIL2P(&trx);
    memcpy(kiss.Output, packet, count);
    kiss.OutputCount = count;
    RipAX25Header(&kiss);
    if (transparent) {
        kiss.RipValid = 0;
    }
    print_hex("", wire, IL2PBuildPacket(&kiss, wire, &trx));
}

int main(int argc, char **argv) {
    static char line[2 * LINE_MAX_BYTES + 4];
    static uint8_t bytes[LINE_MAX_BYTES];
    if (argc != 2) {
        fputs("usage: il2p-reference <sync tolerance>\n", stderr);
        return 2;
    }
    int sync_tolerance = atoi(argv[1]);
    while (fgets(line, sizeof line, stdin) != NULL) {
        int count = parse_hex(line + 2, bytes, (int)sizeof bytes);
        if (line[1] != ' ' || count < 0) {
            fprintf(stderr, "malformed line: %s", line);
            return 2;
        }
        switch (line[0]) {
        case 'E': encode(bytes, count, 0); break;
        case 'T': encode(bytes, count, 1); break;
        case 'D': decode(bytes, count, sync_tolerance); break;
        default:
            fprintf(stderr, "unknown command: %s", line);
            return 2;
        }
        fflush(stdout);
    }
    return 0;
}
