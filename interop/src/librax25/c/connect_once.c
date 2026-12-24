/* SPDX-License-Identifier: ISC */

#include <sys/resource.h>

#include "programs.h"

static const unsigned char kz2x_2[16] = {
	0x03, 0x00, 0x96, 0xb4, 0x64, 0xb0, 0x40, 0x40,
	0x64, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
};

static int leave_one_descriptor(int fd)
{
	int lowest_free = dup(fd);
	struct rlimit limit;

	getrlimit(RLIMIT_NOFILE, &limit);
	limit.rlim_cur = lowest_free + 1;
	close(lowest_free);
	errno = EDOM;
	return setrlimit(RLIMIT_NOFILE, &limit);
}

int main(int argc, char **argv)
{
	int pair[2];

	CALL("socketpair", socketpair(AF_UNIX, SOCK_SEQPACKET, 0, pair));
	CALL("bind(rax25/ax25/seqpacket/<pid>)", named_as_ours(pair[0]));
	if (argc > 1 && strcmp(argv[1], "one-descriptor-left") == 0)
		CALL("setrlimit", leave_one_descriptor(pair[0]));
	if (argc > 1 && strcmp(argv[1], "nonblocking") == 0)
		CALL("fcntl", fcntl(pair[0], F_SETFL, O_NONBLOCK));
	report_signals(SIGUSR2);
	fflush(stdout);
	CALL("connect", connect(pair[0], (const struct sockaddr *)kz2x_2, sizeof kz2x_2));
	return 0;
}
