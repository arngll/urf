/* SPDX-License-Identifier: ISC */

#include "programs.h"
#include "reported.h"
#include "ports.h"
#include "nrports.h"

static void named(char *device)
{
	printf("nr_config_get_name(%s) = %s\n", device, text(nr_config_get_name(device)));
}

static void after(char *name)
{
	printf("nr_config_get_next(%s) = %s\n", text(name), text(nr_config_get_next(name)));
}

static void found(void)
{
	after(NULL);
	after("netrom");
	after("other");
	after("zz");
	named("nr0");
	named("netrom");
	addressed("KZ2X", 0x04);
	addressed("KZ2X", 0x10);
	addressed("KZ2X", 0x00);
	show("netrom");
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
	    "# name callsign alias paclen description\n"
	    "\n"
	    "netrom KZ2X-2 KZNODE 236 NET/ROM on 144.390 MHz\n"
	    "other KZ2X-8 OTHER 128 a second node\n");
	every_port();
	found();
	write_ports("fields missing",
	    "a\n"
	    "b KZ2X-1\n"
	    "c KZ2X-3 CNODE\n"
	    "d KZ2X-4 DNODE 236\n"
	    "e KZ2X-2 ENODE 236 x\n");
	every_port();
	write_ports("repeated names and callsigns",
	    "netrom KZ2X-2 KZNODE 236 first\n"
	    "other KZ2X-2 OTHER 236 the callsign again\n"
	    "netrom KZ2X-8 OTHER 236 the name again\n");
	every_port();
	write_ports("no ports", "# nothing\n");
	every_port();
	remove_ports("no file");
	every_port();
	show("netrom");
	return 0;
}
