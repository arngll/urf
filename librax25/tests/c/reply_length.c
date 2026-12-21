/* SPDX-License-Identifier: ISC */

#include <stdint.h>
#include <stdlib.h>

#include "programs.h"

#define SOL_AX25 257
#define AX25_WINDOW 1
#define PERIOD 251

static size_t largest;
static unsigned char value[65536];

void *__libc_calloc(size_t count, size_t size);

void *calloc(size_t count, size_t size)
{
	if (count != 0 && size <= SIZE_MAX / count && count * size > largest)
		largest = count * size;
	return __libc_calloc(count, size);
}

static size_t as_sent(size_t length)
{
	size_t same = 0;

	while (same < length && value[same] == same % PERIOD)
		same++;
	return same;
}

int main(void)
{
	int fd;

	OPEN("socket", fd, socket(AF_AX25, SOCK_SEQPACKET, 0));
	for (int asked = 0; asked < 6; asked++) {
		socklen_t length = sizeof value;

		memset(value, 0xff, sizeof value);
		largest = 0;
		CALL("getsockopt", getsockopt(fd, SOL_AX25, AX25_WINDOW, value, &length));
		printf("  %u octets, %zu as sent, %zu allocated for the reply\n", length,
		    as_sent(length), largest);
	}
	return 0;
}
