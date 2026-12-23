/* SPDX-License-Identifier: ISC */

#include <sys/uio.h>

#include "programs.h"

static const unsigned char kz2x_1[16] = {
	0x03, 0x00, 0x96, 0xb4, 0x64, 0xb0, 0x40, 0x40,
	0x62, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
};

static volatile socklen_t negative = (socklen_t)-1;

static void next_message(int fd)
{
	char text[8];
	ssize_t length;

	CALL("recv", length = recv(fd, text, sizeof text, MSG_DONTWAIT));
	if (length > 0)
		printf("  | %.*s\n", (int)length, text);
}

static void receive(int fd)
{
	unsigned char name[16];
	char text[8];
	struct iovec piece = { .iov_base = text, .iov_len = sizeof text };
	struct mmsghdr message = { .msg_hdr = {
		.msg_name = name,
		.msg_namelen = negative,
		.msg_iov = &piece,
		.msg_iovlen = 1,
	} };
	socklen_t length = negative;

	CALL("recvmsg", recvmsg(fd, &message.msg_hdr, MSG_DONTWAIT));
	next_message(fd);
	message.msg_hdr.msg_name = NULL;
	message.msg_hdr.msg_namelen = negative;
	CALL("recvmsg(no name)", recvmsg(fd, &message.msg_hdr, MSG_DONTWAIT));
	message.msg_hdr.msg_name = name;
	message.msg_hdr.msg_namelen = negative;
	CALL("recvmmsg", recvmmsg(fd, &message, 1, MSG_DONTWAIT, NULL));
	next_message(fd);
	CALL("recvfrom", recvfrom(fd, text, sizeof text, MSG_DONTWAIT,
	    (struct sockaddr *)name, &length));
	next_message(fd);
}

static void transmit(int fd)
{
	struct iovec piece = { .iov_base = "hi", .iov_len = 2 };
	struct msghdr message = {
		.msg_name = (void *)kz2x_1,
		.msg_namelen = negative,
		.msg_iov = &piece,
		.msg_iovlen = 1,
	};

	CALL("sendmsg", sendmsg(fd, &message, 0));
	CALL("sendto", sendto(fd, "hi", 2, 0, (const struct sockaddr *)kz2x_1, negative));
}

int main(void)
{
	int fd;

	OPEN("socket", fd, socket(AF_AX25, SOCK_SEQPACKET, 0));
	receive(fd);
	transmit(fd);
	return 0;
}
