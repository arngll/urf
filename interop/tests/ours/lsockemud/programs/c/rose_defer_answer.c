/* SPDX-License-Identifier: ISC */

#include <netax25/ax25.h>
#include <netrose/rose.h>
#include <sys/ioctl.h>

#include "programs.h"
#include "addresses.h"
#include "rose_defer.h"

static int listening_with_defer(void)
{
	int fd = bound_to(far_station());
	int defer = 1;

	CALL("setsockopt(ROSE_DEFER)",
	    setsockopt(fd, SOL_ROSE, ROSE_DEFER, &defer, sizeof defer));
	CALL("listen", listen(fd, 5));
	return fd;
}

static int next_call(int fd)
{
	struct full_sockaddr_rose caller;
	const unsigned char *digits = (const unsigned char *)caller.srose_addr.rose_addr;
	socklen_t length = sizeof caller;
	int call;

	memset(&caller, 0, sizeof caller);
	OPEN("accept", call, accept(fd, (struct sockaddr *)&caller, &length));
	printf("  caller: ");
	callsign((const unsigned char *)caller.srose_call.ax25_call);
	printf(" at ");
	for (int i = 0; i < 5; i++)
		printf("%02x", digits[i]);
	printf("\n");
	return call;
}

static void accept_and_converse(int fd)
{
	int call = next_call(fd);

	CALL("ioctl(SIOCRSACCEPT)", ioctl(call, SIOCRSACCEPT));
	read_line(call);
	CALL("write", write(call, "welcome\r", 8));
	read_line(call);
	CALL("close", close(call));
}

static void clear_with_a_cause(int fd)
{
	struct rose_cause_struct cause = { .cause = ROSE_ACCESS_BARRED, .diagnostic = 0x2a };
	int call = next_call(fd);

	CALL("ioctl(SIOCRSSCAUSE)", ioctl(call, SIOCRSSCAUSE, &cause));
	CALL("write", write(call, "never\r", 6));
	receive_without_waiting(call);
	CALL("close", close(call));
}

int main(void)
{
	int fd;

	setvbuf(stdout, NULL, _IOLBF, 0);
	alarm(60);
	fd = listening_with_defer();
	accept_and_converse(fd);
	clear_with_a_cause(fd);
	CALL("close", close(fd));
	return 0;
}
