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
	OPENED("open(/proc/sys/net/netrom/link_fails_count, O_RDONLY)",
	    open("/proc/sys/net/netrom/link_fails_count", O_RDONLY));
	STREAM("fopen(/proc/sys/net/netrom/link_fails_count, \"r\")",
	    fopen("/proc/sys/net/netrom/link_fails_count", "r"));
	return 0;
}
