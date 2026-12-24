/* SPDX-License-Identifier: ISC */

#include "programs.h"

#define SOL_AX25 257
#define AX25_WINDOW 1

static volatile socklen_t negative = (socklen_t)-1;

int main(void)
{
	int fd;
	int value = 4;
	socklen_t length = negative;

	OPEN("socket", fd, socket(AF_AX25, SOCK_SEQPACKET, 0));
	CALL("setsockopt(SOL_AX25, AX25_WINDOW)",
	    setsockopt(fd, SOL_AX25, AX25_WINDOW, &value, negative));
	CALL("setsockopt(SOL_AX25, AX25_WINDOW, NULL)",
	    setsockopt(fd, SOL_AX25, AX25_WINDOW, NULL, negative));
	CALL("setsockopt(SOL_SOCKET, SO_RCVBUF)",
	    setsockopt(fd, SOL_SOCKET, SO_RCVBUF, &value, negative));
	CALL("getsockopt(SOL_AX25, AX25_WINDOW)",
	    getsockopt(fd, SOL_AX25, AX25_WINDOW, &value, &length));
	length = negative;
	CALL("getsockopt(SOL_SOCKET, SO_ERROR)",
	    getsockopt(fd, SOL_SOCKET, SO_ERROR, &value, &length));
	return 0;
}
