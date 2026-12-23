/* SPDX-License-Identifier: ISC */

#include <netax25/ax25.h>
#include <sys/uio.h>

#include "programs.h"
#include "addresses.h"

static volatile socklen_t negative = (socklen_t)-1;

static int receive_two(int fd, socklen_t second_name_length, int flags)
{
	char texts[2][8];
	unsigned char name[sizeof(struct full_sockaddr_ax25)];
	struct iovec pieces[2];
	struct mmsghdr messages[2];

	memset(messages, 0, sizeof messages);
	for (int i = 0; i < 2; i++) {
		pieces[i] = (struct iovec){ .iov_base = texts[i], .iov_len = sizeof texts[i] };
		messages[i].msg_hdr.msg_iov = &pieces[i];
		messages[i].msg_hdr.msg_iovlen = 1;
	}
	messages[1].msg_hdr.msg_name = name;
	messages[1].msg_hdr.msg_namelen = second_name_length;
	return recvmmsg(fd, messages, 2, flags, NULL);
}

static void error_of(int fd)
{
	int error = -1;
	socklen_t length = sizeof error;

	CALL("getsockopt(SOL_SOCKET, SO_ERROR)",
	    getsockopt(fd, SOL_SOCKET, SO_ERROR, &error, &length));
	printf("  error: %s\n", error == 0 ? "0" : strerrorname_np(error));
}

int main(void)
{
	struct full_sockaddr_ax25 local = path("KZ2X", 7, "KZ2X", 1);
	struct full_sockaddr_ax25 remote = path("N0CALL", 0, "G4KLX", 0);
	int fd;

	OPEN("socket", fd, socket(AF_AX25, SOCK_SEQPACKET, 0));
	CALL("bind", bind(fd, (const struct sockaddr *)&local, sizeof local));
	CALL("connect", connect(fd, (const struct sockaddr *)&remote, sizeof remote));
	CALL("recvmmsg", receive_two(fd, negative, 0));
	error_of(fd);
	error_of(fd);
	CALL("recvmmsg", receive_two(fd, negative, 0));
	CALL("recvmmsg", receive_two(fd, sizeof local, MSG_DONTWAIT));
	CALL("recvmmsg", receive_two(fd, sizeof local, MSG_DONTWAIT));
	CALL("close", close(fd));
	return 0;
}
