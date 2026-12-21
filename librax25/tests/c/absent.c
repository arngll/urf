/* SPDX-License-Identifier: ISC */

#include <sys/time.h>

#include "programs.h"

int main(void)
{
	int fd;
	int pair[2];
	unsigned char name[16] = { 0 };
	socklen_t length = sizeof name;
	int type = 0;
	socklen_t type_length = sizeof type;
	struct timeval timeout = { .tv_sec = 1 };

	OPEN("socket(AF_AX25, SOCK_SEQPACKET, 0)", fd, socket(AF_AX25, SOCK_SEQPACKET, 0));
	CALL("socketpair", socketpair(AF_UNIX, SOCK_SEQPACKET, 0, pair));
	CALL("bind(rax25/ax25/seqpacket/<pid>)", named_as_ours(pair[0]));
	CALL("bind", bind(pair[0], (struct sockaddr *)name, sizeof name));
	CALL("getsockname", getsockname(pair[0], (struct sockaddr *)name, &length));
	CALL("accept", accept(pair[0], NULL, NULL));
	CALL("setsockopt(SOL_SOCKET, SO_RCVTIMEO)",
	    setsockopt(pair[0], SOL_SOCKET, SO_RCVTIMEO, &timeout, sizeof timeout));
	CALL("getsockopt(SOL_SOCKET, SO_TYPE)",
	    getsockopt(pair[0], SOL_SOCKET, SO_TYPE, &type, &type_length));
	return 0;
}
