/* SPDX-License-Identifier: ISC */

#include <netax25/ax25.h>
#include <netrose/rose.h>
#include <sys/ioctl.h>

#include "programs.h"
#include "addresses.h"
#include "rose_defer.h"

static int call_far_station(void)
{
	struct sockaddr_rose remote = far_station();
	int fd = bound_to(near_station());

	CALL("connect", connect(fd, (const struct sockaddr *)&remote, sizeof remote));
	return fd;
}

static void converse(void)
{
	int fd = call_far_station();

	CALL("write", write(fd, "hello\r", 6));
	read_line(fd);
	CALL("close", close(fd));
}

static void read_the_cause(void)
{
	struct rose_cause_struct cause = { 0xff, 0xff };
	int fd = call_far_station();

	CALL("ioctl(SIOCRSGCAUSE)", ioctl(fd, SIOCRSGCAUSE, &cause));
	printf("  cause: %02x diagnostic: %02x\n", cause.cause, cause.diagnostic);
	receive_without_waiting(fd);
	CALL("close", close(fd));
}

int main(void)
{
	setvbuf(stdout, NULL, _IOLBF, 0);
	alarm(60);
	converse();
	read_the_cause();
	return 0;
}
