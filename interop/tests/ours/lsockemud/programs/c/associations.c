/* SPDX-License-Identifier: ISC */

#include <netax25/ax25.h>
#include <sys/ioctl.h>

#include "programs.h"
#include "addresses.h"

static void associate(int fd, unsigned long request, const char *name)
{
	struct sockaddr_ax25 user = { .sax25_family = AF_AX25 };

	encode(&user.sax25_call, "G4KLX", 0);
	user.sax25_uid = getuid();
	CALL(name, ioctl(fd, request, &user));
}

static void bound(void)
{
	struct full_sockaddr_ax25 address = path("KZ2X", 7, "KZ2X", 1);
	socklen_t length = sizeof address;
	int fd;

	OPEN("socket(AF_AX25, SOCK_SEQPACKET, 0)", fd, socket(AF_AX25, SOCK_SEQPACKET, 0));
	CALL("bind", bind(fd, (const struct sockaddr *)&address, sizeof address));
	memset(&address, 0, sizeof address);
	CALL("getsockname", getsockname(fd, (struct sockaddr *)&address, &length));
	path_of(&address, length);
}

static void listed(void)
{
	int fd;

	OPEN("open(/proc/net/ax25_calls)", fd, open("/proc/net/ax25_calls", O_RDONLY));
	quote(fd);
}

int main(void)
{
	int fd;

	OPEN("socket(AF_AX25, SOCK_SEQPACKET, 0)", fd, socket(AF_AX25, SOCK_SEQPACKET, 0));
	associate(fd, SIOCAX25ADDUID, "ioctl(SIOCAX25ADDUID, G4KLX)");
	bound();
	listed();
	associate(fd, SIOCAX25DELUID, "ioctl(SIOCAX25DELUID, G4KLX)");
	listed();
	bound();
	return 0;
}
