/* SPDX-License-Identifier: ISC */

#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/socket.h>
#include <netax25/ax25.h>
#include <netax25/nrconfig.h>

#include "programs.h"

static const char *text(const char *value)
{
	return value == NULL ? "(null)" : value;
}

static void ported(const char *call, int ssid)
{
	ax25_address address;

	encode(&address, call, ssid);
	printf("port(%s-%d)=%s\n", call, ssid, text(nr_config_get_port(&address)));
}

int main(void)
{
	char *port = NULL;

	printf("nr_config_load_ports=%d\n", nr_config_load_ports());
	while ((port = nr_config_get_next(port)) != NULL) {
		char *dev = nr_config_get_dev(port);

		printf("%s addr=%s\n", port, text(nr_config_get_addr(port)));
		printf("%s dev=%s\n", port, text(dev));
		printf("%s alias=%s\n", port, text(nr_config_get_alias(port)));
		printf("%s paclen=%d\n", port, nr_config_get_paclen(port));
		printf("%s desc=%s\n", port, text(nr_config_get_desc(port)));
		if (dev != NULL)
			printf("name(%s)=%s\n", dev, text(nr_config_get_name(dev)));
	}
	ported("KZ2X", 2);
	ported("KZ2X", 8);
	printf("gone addr=%s\n", text(nr_config_get_addr("gone")));
	printf("gone alias=%s\n", text(nr_config_get_alias("gone")));
	printf("gone paclen=%d\n", nr_config_get_paclen("gone"));
	return 0;
}
