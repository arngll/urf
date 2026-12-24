/* SPDX-License-Identifier: ISC */

#include <netax25/axmon.h>

static inline void monitor_is(const struct axmon *monitor)
{
	printf("  nfd %d mask %#x alive %d\n", monitor->nfd, monitor->mask, axmon_alive(monitor));
	for (int i = 0; i < 3; i++)
		printf("  %d: %s framed %d kind %d\n", i, monitor->fd[i] < 0 ? "closed" : "open",
		    monitor->framed[i], monitor->kind[i]);
}

static inline void polled(struct axmon *monitor, int timeout)
{
	unsigned ready = 0x55;

	CALL("axmon_poll", axmon_poll(monitor, timeout, &ready));
	printf("  ready %#x\n", ready);
}
