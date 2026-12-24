/* SPDX-License-Identifier: ISC */

#include "programs.h"

#define SENT 2

#ifndef SO_PASSPIDFD
#define SO_PASSPIDFD 76
#endif

static int count_open(void)
{
	int count = 0;

	for (int fd = 0; fd < 64; fd++)
		if (fcntl(fd, F_GETFD) >= 0)
			count++;
	return count;
}

union control {
	struct cmsghdr header;
	char room[CMSG_SPACE(SENT * sizeof(int))];
};

static void send_two(int fd)
{
	int descriptors[SENT] = { STDOUT_FILENO, STDERR_FILENO };
	struct iovec data = { .iov_base = "x", .iov_len = 1 };
	union control control;
	struct msghdr message = {
		.msg_iov = &data,
		.msg_iovlen = 1,
		.msg_control = &control,
		.msg_controllen = sizeof control,
	};

	memset(&control, 0, sizeof control);
	control.header.cmsg_level = SOL_SOCKET;
	control.header.cmsg_type = SCM_RIGHTS;
	control.header.cmsg_len = CMSG_LEN(sizeof descriptors);
	memcpy(CMSG_DATA(&control.header), descriptors, sizeof descriptors);
	CALL("sendmsg", sendmsg(fd, &message, 0));
}

static void send_with_pidfd(int from, int to)
{
	int on = 1;

	CALL("setsockopt(SO_PASSPIDFD)",
	    setsockopt(to, SOL_SOCKET, SO_PASSPIDFD, &on, sizeof on));
	CALL("send", send(from, "x", 1, 0));
}

static void show_control(const struct msghdr *message)
{
	const struct cmsghdr *header = CMSG_FIRSTHDR(message);

	printf("  truncated: %d\n", (message->msg_flags & MSG_CTRUNC) != 0);
	if (header == NULL || header->cmsg_level != SOL_SOCKET ||
	    header->cmsg_type != SCM_RIGHTS) {
		printf("  no SCM_RIGHTS\n");
		return;
	}
	printf("  SCM_RIGHTS: %zu descriptors\n",
	    (header->cmsg_len - CMSG_LEN(0)) / sizeof(int));
}

static int receive(const char *call, int fd)
{
	char data[4];
	struct iovec buffer = { .iov_base = data, .iov_len = sizeof data };
	union control control;
	struct mmsghdr message = {
		.msg_hdr = {
			.msg_iov = &buffer,
			.msg_iovlen = 1,
			.msg_control = &control,
			.msg_controllen = sizeof control,
		},
	};

	if (strcmp(call, "recv") == 0) {
		CALL(call, recv(fd, data, sizeof data, 0));
	} else if (strcmp(call, "recvfrom") == 0) {
		CALL(call, recvfrom(fd, data, sizeof data, 0, NULL, NULL));
	} else if (strcmp(call, "read") == 0) {
		CALL(call, read(fd, data, sizeof data));
	} else if (strcmp(call, "recvmsg") == 0) {
		CALL(call, recvmsg(fd, &message.msg_hdr, 0));
		show_control(&message.msg_hdr);
	} else if (strcmp(call, "recvmmsg") == 0) {
		CALL(call, recvmmsg(fd, &message, 1, 0, NULL));
		show_control(&message.msg_hdr);
	} else {
		return 2;
	}
	return 0;
}

int main(int argc, char **argv)
{
	int ends[2];
	int before;
	int status;

	if (argc < 2 || socketpair(AF_UNIX, SOCK_STREAM, 0, ends) < 0)
		return 2;
	if (argc == 3 && strcmp(argv[2], "pidfd") == 0)
		send_with_pidfd(ends[0], ends[1]);
	else
		send_two(ends[0]);
	before = count_open();
	status = receive(argv[1], ends[1]);
	printf("  descriptors gained: %d\n", count_open() - before);
	return status;
}
