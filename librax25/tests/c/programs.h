/* SPDX-License-Identifier: ISC */

#include <errno.h>
#include <stddef.h>
#include <stdio.h>
#include <string.h>
#include <sys/socket.h>
#include <sys/un.h>
#include <unistd.h>

static inline void report(const char *call, long result, int error)
{
	printf("%s: %ld %s\n", call, result, error == 0 ? "0" : strerrorname_np(error));
}

#define CALL(call, expression) \
	do { \
		errno = EDOM; \
		long result_ = (expression); \
		int error_ = errno; \
		report(call, result_, error_); \
	} while (0)

static inline void opened(const char *call, int fd, int error)
{
	if (fd < 0)
		report(call, fd, error);
	else
		printf("%s: descriptor %s\n", call, strerrorname_np(error));
}

#define OPEN(call, fd, expression) \
	do { \
		errno = EDOM; \
		fd = (expression); \
		int error_ = errno; \
		opened(call, fd, error_); \
	} while (0)

static inline void octets(const char *label, const void *buffer, size_t length)
{
	const unsigned char *octet = buffer;

	printf("  %s:", label);
	for (size_t i = 0; i < length; i++)
		printf(" %02x", octet[i]);
	printf("\n");
}

static inline int named_as_ours(int fd)
{
	struct sockaddr_un address = { .sun_family = AF_UNIX };
	int length = snprintf(address.sun_path + 1, sizeof address.sun_path - 1,
	    "rax25/ax25/seqpacket/%x", (unsigned)getpid());

	return bind(fd, (struct sockaddr *)&address,
	    offsetof(struct sockaddr_un, sun_path) + 1 + length);
}
