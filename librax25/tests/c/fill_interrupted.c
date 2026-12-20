/* SPDX-License-Identifier: ISC */

#include <signal.h>
#include <sys/time.h>

#include "programs.h"

static const unsigned char kz2x_2[16] = {
	0x03, 0x00, 0x96, 0xb4, 0x64, 0xb0, 0x40, 0x40,
	0x64, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
};

static volatile sig_atomic_t alarms;

static void rang(int signal)
{
	(void)signal;
	alarms++;
}

static void ring_every(long microseconds)
{
	struct sigaction action = { .sa_handler = rang };
	struct itimerval every = {
		.it_interval = { .tv_usec = microseconds },
		.it_value = { .tv_usec = microseconds },
	};

	sigemptyset(&action.sa_mask);
	sigaction(SIGALRM, &action, NULL);
	setitimer(ITIMER_REAL, &every, NULL);
}

int main(void)
{
	int fd;

	OPEN("socket", fd, socket(AF_AX25, SOCK_SEQPACKET, 0));
	CALL("fcntl", fcntl(fd, F_SETFL, O_NONBLOCK));
	ring_every(1000);
	CALL("connect", connect(fd, (const struct sockaddr *)kz2x_2, sizeof kz2x_2));
	ring_every(0);
	printf("  alarms: %s\n", alarms >= 10 ? "many" : "few");
	return 0;
}
