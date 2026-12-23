/* SPDX-License-Identifier: ISC */

struct port_info {
	int backend;
	char call[16];
	char dev[64];
	char desc[80];
	int baud;
	int window;
	int paclen;
	int port;
	int channel;
	char upstream[24];
	char node[32];
};

int ax25_config_load_ports(void);
const char *ax25_config_ports_file(void);
char *ax25_config_get_next(char *name);
char *ax25_config_get_name(char *device);
char *ax25_config_get_addr(char *name);
char *ax25_config_get_dev(char *name);
char *ax25_config_get_conf_dev(char *name);
char *ax25_config_get_port(ax25_address *address);
int ax25_config_port_is_kernel(const char *name);
int ax25_config_kernel_ports(void);
int ax25_config_get_window(char *name);
int ax25_config_get_paclen(char *name);
int ax25_config_get_baud(char *name);
char *ax25_config_get_desc(char *name);
int ax25_port_info(const char *name, struct port_info *info);
int ax25_port_number(const char *name);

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
