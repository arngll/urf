/* SPDX-License-Identifier: ISC */

#include "programs.h"

#define ACCEPTED(call, expression) \
	do { \
		errno = EDOM; \
		int fd_ = (expression); \
		int error_ = errno; \
		accepted(call, fd_, error_); \
	} while (0)

static void accepted(const char *call, int fd, int error)
{
	opened(call, fd, error);
	if (fd < 0)
		return;
	cloexec_of(fd);
	nonblocking_of(fd);
	quote(fd);
	close(fd);
}

static void short_address(int fd)
{
	unsigned char address[12];
	socklen_t length = 8;

	memset(address, 0xee, sizeof address);
	ACCEPTED("accept", accept(fd, (struct sockaddr *)address, &length));
	printf("  length: %u\n", (unsigned)length);
	octets("buffer", address, sizeof address);
}

int main(void)
{
	int fd;
	int datagram;

	OPEN("socket(AF_AX25, SOCK_SEQPACKET, 0)", fd, socket(AF_AX25, SOCK_SEQPACKET, 0));
	CALL("accept4(SOCK_NONBLOCK | 1)", accept4(fd, NULL, NULL, SOCK_NONBLOCK | 1));
	CALL("accept", accept(fd, NULL, NULL));
	CALL("accept", accept(fd, NULL, NULL));
	short_address(fd);
	ACCEPTED("accept4(SOCK_NONBLOCK | SOCK_CLOEXEC)",
	    accept4(fd, NULL, NULL, SOCK_NONBLOCK | SOCK_CLOEXEC));
	CALL("accept", accept(fd, NULL, NULL));
	OPEN("socket(AF_AX25, SOCK_DGRAM, 0)", datagram, socket(AF_AX25, SOCK_DGRAM, 0));
	CALL("accept", accept(datagram, NULL, NULL));
	return 0;
}
