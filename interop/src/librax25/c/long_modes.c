/* SPDX-License-Identifier: ISC */

#include "programs.h"

static FILE *opened_with(const char *name, const char *path, const char *mode)
{
	FILE *stream;
	int error;

	errno = EDOM;
	stream = fopen(path, mode);
	error = errno;
	printf("fopen(%s, \"%s\"): %s %s\n", name, mode, stream == NULL ? "NULL" : "stream",
	    strerrorname_np(error));
	return stream;
}

static void ordinary(const char *path, const char *mode)
{
	FILE *stream = opened_with("ordinary", path, mode);

	if (stream == NULL)
		return;
	printf("  access: %s\n",
	    (fcntl(fileno(stream), F_GETFL) & O_ACCMODE) == O_RDWR ? "O_RDWR" : "O_RDONLY");
	cloexec_of(fileno(stream));
	fclose(stream);
}

static void served(const char *mode)
{
	FILE *stream = opened_with("/proc/net/dev", "/proc/net/dev", mode);

	if (stream == NULL)
		return;
	cloexec_of(fileno(stream));
	fclose(stream);
}

int main(int argc, char **argv)
{
	if (argc != 2)
		return 2;
	ordinary(argv[1], "rbbbbbe");
	ordinary(argv[1], "rbbbbbbe");
	ordinary(argv[1], "rbbbbb+");
	ordinary(argv[1], "rbbbbbb+");
	ordinary(argv[1], "rb+e");
	ordinary(argv[1], "r,+e");
	served("rbbbbbe");
	served("rbbbbbbe");
	served("rbbbbbb+");
	served("r,+e");
	return 0;
}
