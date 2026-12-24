/* SPDX-License-Identifier: ISC */

#include <netax25/axlib.h>

#include "shifted.h"

#define UNTOUCHED 0x55

static inline void path_or_error(int result, const struct full_sockaddr_ax25 *path)
{
	int count = path->fsa_ax25.sax25_ndigis;

	printf(" = %d", result);
	if (result < 0) {
		printf(" %s%s\n", strerrorname_np(errno), reported());
		return;
	}
	printf("%s family %d digipeaters %d\n ", reported(), path->fsa_ax25.sax25_family, count);
	hex(&path->fsa_ax25.sax25_call, sizeof path->fsa_ax25.sax25_call);
	for (int i = 0; i < count && i < AX25_MAX_DIGIS; i++) {
		printf(" |");
		hex(&path->fsa_digipeater[i], sizeof path->fsa_digipeater[i]);
	}
	putchar('\n');
}
