/* SPDX-License-Identifier: ISC */

#include <stdio.h>
#include <string.h>
#include <unistd.h>
#include <netax25/ax25io.h>

#define LINES 3
#define PACKET_LENGTH 32

static int speak(void)
{
	ax25io *io = axio_init(STDIN_FILENO, STDOUT_FILENO, PACKET_LENGTH, AX25_EOL);

	if (io == NULL)
		return 1;
	fprintf(stderr, "axio_compr=%d\n", axio_compr(io, 1));
	for (int line = 0; line < LINES; line++)
		axio_printf(io, "line %d\n", line);
	if (axio_flush(io) < 0)
		return 1;
	axio_end(io);
	return 0;
}

static int hear(void)
{
	ax25io *io = axio_init(STDIN_FILENO, STDOUT_FILENO, PACKET_LENGTH, AX25_EOL);
	char text[256];

	if (io == NULL)
		return 1;
	printf("axio_compr=%d\n", axio_compr(io, 1));
	for (int line = 0; line < LINES; line++) {
		memset(text, 0, sizeof text);
		axio_gets(text, sizeof text, io);
		printf("%s\n", text);
	}
	axio_end(io);
	return 0;
}

int main(int argc, char **argv)
{
	if (argc != 2)
		return 2;
	return strcmp(argv[1], "speak") == 0 ? speak() : hear();
}
