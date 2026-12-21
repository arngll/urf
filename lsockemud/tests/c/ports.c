/* SPDX-License-Identifier: ISC */

#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/socket.h>
#include <netax25/ax25.h>
#include <netax25/axconfig.h>
#include <netax25/axlib.h>

#include "programs.h"

static const char *text(const char *value)
{
	return value == NULL ? "(null)" : value;
}

static void ported(const char *call, int ssid)
{
	ax25_address address;

	encode(&address, call, ssid);
	printf("port(%s-%d)=%s\n", call, ssid, text(ax25_config_get_port(&address)));
}

int main(void)
{
	char *port = NULL;

	printf("ax25_config_load_ports=%d\n", ax25_config_load_ports());
	while ((port = ax25_config_get_next(port)) != NULL) {
		char *dev = ax25_config_get_dev(port);

		printf("%s addr=%s\n", port, text(ax25_config_get_addr(port)));
		printf("%s dev=%s\n", port, text(dev));
		printf("%s window=%d\n", port, ax25_config_get_window(port));
		printf("%s paclen=%d\n", port, ax25_config_get_paclen(port));
		printf("%s baud=%d\n", port, ax25_config_get_baud(port));
		printf("%s desc=%s\n", port, text(ax25_config_get_desc(port)));
		if (dev != NULL)
			printf("name(%s)=%s\n", dev, text(ax25_config_get_name(dev)));
	}
	ported("KZ2X", 1);
	ported("KZ2X", 3);
	ported("KZ2X", 5);
	ported("KZ2X", 9);
	printf("port(*)=%s\n", text(ax25_config_get_port(&null_ax25_address)));
	printf("name(ax2)=%s\n", text(ax25_config_get_name("ax2")));
	printf("uhf addr=%s\n", text(ax25_config_get_addr("uhf")));
	printf("gone addr=%s\n", text(ax25_config_get_addr("gone")));
	printf("gone window=%d\n", ax25_config_get_window("gone"));
	return 0;
}
