// SPDX-License-Identifier: ISC

// A line-oriented front end to KK4HEJ's rs-test Reed-Solomon decoder,
// linked against its sources from the reference tree by tools/rs.sh.
// Each input line is a first consecutive root, a parity symbol count and
// a hex block over GF(2^8) with polynomial 285.  It produces one output
// line: "ok <count> <block>" when rs-test corrects the block, where count
// is the number of symbols changed, or "err <result>" with rs-test's
// negative result.

#include <stdio.h>
#include <stdlib.h>

#include "gf2.h"
#include "rs2.h"

enum { FIELD_POLYNOMIAL = 285, BLOCK_MAX = 255, LINE_MAX_CHARS = 2 * BLOCK_MAX + 32 };

static int parse_hex(const char *text, GF2_type *out) {
    int count = 0;
    while (text[0] != '\0' && text[0] != '\n') {
        unsigned value;
        if (count == BLOCK_MAX || sscanf(text, "%2x", &value) != 1) {
            return -1;
        }
        out[count++] = (GF2_type)value;
        text += 2;
    }
    return count;
}

int main(void) {
    static char line[LINE_MAX_CHARS];
    static GF2_def_struct gf;
    if (InitGF2(FIELD_POLYNOMIAL, &gf) != 0) {
        fputs("rs-test rejected the field polynomial\n", stderr);
        return 2;
    }
    while (fgets(line, sizeof line, stdin) != NULL) {
        int first_root, parity, offset;
        GF2_type block[BLOCK_MAX];
        int count = -1;
        if (sscanf(line, "%d %d %n", &first_root, &parity, &offset) == 2) {
            count = parse_hex(line + offset, block);
        }
        if (count <= parity || parity < 1 || parity > MAX_GENPOLY_ROOTS) {
            fprintf(stderr, "malformed line: %s", line);
            return 2;
        }
        RS2_def_struct rs;
        rs.GF = &gf;
        InitRS2((GF2_type)first_root, parity, &rs);
        int result = RSDecode(block, count, &rs);
        if (result < 0) {
            printf("err %d\n", result);
        } else {
            printf("ok %d ", result);
            for (int i = 0; i < count; i++) {
                printf("%02x", block[i]);
            }
            putchar('\n');
        }
        fflush(stdout);
    }
    return 0;
}
