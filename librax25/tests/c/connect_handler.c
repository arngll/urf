/* SPDX-License-Identifier: ISC */

#include <signal.h>
#include <string.h>

#include "programs.h"

enum { DESCRIPTORS_COUNTED = 64, SIGNALS_NAMED = 32 };

static const unsigned char kz2x_2[16] = {
	0x03, 0x00, 0x96, 0xb4, 0x64, 0xb0, 0x40, 0x40,
	0x64, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
};

static volatile sig_atomic_t open_in_handler;
static sigset_t blocked_in_handler;

static int descriptors_open(void)
{
	int open = 0;

	for (int fd = 0; fd < DESCRIPTORS_COUNTED; fd++)
		if (fcntl(fd, F_GETFD) >= 0)
			open++;
	return open;
}

static void look(int signal)
{
	int saved_errno = errno;

	(void)signal;
	open_in_handler = descriptors_open();
	sigprocmask(SIG_BLOCK, NULL, &blocked_in_handler);
	errno = saved_errno;
}

int main(void)
{
	struct sigaction action = { .sa_handler = look };
	sigset_t hangup;
	int open_before;
	int fd;

	sigemptyset(&action.sa_mask);
	sigaction(SIGUSR2, &action, NULL);
	sigemptyset(&hangup);
	sigaddset(&hangup, SIGHUP);
	sigprocmask(SIG_BLOCK, &hangup, NULL);
	OPEN("socket", fd, socket(AF_AX25, SOCK_SEQPACKET, 0));
	open_before = descriptors_open();
	CALL("connect", connect(fd, (const struct sockaddr *)kz2x_2, sizeof kz2x_2));
	printf("  descriptors open in the handler: %d more\n",
	    (int)open_in_handler - open_before);
	printf("  blocked in the handler:");
	for (int signal = 1; signal < SIGNALS_NAMED; signal++)
		if (sigismember(&blocked_in_handler, signal))
			printf(" %s", sigabbrev_np(signal));
	printf("\n");
	return 0;
}
