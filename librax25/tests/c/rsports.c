/* SPDX-License-Identifier: ISC */

#include "programs.h"
#include "reported.h"
#include "ports.h"
#include "rsports.h"

static void named(char *device)
{
	printf("rs_config_get_name(%s) = %s\n", device, text(rs_config_get_name(device)));
}

static void after(char *name)
{
	printf("rs_config_get_next(%s) = %s\n", text(name), text(rs_config_get_next(name)));
}

static void found(void)
{
	after(NULL);
	after("rose");
	after("other");
	after("zz");
	named("rose0");
	named("rose");
	addressed("3100123456", (rose_address){ { 0x31, 0x00, 0x12, 0x34, 0x56 } });
	addressed("3100999999", (rose_address){ { 0x31, 0x00, 0x99, 0x99, 0x99 } });
	addressed("3100000000", (rose_address){ { 0x31, 0x00, 0x00, 0x00, 0x00 } });
	show("rose");
	show("zz");
}

int main(int argc, char **argv)
{
	if (argc != 2)
		return 2;
	ports_file = argv[1];
	collect_messages();
	printf("== before a load\n");
	found();
	write_ports("the manual page's form",
	    "# name address description\n"
	    "\n"
	    "rose 3100123456 ROSE on 144.390 MHz\n"
	    "other 3100999999 a second address\n");
	every_port();
	found();
	write_ports("fields missing",
	    "a\n"
	    "b 3100111111\n"
	    "c 3100123456 x\n");
	every_port();
	write_ports("repeated names and addresses",
	    "rose 3100123456 first\n"
	    "other 3100123456 the address again\n"
	    "rose 3100999999 the name again\n");
	every_port();
	write_ports("no ports", "# nothing\n");
	every_port();
	remove_ports("no file");
	every_port();
	show("rose");
	return 0;
}
