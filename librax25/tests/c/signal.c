/* SPDX-License-Identifier: ISC */

#include <signal.h>
#include <sys/time.h>

#include "programs.h"

static const unsigned char kz2x_1[16] = {
	0x03, 0x00, 0x96, 0xb4, 0x64, 0xb0, 0x40, 0x40,
	0x62, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
};

static void rang(int signal)
{
	(void)signal;
}

static void ring_soon(int flags)
{
	struct sigaction action = { .sa_handler = rang, .sa_flags = flags };
	struct itimerval soon = { .it_value = { .tv_usec = 100000 } };

	sigemptyset(&action.sa_mask);
	sigaction(SIGALRM, &action, NULL);
	setitimer(ITIMER_REAL, &soon, NULL);
}

int main(void)
{
	int pair[2];

	CALL("socketpair", socketpair(AF_UNIX, SOCK_SEQPACKET, 0, pair));
	CALL("bind(rax25/ax25/seqpacket/<pid>)", named_as_ours(pair[0]));
	ring_soon(0);
	CALL("bind", bind(pair[0], (const struct sockaddr *)kz2x_1, sizeof kz2x_1));
	ring_soon(SA_RESTART);
	CALL("bind", bind(pair[0], (const struct sockaddr *)kz2x_1, sizeof kz2x_1));
	return 0;
}
