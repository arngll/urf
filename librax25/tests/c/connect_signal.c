/* SPDX-License-Identifier: ISC */

#include <signal.h>
#include <stdlib.h>

#include "programs.h"

static const unsigned char kz2x_2[16] = {
	0x03, 0x00, 0x96, 0xb4, 0x64, 0xb0, 0x40, 0x40,
	0x64, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
};

static volatile sig_atomic_t handled;

static void count(int signal)
{
	(void)signal;
	handled++;
}

static void handle(int signal, int flags)
{
	struct sigaction action = { .sa_handler = count, .sa_flags = flags };

	sigemptyset(&action.sa_mask);
	sigaction(signal, &action, NULL);
}

static void connect_once(int fd)
{
	CALL("connect", connect(fd, (const struct sockaddr *)kz2x_2, sizeof kz2x_2));
	printf("  handled: %d\n", (int)handled);
}

int main(int argc, char **argv)
{
	sigset_t hangup;
	int fd;

	if (argc != 2)
		return 2;
	handle(SIGUSR1, SA_RESTART);
	handle(SIGUSR2, 0);
	handle(SIGHUP, 0);
	signal(SIGWINCH, SIG_DFL);
	signal(SIGPIPE, SIG_IGN);
	sigemptyset(&hangup);
	sigaddset(&hangup, SIGHUP);
	sigprocmask(SIG_BLOCK, &hangup, NULL);
	OPEN("socket", fd, socket(atoi(argv[1]), SOCK_SEQPACKET, 0));
	connect_once(fd);
	connect_once(fd);
	connect_once(fd);
	connect_once(fd);
	connect_once(fd);
	return 0;
}
