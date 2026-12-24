/* SPDX-License-Identifier: ISC */

#include <arpa/inet.h>
#include <net/ethernet.h>
#include <stdlib.h>
#include <sys/time.h>

#include "programs.h"
#include "axmon.h"

static void opened_none(const char *title, int protocol, const char *port)
{
	struct axmon monitor;

	memset(&monitor, 0x55, sizeof monitor);
	printf("== %s\n", title);
	CALL("axmon_open", axmon_open(protocol, port, &monitor));
	monitor_is(&monitor);
}

static void received(int fd, int framed, size_t room)
{
	unsigned char frame[16];
	struct sockaddr address;
	socklen_t length = sizeof address;
	ssize_t got = -1;

	CALL("axmon_read", got = axmon_read(fd, framed, frame, room, &address, &length));
	if (got > 0)
		octets("frame", frame, got);
}

static void two_sources(int far[2], struct axmon *monitor)
{
	int pair[2];

	memset(monitor, 0, sizeof *monitor);
	monitor->fd[2] = -1;
	monitor->kind[1] = 1;
	monitor->kind[2] = 2;
	monitor->mask = 3;
	monitor->nfd = 3;
	for (int i = 0; i < 2; i++) {
		if (socketpair(AF_UNIX, SOCK_SEQPACKET, 0, pair) < 0)
			exit(1);
		monitor->fd[i] = pair[0];
		far[i] = pair[1];
	}
}

static void interrupted(struct axmon *monitor)
{
	struct itimerval soon = { .it_value = { .tv_usec = 100000 } };

	report_signals(SIGALRM);
	setitimer(ITIMER_REAL, &soon, NULL);
	polled(monitor, -1);
}

int main(void)
{
	struct axmon monitor;
	int far[2];

	setvbuf(stdout, NULL, _IOLBF, 0);
	opened_none("every port", htons(ETH_P_AX25), NULL);
	opened_none("no name", htons(ETH_P_AX25), "");
	opened_none("a port without an interface", htons(ETH_P_AX25), "radio");
	opened_none("no port", htons(ETH_P_AX25), "nowhere");
	CALL("axmon_open(NULL)", axmon_open(htons(ETH_P_AX25), NULL, NULL));

	printf("== two sources\n");
	two_sources(far, &monitor);
	for (int i = 0; i < 4; i++)
		printf("%s\n", axmon_source_name(&monitor, i));
	printf("axmon_framed: %d\n", axmon_framed(monitor.fd[0]));
	polled(&monitor, 0);
	interrupted(&monitor);
	if (send(far[1], "\0abc", 4, 0) != 4 || send(far[1], "\0def", 4, 0) != 4)
		return 1;
	polled(&monitor, -1);
	received(monitor.fd[1], 0, 16);
	received(monitor.fd[1], 0, 3);
	received(monitor.fd[1], 1, 16);
	received(-1, 0, 16);
	close(far[0]);
	polled(&monitor, -1);
	received(monitor.fd[0], 0, 16);
	printf("axmon_retire(0): %d\n", axmon_retire(&monitor, 0));
	monitor_is(&monitor);
	printf("axmon_retire(0): %d\n", axmon_retire(&monitor, 0));
	printf("axmon_retire(3): %d\n", axmon_retire(&monitor, 3));
	axmon_close(&monitor);
	monitor_is(&monitor);
	if (send(far[1], "x", 1, MSG_NOSIGNAL) == 1)
		return 1;
	polled(&monitor, -1);
	return 0;
}
