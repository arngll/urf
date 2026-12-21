/* SPDX-License-Identifier: ISC */

#include <netax25/ax25.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/socket.h>
#include <unistd.h>

static long checked(const char *call, long result)
{
	if (result < 0) {
		perror(call);
		exit(1);
	}
	return result;
}

static void encode(ax25_address *address, const char *call, int ssid)
{
	size_t length = strlen(call);

	for (size_t i = 0; i < 6; i++)
		address->ax25_call[i] = (i < length ? call[i] : ' ') << 1;
	address->ax25_call[6] = ssid << 1;
}

static void callsign(const ax25_address *address)
{
	const unsigned char *octet = (const unsigned char *)address->ax25_call;
	int ssid = (octet[6] >> 1) & 0x0f;

	for (int i = 0; i < 6 && octet[i] != (' ' << 1); i++)
		putchar(octet[i] >> 1);
	if (ssid != 0)
		printf("-%d", ssid);
}

static void caller_of(const struct full_sockaddr_ax25 *caller, socklen_t length)
{
	printf("caller: ");
	callsign(&caller->fsa_ax25.sax25_call);
	for (int i = 0; i < caller->fsa_ax25.sax25_ndigis && i < AX25_MAX_DIGIS; i++) {
		printf(" via ");
		callsign(&caller->fsa_digipeater[i]);
	}
	printf(" (%u octets)\n", (unsigned)length);
}

int main(void)
{
	struct full_sockaddr_ax25 local = { .fsa_ax25 = { .sax25_family = AF_AX25 } };
	struct full_sockaddr_ax25 caller;
	socklen_t length = sizeof caller;
	static const char greeting[] = "hello from the near station\r";
	char line[256];
	ssize_t got;
	int fd;
	int call;

	setvbuf(stdout, NULL, _IOLBF, 0);
	encode(&local.fsa_ax25.sax25_call, "KZ2X", 1);
	fd = checked("socket", socket(AF_AX25, SOCK_SEQPACKET, 0));
	checked("bind", bind(fd, (const struct sockaddr *)&local, sizeof local));
	checked("listen", listen(fd, 1));
	printf("listening\n");
	memset(&caller, 0, sizeof caller);
	call = checked("accept", accept(fd, (struct sockaddr *)&caller, &length));
	caller_of(&caller, length);
	checked("write", write(call, greeting, sizeof greeting - 1));
	got = checked("read", read(call, line, sizeof line - 1));
	line[got] = '\0';
	printf("read: %.*s\n", (int)strcspn(line, "\r"), line);
	checked("close", close(call));
	checked("close", close(fd));
	return 0;
}
