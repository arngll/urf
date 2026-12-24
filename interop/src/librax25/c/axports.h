/* SPDX-License-Identifier: ISC */

#include <netax25/axconfig.h>

static inline void load(void)
{
	int count;

	errno = EDOM;
	count = ax25_config_load_ports();
	loaded("ax25_config_load_ports", count, errno);
}

static inline void show(char *name)
{
	printf("%s: addr %s dev %s conf_dev %s", text(name), text(ax25_config_get_addr(name)),
	    text(ax25_config_get_dev(name)), text(ax25_config_get_conf_dev(name)));
	printf(" baud %d paclen %d window %d desc ", ax25_config_get_baud(name),
	    ax25_config_get_paclen(name), ax25_config_get_window(name));
	quoted(text(ax25_config_get_desc(name)));
	putchar('\n');
}

static inline void addressed(const char *call, unsigned char ssid)
{
	ax25_address address = shifted(call, ssid);

	printf("ax25_config_get_port(\"%s\", %02x) = %s\n", call, ssid,
	    text(ax25_config_get_port(&address)));
}
