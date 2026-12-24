/* SPDX-License-Identifier: ISC */

#include <fcntl.h>
#include <netax25/ax25.h>
#include <sys/time.h>

#include "programs.h"

static const unsigned char kz2x_1[16] = {
	0x03, 0x00, 0x96, 0xb4, 0x64, 0xb0, 0x40, 0x40,
	0x62, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
};

static const unsigned char kz2x_2[16] = {
	0x03, 0x00, 0x96, 0xb4, 0x64, 0xb0, 0x40, 0x40,
	0x64, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
};

static void name(const char *call, int fd, int (*get)(int, struct sockaddr *, socklen_t *),
    size_t room)
{
	unsigned char buffer[32];
	socklen_t length = room;

	memset(buffer, 0xee, sizeof buffer);
	CALL(call, get(fd, (struct sockaddr *)buffer, &length));
	printf("  length: %u\n", (unsigned)length);
	octets("buffer", buffer, room < 8 ? 8 : room);
}

static void option(const char *call, int fd, int level, int option, socklen_t room)
{
	unsigned char buffer[8];
	socklen_t length = room;

	memset(buffer, 0xee, sizeof buffer);
	CALL(call, getsockopt(fd, level, option, buffer, &length));
	printf("  length: %u\n", (unsigned)length);
	octets("buffer", buffer, sizeof buffer);
}

int main(void)
{
	int fd;
	int window = 4;
	struct timeval timeout = { .tv_sec = 2, .tv_usec = 500000 };
	struct timeval read_back = { 0 };
	socklen_t length = sizeof read_back;

	OPEN("socket", fd, socket(AF_AX25, SOCK_SEQPACKET, 0));
	CALL("bind", bind(fd, (const struct sockaddr *)kz2x_1, sizeof kz2x_1));
	CALL("bind", bind(fd, (const struct sockaddr *)kz2x_1, sizeof kz2x_1));
	CALL("connect", connect(fd, (const struct sockaddr *)kz2x_2, sizeof kz2x_2));
	CALL("listen", listen(fd, 5));
	name("getsockname", fd, getsockname, 24);
	name("getsockname", fd, getsockname, 4);
	name("getpeername", fd, getpeername, 16);
	CALL("setsockopt(SOL_AX25, AX25_WINDOW)",
	    setsockopt(fd, SOL_AX25, AX25_WINDOW, &window, sizeof window));
	CALL("setsockopt(SOL_SOCKET, SO_RCVTIMEO)",
	    setsockopt(fd, SOL_SOCKET, SO_RCVTIMEO, &timeout, sizeof timeout));
	CALL("getsockopt(SOL_SOCKET, SO_RCVTIMEO)",
	    getsockopt(fd, SOL_SOCKET, SO_RCVTIMEO, &read_back, &length));
	printf("  timeout: %ld %ld\n", (long)read_back.tv_sec, (long)read_back.tv_usec);
	option("getsockopt(SOL_AX25, AX25_T1)", fd, SOL_AX25, AX25_T1, 4);
	option("getsockopt(SOL_AX25, AX25_T1)", fd, SOL_AX25, AX25_T1, 2);
	option("getsockopt(SOL_SOCKET, SO_ERROR)", fd, SOL_SOCKET, SO_ERROR, 4);
	option("getsockopt(SOL_SOCKET, SO_DOMAIN)", fd, SOL_SOCKET, SO_DOMAIN, 4);
	CALL("shutdown", shutdown(fd, SHUT_RDWR));
	CALL("fcntl", fcntl(fd, F_SETFL, O_NONBLOCK));
	CALL("connect", connect(fd, (const struct sockaddr *)kz2x_2, sizeof kz2x_2));
	return 0;
}
