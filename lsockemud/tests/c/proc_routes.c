/* SPDX-License-Identifier: ISC */

#include <stdio.h>
#include <stdlib.h>
#include <unistd.h>
#include <netax25/procutils.h>

static void file(const char *path)
{
	char line[512];
	FILE *stream = fopen(path, "r");

	if (stream == NULL) {
		perror(path);
		exit(1);
	}
	while (fgets(line, sizeof line, stream) != NULL)
		printf("%s: %s", path, line);
	fclose(stream);
}

static const char *text(const char *value)
{
	return value == NULL ? "(null)" : value;
}

int main(void)
{
	struct proc_ax25_route *list;

	file("/proc/net/ax25_route");
	list = read_proc_ax25_route();
	for (struct proc_ax25_route *rp = list; rp != NULL; rp = rp->next)
		printf("read_proc_ax25_route call=%s dev=%s cnt=%d t=%ld\n", rp->call, rp->dev, rp->cnt,
		    rp->t);
	free_proc_ax25_route(list);
	file("/proc/net/ax25_calls");
	printf("get_call(own)=%s\n", text(get_call(getuid())));
	printf("get_call(other)=%s\n", text(get_call(getuid() + 1)));
	return 0;
}
