/* SPDX-License-Identifier: ISC */

#include <netax25/ax25.h>
#include <netrose/rose.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/socket.h>
#include <unistd.h>

#include "programs.h"

static void rose_address_of(const char *label, const struct full_sockaddr_rose *address,
    socklen_t length)
{
	const unsigned char *digits = (const unsigned char *)address->srose_addr.rose_addr;

	printf("%s: ", label);
	callsign(&address->srose_call);
	printf(" at ");
	for (int i = 0; i < 5; i++)
		printf("%02x", digits[i]);
	for (unsigned i = 0; i < address->srose_ndigis && i < ROSE_MAX_DIGIS; i++) {
		printf(" via ");
		callsign(&address->srose_digis[i]);
	}
	printf(" (%u octets)\n", (unsigned)length);
}

static int ax25_listener(int netrom)
{
	struct full_sockaddr_ax25 local = { .fsa_ax25 = { .sax25_family = netrom ? AF_NETROM : AF_AX25 } };
	int fd;

	encode(&local.fsa_ax25.sax25_call, "KZ2X", netrom ? 2 : 1);
	fd = checked("socket", socket(local.fsa_ax25.sax25_family, SOCK_SEQPACKET, 0));
	checked("bind", bind(fd, (const struct sockaddr *)&local, sizeof local));
	return fd;
}

static int rose_bound(const char *call, int ssid)
{
	struct sockaddr_rose local = {
		.srose_family = AF_ROSE,
		.srose_addr = { { 0x31, 0x00, 0x12, 0x34, 0x56 } },
	};
	int fd;

	encode(&local.srose_call, call, ssid);
	fd = checked("socket", socket(AF_ROSE, SOCK_SEQPACKET, 0));
	checked("bind", bind(fd, (const struct sockaddr *)&local, sizeof local));
	return fd;
}

static int rose_listener(int every_callsign)
{
	if (every_callsign)
		return rose_bound("", 0);
	return rose_bound("KZ2X", 7);
}

int main(int argc, char **argv)
{
	const char *family = argc == 2 ? argv[1] : "ax25";
	int beside_held = strcmp(family, "rose-any-beside-fpad") == 0;
	int every_callsign = beside_held || strcmp(family, "rose-any") == 0;
	int rose = every_callsign || strcmp(family, "rose") == 0;
	union {
		struct full_sockaddr_ax25 ax25;
		struct full_sockaddr_rose rose;
	} caller;
	socklen_t length = sizeof caller;
	static const char greeting[] = "hello from the near station\r";
	char line[256];
	ssize_t got;
	int fd;
	int call;
	int held = -1;

	setvbuf(stdout, NULL, _IOLBF, 0);
	if (beside_held)
		held = rose_bound("FPAD", 0);
	fd = rose ? rose_listener(every_callsign) : ax25_listener(strcmp(family, "netrom") == 0);
	checked("listen", listen(fd, 1));
	printf("listening\n");
	memset(&caller, 0, sizeof caller);
	call = checked("accept", accept(fd, (struct sockaddr *)&caller, &length));
	if (rose)
		rose_address_of("caller", &caller.rose, length);
	else
		address_of("caller", &caller.ax25, length);
	if (every_callsign) {
		length = sizeof caller;
		memset(&caller, 0, sizeof caller);
		checked("getsockname", getsockname(call, (struct sockaddr *)&caller, &length));
		rose_address_of("called", &caller.rose, length);
	}
	checked("write", write(call, greeting, sizeof greeting - 1));
	got = checked("read", read(call, line, sizeof line - 1));
	line[got] = '\0';
	printf("read: %.*s\n", (int)strcspn(line, "\r"), line);
	checked("close", close(call));
	checked("close", close(fd));
	if (held >= 0)
		checked("close", close(held));
	return 0;
}
