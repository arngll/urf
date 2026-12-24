/* SPDX-License-Identifier: ISC */

#include <arpa/inet.h>
#include <net/ethernet.h>
#include <sys/types.h>

#include "programs.h"
#include "../../../../../src/librax25/c/axmon.h"

static void opened_on(const char *port, struct axmon *monitor)
{
	struct sockaddr address;
	socklen_t length = sizeof address;

	memset(&address, 0, sizeof address);
	CALL("axmon_open", axmon_open(htons(ETH_P_AX25), port, monitor));
	monitor_is(monitor);
	CALL("getsockname", getsockname(monitor->fd[0], &address, &length));
	printf("  device: \"%.14s\"\n", address.sa_data);
}

static void heard_by(struct axmon *monitor)
{
	unsigned char frame[64];
	struct sockaddr address;
	socklen_t length = sizeof address;
	ssize_t got = -1;

	polled(monitor, -1);
	CALL("axmon_read", got = axmon_read(monitor->fd[0], monitor->framed[0], frame,
	    sizeof frame, &address, &length));
	if (got > 0)
		octets("frame", frame, got);
	printf("  device: \"%.14s\"\n", address.sa_data);
	CALL("axmon_read(no address)", axmon_read(monitor->fd[0], monitor->framed[0], frame, 19,
	    NULL, NULL));
	axmon_close(monitor);
	monitor_is(monitor);
}

int main(void)
{
	struct axmon every;
	struct axmon one;

	setvbuf(stdout, NULL, _IOLBF, 0);
	opened_on(NULL, &every);
	opened_on("radio", &one);
	heard_by(&every);
	heard_by(&one);
	return 0;
}
