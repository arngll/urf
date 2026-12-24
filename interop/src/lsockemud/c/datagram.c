/* SPDX-License-Identifier: ISC */

#include <netax25/ax25.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/socket.h>
#include <unistd.h>

#include "programs.h"

#define PID_TEXT 0xf0

int main(void)
{
	struct full_sockaddr_ax25 local = { .fsa_ax25 = { .sax25_family = AF_AX25 } };
	struct full_sockaddr_ax25 far = { .fsa_ax25 = { .sax25_family = AF_AX25 } };
	struct full_sockaddr_ax25 from;
	socklen_t length = sizeof from;
	static const char hello[] = "hello from the near station\r";
	char data[256];
	ssize_t got;
	int datagram;
	int raw;

	setvbuf(stdout, NULL, _IOLBF, 0);
	encode(&local.fsa_ax25.sax25_call, "KZ2X", 1);
	encode(&far.fsa_ax25.sax25_call, "KZ2Y", 0);
	datagram = checked("socket", socket(AF_AX25, SOCK_DGRAM, 0));
	checked("bind", bind(datagram, (const struct sockaddr *)&local, sizeof local));
	raw = checked("socket", socket(AF_AX25, SOCK_RAW, PID_TEXT));
	checked("bind", bind(raw, (const struct sockaddr *)&local, sizeof local));
	checked("sendto", sendto(datagram, hello, sizeof hello - 1, 0,
	    (const struct sockaddr *)&far, sizeof far));
	printf("sent\n");
	memset(&from, 0, sizeof from);
	got = checked("recvfrom", recvfrom(raw, data, sizeof data - 1, 0,
	    (struct sockaddr *)&from, &length));
	data[got] = '\0';
	address_of("from", &from, length);
	printf("pid: %02x\n", (unsigned char)data[0]);
	printf("read: %.*s\n", (int)strcspn(data + 1, "\r"), data + 1);
	checked("close", close(raw));
	checked("close", close(datagram));
	return 0;
}
