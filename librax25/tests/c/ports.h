/* SPDX-License-Identifier: ISC */

#include "shifted.h"

static const char *ports_file;

static inline const char *text(const char *value)
{
	return value == NULL ? "(null)" : value;
}

static inline void write_ports(const char *title, const char *lines)
{
	FILE *file = fopen(ports_file, "w");

	if (file == NULL || fputs(lines, file) < 0 || fclose(file) != 0) {
		printf("write_ports: %s\n", strerrorname_np(errno));
		exit(1);
	}
	printf("== %s\n", title);
}

static inline void remove_ports(const char *title)
{
	if (unlink(ports_file) < 0)
		exit(1);
	printf("== %s\n", title);
}

static inline void loaded(const char *call, int count, int error)
{
	printf("%s = %d", call, count);
	if (count == 0)
		printf(" %s", strerrorname_np(error));
	printf("%s\n", reported());
}
