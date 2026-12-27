/* SPDX-License-Identifier: ISC */

#include <errno.h>
#include <fcntl.h>
#include <signal.h>
#include <stddef.h>
#include <stdio.h>
#include <string.h>
#include <sys/socket.h>
#include <sys/un.h>
#include <unistd.h>

#define DESCRIPTORS_COUNTED 64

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

static inline void callsign(const unsigned char *address)
{
	int ssid = (address[6] >> 1) & 0x0f;

	for (int i = 0; i < 6 && address[i] != (' ' << 1); i++)
		putchar(address[i] >> 1);
	if (ssid != 0)
		printf("-%d", ssid);
}

static inline void quote(int fd)
{
	char text[1024];
	ssize_t length = read(fd, text, sizeof text - 1);
	char *line = text;

	if (length < 0) {
		printf("  read: %s\n", strerrorname_np(errno));
		return;
	}
	text[length] = '\0';
	while (*line != '\0') {
		char *end = strchr(line, '\n');

		if (end == NULL) {
			printf("  | %s\n", line);
			break;
		}
		printf("  | %.*s\n", (int)(end - line), line);
		line = end + 1;
	}
}

static inline void cloexec_of(int fd)
{
	printf("  close-on-exec: %d\n", (fcntl(fd, F_GETFD) & FD_CLOEXEC) != 0);
}

static inline void nonblocking_of(int fd)
{
	printf("  non-blocking: %d\n", (fcntl(fd, F_GETFL) & O_NONBLOCK) != 0);
}

static inline int descriptors_open(void)
{
	int count = 0;

	for (int fd = 0; fd < DESCRIPTORS_COUNTED; fd++)
		if (fcntl(fd, F_GETFD) >= 0)
			count++;
	return count;
}

static inline void descriptor(const char *call, int fd, int error)
{
	opened(call, fd, error);
	if (fd < 0)
		return;
	cloexec_of(fd);
	quote(fd);
	close(fd);
}

#define OPENED(call, expression) \
	do { \
		errno = EDOM; \
		int fd_ = (expression); \
		int error_ = errno; \
		descriptor(call, fd_, error_); \
	} while (0)

static inline void report_signal(int signal)
{
	static const char line[] = "  signaled\n";
	int saved_errno = errno;

	(void)signal;
	if (write(STDOUT_FILENO, line, sizeof line - 1) < 0)
		_exit(1);
	errno = saved_errno;
}

static inline void report_signals(int signal)
{
	struct sigaction action = { .sa_handler = report_signal };

	sigemptyset(&action.sa_mask);
	sigaction(signal, &action, NULL);
}

static inline int named_as_ours(int fd)
{
	struct sockaddr_un address = { .sun_family = AF_UNIX };
	int length = snprintf(address.sun_path + 1, sizeof address.sun_path - 1,
	    "rax25/ax25/seqpacket/%x", (unsigned)getpid());

	return bind(fd, (struct sockaddr *)&address,
	    offsetof(struct sockaddr_un, sun_path) + 1 + length);
}
