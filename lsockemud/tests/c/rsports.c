/* SPDX-License-Identifier: ISC */

#include <stdio.h>
#include <netax25/ax25.h>
#include <netrose/rose.h>
#include <netax25/rsconfig.h>

static const char *text(const char *value)
{
	return value == NULL ? "(null)" : value;
}

static void ported(const char *label, rose_address address)
{
	printf("port(%s)=%s\n", label, text(rs_config_get_port(&address)));
}

int main(void)
{
	char *port = NULL;

	printf("rs_config_load_ports=%d\n", rs_config_load_ports());
	while ((port = rs_config_get_next(port)) != NULL) {
		char *dev = rs_config_get_dev(port);

		printf("%s addr=%s\n", port, text(rs_config_get_addr(port)));
		printf("%s dev=%s\n", port, text(dev));
		printf("%s paclen=%d\n", port, rs_config_get_paclen(port));
		printf("%s desc=%s\n", port, text(rs_config_get_desc(port)));
		if (dev != NULL)
			printf("name(%s)=%s\n", dev, text(rs_config_get_name(dev)));
	}
	ported("3100123456", (rose_address){ { 0x31, 0x00, 0x12, 0x34, 0x56 } });
	ported("3100999999", (rose_address){ { 0x31, 0x00, 0x99, 0x99, 0x99 } });
	printf("gone addr=%s\n", text(rs_config_get_addr("gone")));
	printf("gone paclen=%d\n", rs_config_get_paclen("gone"));
	return 0;
}
