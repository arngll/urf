/* SPDX-License-Identifier: ISC */

#include <errno.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/socket.h>
#include <unistd.h>
#include <netax25/ax25.h>
#include <netax25/ax25io.h>

#include "programs.h"

static void got(int result, const char *line)
{
	printf("axio_gets=%d line=%s errno=%s\n", result, line,
	    errno == 0 ? "0" : strerrorname_np(errno));
}

int main(void)
{
	struct full_sockaddr_ax25 local = { .fsa_ax25 = { .sax25_family = AF_AX25 } };
	struct full_sockaddr_ax25 caller;
	socklen_t length = sizeof caller;
	char line[256];
	ax25io *io;
	int listener;
	int fd;
	int result;

	setvbuf(stdout, NULL, _IOLBF, 0);
	encode(&local.fsa_ax25.sax25_call, "KZ2X", 1);
	listener = checked("socket", socket(AF_AX25, SOCK_SEQPACKET, 0));
	checked("bind", bind(listener, (const struct sockaddr *)&local, sizeof local));
	checked("listen", listen(listener, 1));
	printf("listening\n");
	fd = checked("accept", accept(listener, (struct sockaddr *)&caller, &length));
	io = axio_init(fd, fd, 256, AX25_EOL);
	if (io == NULL) {
		printf("axio_init=(null)\n");
		return 1;
	}
	printf("axio_printf=%d\n", axio_printf(io, "hello from axio\n"));
	printf("axio_flush=%d\n", axio_flush(io));
	memset(line, 0, sizeof line);
	errno = 0;
	result = axio_gets(line, sizeof line, io);
	got(result, line);
	memset(line, 0, sizeof line);
	errno = 0;
	result = axio_gets(line, sizeof line, io);
	got(result, line);
	axio_end(io);
	checked("close", close(listener));
	return 0;
}
