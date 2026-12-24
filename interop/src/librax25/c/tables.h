/* SPDX-License-Identifier: ISC */

#include <netax25/ax25.h>
#include <netax25/nrconfig.h>
#include <netax25/procutils.h>

#define EACH(entry, list) for (; (list) != NULL; entry((list)), (list) = (list)->next)

#define TABLE(kind, entry, reader, free) \
	do { \
		errno = EDOM; \
		struct kind *list_ = reader(); \
		struct kind *at_ = list_; \
		printf("== " #reader " %s %s\n", list_ == NULL ? "NULL" : "list", \
		    strerrorname_np(errno)); \
		EACH(entry, at_); \
		free(list_); \
	} while (0)
