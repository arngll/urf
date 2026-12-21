/* SPDX-License-Identifier: ISC */

#include <netax25/ax25.h>
#include <poll.h>
#include <sys/ioctl.h>
#include <sys/time.h>

#include "programs.h"
#include "addresses.h"

static void kill_circuit(int fd)
{
	struct ax25_ctl_struct control;

	memset(&control, 0, sizeof control);
	encode(&control.port_addr, "KZ2X", 1);
	encode(&control.source_addr, "KZ2X", 7);
	encode(&control.dest_addr, "N0CALL", 0);
	control.cmd = AX25_KILL;
	control.digi_count = 1;
	encode(&control.digi_addr[0], "G4KLX", 0);
	CALL("ioctl(SIOCAX25CTLCON, AX25_KILL)", ioctl(fd, SIOCAX25CTLCON, &control));
}

int main(void)
{
	struct full_sockaddr_ax25 local = path("KZ2X", 7, "KZ2X", 1);
	struct full_sockaddr_ax25 far = path("N0CALL", 0, "G4KLX", 0);
	struct pollfd ready;
	struct timeval stamp;
	socklen_t length = sizeof(int);
	int fd, other, waiting = -1, room = -1, sndbuf = -1;
	char data[64];

	OPEN("socket", fd, socket(AF_AX25, SOCK_SEQPACKET, 0));
	CALL("bind", bind(fd, (const struct sockaddr *)&local, sizeof local));
	CALL("connect", connect(fd, (const struct sockaddr *)&far, sizeof far));
	ready = (struct pollfd){ .fd = fd, .events = POLLIN };
	CALL("poll", poll(&ready, 1, 10000));
	CALL("ioctl(TIOCINQ)", ioctl(fd, TIOCINQ, &waiting));
	printf("  waiting: %d\n", waiting);
	CALL("ioctl(TIOCOUTQ)", ioctl(fd, TIOCOUTQ, &room));
	getsockopt(fd, SOL_SOCKET, SO_SNDBUF, &sndbuf, &length);
	printf("  room is SO_SNDBUF: %d\n", room == sndbuf);
	CALL("ioctl(SIOCGSTAMP)", ioctl(fd, SIOCGSTAMP, &stamp));
	OPEN("socket", other, socket(AF_AX25, SOCK_SEQPACKET, 0));
	kill_circuit(other);
	CALL("read", read(fd, data, sizeof data));
	CALL("read", read(fd, data, sizeof data));
	return 0;
}
