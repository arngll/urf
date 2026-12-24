/* SPDX-License-Identifier: ISC */

#include <errno.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/socket.h>
#include <unistd.h>
#include <netax25/ax25.h>
#include <netax25/axconfig.h>
#include <netax25/daemon.h>

#include "programs.h"

static void outcome(const char *call, int result)
{
	if (result < 0)
		printf("%s=%s\n", call, strerrorname_np(errno));
	else
		printf("%s=%d\n", call, result);
}

int main(int argc, char **argv)
{
	struct full_sockaddr_ax25 local = { .fsa_ax25 = { .sax25_family = AF_AX25 } };
	struct full_sockaddr_ax25 name;
	socklen_t length = sizeof name;
	char partial[4096];
	int loaded;
	int started;
	int fd;

	if (argc != 2)
		return 2;
	snprintf(partial, sizeof partial, "%s.partial", argv[1]);
	loaded = ax25_config_load_ports();
	started = daemon_start(FALSE);
	if (freopen(partial, "w", stdout) == NULL)
		return 1;
	printf("ax25_config_load_ports=%d\n", loaded);
	printf("daemon_start=%d\n", started);
	fd = socket(AF_AX25, SOCK_SEQPACKET, 0);
	if (fd < 0) {
		outcome("socket", fd);
	} else {
		printf("socket=descriptor\n");
		encode(&local.fsa_ax25.sax25_call, "KZ2X", 1);
		outcome("bind", bind(fd, (const struct sockaddr *)&local, sizeof local));
		memset(&name, 0, sizeof name);
		if (getsockname(fd, (struct sockaddr *)&name, &length) < 0)
			outcome("getsockname", -1);
		else
			address_of("getsockname", &name, length);
		outcome("close", close(fd));
	}
	fclose(stdout);
	return rename(partial, argv[1]) < 0;
}
