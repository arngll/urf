/* SPDX-License-Identifier: ISC */

#include <errno.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <unistd.h>
#include <netax25/ax25io.h>

#define LINES 3
#define PACKET_LENGTH 32

static void say(ax25io *io, const char *name, int turn)
{
	for (int line = 0; line < LINES; line++)
		axio_printf(io, "line %d of turn %d from %s\n", line, turn, name);
	if (axio_flush(io) < 0) {
		fprintf(stderr, "axio_flush: errno %d\n", errno);
		exit(1);
	}
}

static void hear(ax25io *io)
{
	char text[256];

	for (int line = 0; line < LINES; line++) {
		int length;

		memset(text, 0, sizeof text);
		length = axio_gets(text, sizeof text, io);
		fprintf(stderr, "axio_gets=%d %s\n", length, text);
	}
}

int main(int argc, char **argv)
{
	ax25io *io;

	if (argc != 3)
		return 2;
	io = axio_init(STDIN_FILENO, STDOUT_FILENO, PACKET_LENGTH, AX25_EOL);
	if (io == NULL)
		return 1;
	fprintf(stderr, "axio_compr=%d\n", axio_compr(io, 1));
	if (strcmp(argv[2], "first") == 0) {
		say(io, argv[1], 1);
		hear(io);
		say(io, argv[1], 2);
	} else {
		hear(io);
		say(io, argv[1], 1);
		hear(io);
	}
	axio_end(io);
	return 0;
}
