/* SPDX-License-Identifier: ISC */

#include <netax25/ax25.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/socket.h>
#include <unistd.h>

#include "programs.h"

int main(int argc, char **argv)
{
	int netrom = argc == 2 && strcmp(argv[1], "netrom") == 0;
	struct full_sockaddr_ax25 local = { .fsa_ax25 = { .sax25_family = netrom ? AF_NETROM : AF_AX25 } };
	struct full_sockaddr_ax25 caller;
	socklen_t length = sizeof caller;
	static const char greeting[] = "hello from the near station\r";
	char line[256];
	ssize_t got;
	int fd;
	int call;

	setvbuf(stdout, NULL, _IOLBF, 0);
	encode(&local.fsa_ax25.sax25_call, "KZ2X", netrom ? 2 : 1);
	fd = checked("socket", socket(local.fsa_ax25.sax25_family, SOCK_SEQPACKET, 0));
	checked("bind", bind(fd, (const struct sockaddr *)&local, sizeof local));
	checked("listen", listen(fd, 1));
	printf("listening\n");
	memset(&caller, 0, sizeof caller);
	call = checked("accept", accept(fd, (struct sockaddr *)&caller, &length));
	address_of("caller", &caller, length);
	checked("write", write(call, greeting, sizeof greeting - 1));
	got = checked("read", read(call, line, sizeof line - 1));
	line[got] = '\0';
	printf("read: %.*s\n", (int)strcspn(line, "\r"), line);
	checked("close", close(call));
	checked("close", close(fd));
	return 0;
}
