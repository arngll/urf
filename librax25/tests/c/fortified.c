/* SPDX-License-Identifier: ISC */

#include "programs.h"

static volatile int read_only = O_RDONLY;

int main(void)
{
	int flags = read_only;

	OPENED("open(/proc/net/dev, flags)", open("/proc/net/dev", flags));
	OPENED("open64(/proc/net/dev, flags)", open64("/proc/net/dev", flags));
	OPENED("openat(AT_FDCWD, /proc/net/dev, flags)",
	    openat(AT_FDCWD, "/proc/net/dev", flags));
	OPENED("openat64(AT_FDCWD, /proc/net/dev, flags)",
	    openat64(AT_FDCWD, "/proc/net/dev", flags));
	OPENED("openat64(AT_FDCWD, /proc/net/dev, flags, 0)",
	    openat64(AT_FDCWD, "/proc/net/dev", flags, 0));
	return 0;
}
