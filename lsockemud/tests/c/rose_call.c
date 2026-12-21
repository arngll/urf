/* SPDX-License-Identifier: ISC */

#include <errno.h>
#include <netax25/ax25.h>
#include <netrose/rose.h>
#include <signal.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/ioctl.h>
#include <sys/socket.h>
#include <unistd.h>

#include "programs.h"

static void after_the_clear(int fd)
{
	struct rose_cause_struct cause;
	struct full_sockaddr_rose peer;
	socklen_t length = sizeof peer;
	char packet[1024];
	ssize_t got;

	while ((got = read(fd, packet, sizeof packet)) > 0)
		printf("read: %zd octets\n", got);
	if (got < 0)
		printf("read: %s\n", strerrorname_np(errno));
	else
		printf("read: end of file\n");
	checked("ioctl(SIOCRSGCAUSE)", ioctl(fd, SIOCRSGCAUSE, &cause));
	printf("cause: %u diagnostic: %u\n", cause.cause, cause.diagnostic);
	if (getpeername(fd, (struct sockaddr *)&peer, &length) < 0)
		printf("getpeername: %s\n", strerrorname_np(errno));
	if (write(fd, "late\r", 5) < 0)
		printf("write: %s\n", strerrorname_np(errno));
}

int main(int argc, char **argv)
{
	struct sockaddr_rose local = {
		.srose_family = AF_ROSE,
		.srose_addr = { { 0x31, 0x00, 0x12, 0x34, 0x56 } },
	};
	struct sockaddr_rose far = {
		.srose_family = AF_ROSE,
		.srose_addr = { { 0x31, 0x00, 0x76, 0x54, 0x32 } },
	};
	size_t length = argc >= 2 ? strtoul(argv[1], NULL, 10) : 0;
	int cleared = argc == 3 && strcmp(argv[2], "cleared") == 0;
	char *message;
	char packet[1024];
	int fd;

	setvbuf(stdout, NULL, _IOLBF, 0);
	signal(SIGPIPE, SIG_IGN);
	message = malloc(length);
	if (message == NULL || length == 0) {
		fprintf(stderr, "usage: rose_call length [cleared]\n");
		return 1;
	}
	memset(message, 'x', length - 1);
	message[length - 1] = '\r';
	encode(&local.srose_call, "KZ2X", 7);
	encode(&far.srose_call, "KZ2Y", 9);
	fd = checked("socket", socket(AF_ROSE, SOCK_SEQPACKET, 0));
	checked("bind", bind(fd, (const struct sockaddr *)&local, sizeof local));
	checked("connect", connect(fd, (const struct sockaddr *)&far, sizeof far));
	printf("wrote: %ld octets\n", checked("write", write(fd, message, length)));
	if (cleared)
		after_the_clear(fd);
	else
		printf("read: %ld octets\n", checked("read", read(fd, packet, sizeof packet)));
	checked("close", close(fd));
	free(message);
	return 0;
}
