/* SPDX-License-Identifier: ISC */

#include <fcntl.h>
#include <wchar.h>

#include "programs.h"

static char directory[256];

static const char *in_directory(const char *name)
{
	static char path[512];

	snprintf(path, sizeof path, "%s/%s", directory, name);
	return path;
}

static const char *access_of(int flags)
{
	switch (flags & O_ACCMODE) {
	case O_RDONLY:
		return "O_RDONLY";
	case O_WRONLY:
		return "O_WRONLY";
	default:
		return "O_RDWR";
	}
}

static void opened_with(const char *name, const char *mode)
{
	FILE *stream;
	int error;
	char line[64];

	errno = EDOM;
	stream = fopen(in_directory(name), mode);
	error = errno;
	if (stream == NULL) {
		printf("fopen(%s, \"%s\"): NULL %s\n", name, mode, strerrorname_np(error));
		return;
	}
	printf("fopen(%s, \"%s\"): stream %s\n", name, mode, strerrorname_np(error));
	printf("  access: %s\n", access_of(fcntl(fileno(stream), F_GETFL)));
	printf("  close-on-exec: %d\n", (fcntl(fileno(stream), F_GETFD) & FD_CLOEXEC) != 0);
	if (fgets(line, sizeof line, stream) != NULL)
		printf("  | %s", line);
	fclose(stream);
}

static void wide_with(const char *name, const char *mode)
{
	FILE *stream = fopen(in_directory(name), mode);

	if (stream == NULL) {
		printf("fopen(%s, \"%s\"): NULL %s\n", name, mode, strerrorname_np(errno));
		return;
	}
	printf("fopen(%s, \"%s\"): stream\n", name, mode);
	printf("  wide: %d\n", fwide(stream, 0) > 0);
	printf("  first: U+%04X\n", (unsigned)fgetwc(stream));
	fclose(stream);
}

int main(int argc, char **argv)
{
	if (argc != 2)
		return 2;
	snprintf(directory, sizeof directory, "%s", argv[1]);

	opened_with("ordinary", "rt");
	opened_with("ordinary", "rm");
	opened_with("ordinary", "r+b");
	opened_with("fresh", "wxe");
	opened_with("ordinary", "wxe");
	opened_with("ordinary", "z");
	opened_with("ordinary", "+r");
	opened_with("ordinary", "");
	wide_with("utf8", "r,ccs=UTF-8");
	return 0;
}
