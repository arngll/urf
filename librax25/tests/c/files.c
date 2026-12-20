/* SPDX-License-Identifier: ISC */

#include <fcntl.h>

#include "programs.h"

static char directory[256];

static const char *in_directory(const char *name)
{
	static char path[512];

	snprintf(path, sizeof path, "%s/%s", directory, name);
	return path;
}

static void quote(int fd)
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

static void cloexec_of(int fd)
{
	printf("  close-on-exec: %d\n", (fcntl(fd, F_GETFD) & FD_CLOEXEC) != 0);
}

static void descriptor(const char *call, int fd, int error)
{
	opened(call, fd, error);
	if (fd < 0)
		return;
	cloexec_of(fd);
	quote(fd);
	close(fd);
}

static void stream(const char *call, FILE *stream, int error)
{
	if (stream == NULL) {
		printf("%s: NULL %s\n", call, strerrorname_np(error));
		return;
	}
	printf("%s: stream %s\n", call, strerrorname_np(error));
	cloexec_of(fileno(stream));
	quote(fileno(stream));
	fclose(stream);
}

#define OPENED(call, expression) \
	do { \
		errno = EDOM; \
		int fd_ = (expression); \
		int error_ = errno; \
		descriptor(call, fd_, error_); \
	} while (0)

#define STREAM(call, expression) \
	do { \
		errno = EDOM; \
		FILE *stream_ = (expression); \
		int error_ = errno; \
		stream(call, stream_, error_); \
	} while (0)

static void write_with(const char *name, const char *mode, const char *text)
{
	FILE *opened;
	int error;

	errno = EDOM;
	opened = fopen(in_directory(name), mode);
	error = errno;
	if (opened == NULL) {
		printf("fopen(%s, \"%s\"): NULL %s\n", name, mode, strerrorname_np(error));
		return;
	}
	printf("fopen(%s, \"%s\"): stream %s\n", name, mode, strerrorname_np(error));
	cloexec_of(fileno(opened));
	fputs(text, opened);
	fclose(opened);
}

static void update(const char *name)
{
	FILE *opened = fopen(in_directory(name), "w+");

	printf("fopen(%s, \"w+\"): %s\n", name, opened == NULL ? "NULL" : "stream");
	if (opened == NULL)
		return;
	fputs("three\n", opened);
	fflush(opened);
	lseek(fileno(opened), 0, SEEK_SET);
	quote(fileno(opened));
	fclose(opened);
}

int main(int argc, char **argv)
{
	if (argc != 2)
		return 2;
	snprintf(directory, sizeof directory, "%s", argv[1]);

	STREAM("fopen(/proc/net/dev, \"r\")", fopen("/proc/net/dev", "r"));
	OPENED("open(/proc/net/dev, O_RDONLY)", open("/proc/net/dev", O_RDONLY));
	OPENED("open(/proc/net/dev, O_RDONLY | O_CLOEXEC)",
	    open("/proc/net/dev", O_RDONLY | O_CLOEXEC));
	OPENED("open64(/proc/net/dev, O_RDONLY)", open64("/proc/net/dev", O_RDONLY));
	OPENED("openat(AT_FDCWD, /proc/net/dev, O_RDONLY)",
	    openat(AT_FDCWD, "/proc/net/dev", O_RDONLY));
	STREAM("fopen64(/proc/net/dev, \"re\")", fopen64("/proc/net/dev", "re"));
	OPENED("open(/proc/net/dev, O_WRONLY)", open("/proc/net/dev", O_WRONLY));
	STREAM("fopen(/proc/net/nr_nodes, \"r\")", fopen("/proc/net/nr_nodes", "r"));
	STREAM("fopen(/proc/net/ax25, \"r\")", fopen("/proc/net/ax25", "r"));
	STREAM("fopen(ordinary, \"r\")", fopen(in_directory("ordinary"), "r"));
	STREAM("fopen(missing, \"r\")", fopen(in_directory("missing"), "r"));
	write_with("new", "w", "one\n");
	write_with("new", "a", "two\n");
	STREAM("fopen(new, \"r\")", fopen(in_directory("new"), "r"));
	write_with("new", "wx", "again\n");
	write_with("fresh", "wxe", "fresh\n");
	STREAM("fopen(fresh, \"rb\")", fopen(in_directory("fresh"), "rb"));
	update("new");
	STREAM("fopen(new, \"z\")", fopen(in_directory("new"), "z"));
	STREAM("fopen(new, \"rq\")", fopen(in_directory("new"), "rq"));
	return 0;
}
