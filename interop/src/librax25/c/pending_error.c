/* SPDX-License-Identifier: ISC */

#include <sys/uio.h>

#include "programs.h"

static volatile socklen_t negative = (socklen_t)-1;

static int receive_two(int fd, socklen_t second_name_length, int flags)
{
	char texts[2][8];
	unsigned char name[16];
	struct iovec pieces[2];
	struct mmsghdr messages[2];

	memset(messages, 0, sizeof messages);
	for (int i = 0; i < 2; i++) {
		pieces[i] = (struct iovec){ .iov_base = texts[i], .iov_len = sizeof texts[i] };
		messages[i].msg_hdr.msg_iov = &pieces[i];
		messages[i].msg_hdr.msg_iovlen = 1;
	}
	if (second_name_length != 0) {
		messages[1].msg_hdr.msg_name = name;
		messages[1].msg_hdr.msg_namelen = second_name_length;
	}
	return recvmmsg(fd, messages, 2, flags, NULL);
}

int main(int argc, char **argv)
{
	int fd;
	socklen_t second_name_length = 0;

	if (argc != 2)
		return 2;
	if (strcmp(argv[1], "invalid") == 0)
		second_name_length = negative;
	OPEN("socket", fd, socket(AF_AX25, SOCK_SEQPACKET, 0));
	CALL("recvmmsg", receive_two(fd, second_name_length, MSG_DONTWAIT));
	CALL("recvmmsg", receive_two(fd, 0, MSG_DONTWAIT));
	CALL("recvmmsg", receive_two(fd, 0, MSG_DONTWAIT));
	return 0;
}
