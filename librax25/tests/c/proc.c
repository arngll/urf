/* SPDX-License-Identifier: ISC */

#include <netax25/ax25.h>
#include <netrose/rose.h>
#include <stdint.h>
#include <sys/ioctl.h>
#include <sys/stat.h>
#include <sys/syscall.h>

#include "programs.h"
#include "addresses.h"

static const char *const served[] = {
	"/proc/net/ax25",
	"/proc/net/ax25_route",
	"/proc/net/ax25_calls",
	"/proc/net/nr",
	"/proc/net/rose",
};

static void inode_of(int fd)
{
	struct stat status = { 0 };

	fstat(fd, &status);
	printf("  inode: %llu\n", (unsigned long long)status.st_ino);
}

static void cookie_of(int fd)
{
	uint64_t cookie = 0;
	socklen_t length = sizeof cookie;

	syscall(SYS_getsockopt, fd, SOL_SOCKET, SO_COOKIE, &cookie, &length);
	printf("  cookie: %016llx\n", (unsigned long long)cookie);
}

static int ax25_bound(const char *call, int ssid)
{
	struct full_sockaddr_ax25 local = path(call, ssid, "KZ2X", 1);
	int fd;

	OPEN("socket(AF_AX25, SOCK_SEQPACKET, 0)", fd, socket(AF_AX25, SOCK_SEQPACKET, 0));
	cookie_of(fd);
	inode_of(fd);
	CALL("bind", bind(fd, (const struct sockaddr *)&local, sizeof local));
	return fd;
}

static int netrom_bound(void)
{
	struct sockaddr_ax25 local = { .sax25_family = AF_NETROM };
	int fd;

	OPEN("socket(AF_NETROM, SOCK_SEQPACKET, 0)", fd, socket(AF_NETROM, SOCK_SEQPACKET, 0));
	inode_of(fd);
	encode(&local.sax25_call, "KZ2X", 2);
	CALL("bind", bind(fd, (const struct sockaddr *)&local, sizeof local));
	return fd;
}

static int rose_bound(void)
{
	struct sockaddr_rose local = {
		.srose_family = AF_ROSE,
		.srose_addr = { { 0x31, 0x00, 0x12, 0x34, 0x56 } },
	};
	int fd;

	OPEN("socket(AF_ROSE, SOCK_SEQPACKET, 0)", fd, socket(AF_ROSE, SOCK_SEQPACKET, 0));
	inode_of(fd);
	encode(&local.srose_call, "KZ2X", 9);
	CALL("bind", bind(fd, (const struct sockaddr *)&local, sizeof local));
	return fd;
}

static void uid_of(int fd, const char *name, unsigned long request, const char *call, int ssid)
{
	struct sockaddr_ax25 address = { .sax25_family = AF_AX25 };
	char label[64];

	encode(&address.sax25_call, call, ssid);
	address.sax25_uid = 4001;
	snprintf(label, sizeof label, "ioctl(%s, %s-%d)", name, call, ssid);
	CALL(label, ioctl(fd, request, &address));
}

static void streamed(const char *path, int lines)
{
	char line[256];
	FILE *stream;

	errno = EDOM;
	stream = fopen(path, "r");
	if (stream == NULL) {
		printf("fopen(%s): NULL %s\n", path, strerrorname_np(errno));
		return;
	}
	printf("fopen(%s): stream %s\n", path, strerrorname_np(errno));
	for (int count = 0; count != lines && fgets(line, sizeof line, stream) != NULL; count++)
		printf("  | %s", line);
	fclose(stream);
}

static void opened_whole(const char *path)
{
	char label[64];

	snprintf(label, sizeof label, "open(%s)", path);
	OPENED(label, open(path, O_RDONLY));
}

int main(void)
{
	struct full_sockaddr_ax25 remote = path("N0CALL", 0, "G4KLX", 0);
	long policy = 1;
	int listener;
	int caller;

	listener = ax25_bound("KZ2X", 7);
	CALL("listen", listen(listener, 5));
	caller = ax25_bound("KZ2X", 8);
	CALL("connect", connect(caller, (const struct sockaddr *)&remote, sizeof remote));
	netrom_bound();
	rose_bound();
	uid_of(listener, "SIOCAX25GETUID", SIOCAX25GETUID, "KZ2X", 0);
	uid_of(caller, "SIOCAX25GETUID", SIOCAX25GETUID, "KZ2X", 3);
	uid_of(caller, "SIOCAX25GETUID", SIOCAX25GETUID, "KZ2X", 1);
	uid_of(listener, "SIOCAX25ADDUID", SIOCAX25ADDUID, "KZ2X", 1);
	uid_of(listener, "SIOCAX25DELUID", SIOCAX25DELUID, "KZ2X", 0);
	CALL("ioctl(SIOCAX25NOUID, 1)", ioctl(listener, SIOCAX25NOUID, &policy));
	for (size_t i = 0; i < sizeof served / sizeof served[0]; i++) {
		streamed(served[i], -1);
		opened_whole(served[i]);
	}
	streamed("/proc/net/unix", 1);
	return 0;
}
