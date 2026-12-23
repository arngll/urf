/* SPDX-License-Identifier: ISC */

int rs_config_load_ports(void);
char *rs_config_get_next(char *name);
char *rs_config_get_name(char *device);
char *rs_config_get_addr(char *name);
char *rs_config_get_dev(char *name);
char *rs_config_get_port(rose_address *address);
int rs_config_get_paclen(char *name);
char *rs_config_get_desc(char *name);

static inline void show(char *name)
{
	printf("%s: addr %s dev %s", text(name), text(rs_config_get_addr(name)),
	    text(rs_config_get_dev(name)));
	printf(" paclen %d desc ", rs_config_get_paclen(name));
	quoted(text(rs_config_get_desc(name)));
	printf("%s\n", reported());
}

static inline void every_port(void)
{
	char *name = NULL;
	int count;

	errno = EDOM;
	count = rs_config_load_ports();
	loaded("rs_config_load_ports", count, errno);
	while ((name = rs_config_get_next(name)) != NULL)
		show(name);
}

static inline void addressed(const char *digits, rose_address address)
{
	const char *port = text(rs_config_get_port(&address));

	printf("rs_config_get_port(%s) = %s%s\n", digits, port, reported());
}
