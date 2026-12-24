/* SPDX-License-Identifier: ISC */

#include <arpa/inet.h>
#include <fcntl.h>
#include <linux/if_ether.h>
#include <sys/syscall.h>

#include "programs.h"

static void describe(int fd)
{
	struct sockaddr_un address;
	socklen_t length = sizeof address;

	if (fd < 0)
		return;
	if (syscall(SYS_getsockname, fd, &address, &length) < 0) {
		printf("  name: %s\n", strerrorname_np(errno));
		return;
	}
	printf("  name: @%.*s\n",
	    (int)(length - offsetof(struct sockaddr_un, sun_path) - 1),
	    address.sun_path + 1);
	printf("  close-on-exec: %d\n", (fcntl(fd, F_GETFD) & FD_CLOEXEC) != 0);
	printf("  non-blocking: %d\n", (fcntl(fd, F_GETFL) & O_NONBLOCK) != 0);
}

int main(void)
{
	int fd;

	OPEN("socket(AF_INET, SOCK_DGRAM, 0)", fd, socket(AF_INET, SOCK_DGRAM, 0));
	OPEN("socket(AF_AX25, SOCK_SEQPACKET, 0)", fd,
	    socket(AF_AX25, SOCK_SEQPACKET, 0));
	describe(fd);
	OPEN("socket(AF_AX25, SOCK_SEQPACKET | SOCK_CLOEXEC | SOCK_NONBLOCK, 0)", fd,
	    socket(AF_AX25, SOCK_SEQPACKET | SOCK_CLOEXEC | SOCK_NONBLOCK, 0));
	describe(fd);
	OPEN("socket(AF_NETROM, SOCK_SEQPACKET | SOCK_CLOEXEC, 0)", fd,
	    socket(AF_NETROM, SOCK_SEQPACKET | SOCK_CLOEXEC, 0));
	describe(fd);
	OPEN("socket(AF_ROSE, SOCK_SEQPACKET | SOCK_NONBLOCK, 0)", fd,
	    socket(AF_ROSE, SOCK_SEQPACKET | SOCK_NONBLOCK, 0));
	describe(fd);
	OPEN("socket(AF_PACKET, SOCK_PACKET, htons(ETH_P_AX25))", fd,
	    socket(AF_PACKET, SOCK_PACKET, htons(ETH_P_AX25)));
	OPEN("socket(AF_AX25, SOCK_STREAM, 0)", fd, socket(AF_AX25, SOCK_STREAM, 0));
	return 0;
}
