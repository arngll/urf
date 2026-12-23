/* SPDX-License-Identifier: ISC */

#include <netax25/nrconfig.h>

static inline void show(char *name)
{
	printf("%s: addr %s dev %s alias %s", text(name), text(nr_config_get_addr(name)),
	    text(nr_config_get_dev(name)), text(nr_config_get_alias(name)));
	printf(" paclen %d desc ", nr_config_get_paclen(name));
	quoted(text(nr_config_get_desc(name)));
	printf("%s\n", reported());
}

static inline void every_port(void)
{
	char *name = NULL;
	int count;

	errno = EDOM;
	count = nr_config_load_ports();
	loaded("nr_config_load_ports", count, errno);
	while ((name = nr_config_get_next(name)) != NULL)
		show(name);
}

static inline void addressed(const char *call, unsigned char ssid)
{
	ax25_address address = shifted(call, ssid);
	const char *port = text(nr_config_get_port(&address));

	printf("nr_config_get_port(\"%s\", %02x) = %s%s\n", call, ssid, port, reported());
}
