/* SPDX-License-Identifier: ISC */

#include <stdio.h>
#include <netax25/ax25.h>
#include <netax25/axconfig.h>

int main(void)
{
	char *port = NULL;

	printf("ax25_config_load_ports: %d\n", ax25_config_load_ports());
	while ((port = ax25_config_get_next(port)) != NULL)
		printf("%s %s %s\n", port, ax25_config_get_addr(port), ax25_config_get_dev(port));
	return 0;
}
