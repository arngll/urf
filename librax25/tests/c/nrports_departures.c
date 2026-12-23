/* SPDX-License-Identifier: ISC */

#include "programs.h"
#include "reported.h"
#include "ports.h"
#include "nrports.h"

static void words(void)
{
	ax25_address zeros;
	const char *port;

	write_ports("words that are no callsign, alias or length",
	    "a KZ_X KZNODE 236 the callsign\n"
	    "b KZ2X-3 KZNODE7 236 an alias of seven characters\n"
	    "c KZ2X-4 KZC 0 the length\n"
	    "d KZ2X-2 kzd 236 an alias in small letters\n");
	every_port();
	show(NULL);
	memset(&zeros, 0, sizeof zeros);
	port = text(nr_config_get_port(&zeros));
	printf("nr_config_get_port(zeros) = %s%s\n", port, reported());
	addressed("", 0x00);
}

static void null_pointers(void)
{
	write_ports("null pointers", "netrom KZ2X-2 KZNODE 236 NET/ROM\n");
	every_port();
	printf("nr_config_get_port(NULL)");
	if (child()) {
		printf(" = %s", text(nr_config_get_port(NULL)));
		leave();
	}
	printf("nr_config_get_name(NULL)");
	if (child()) {
		printf(" = %s", text(nr_config_get_name(NULL)));
		leave();
	}
}

static void later_loads(void)
{
	write_ports("a first load",
	    "netrom KZ2X-2 KZNODE 236 NET/ROM on 144.390 MHz\n"
	    "other KZ2X-8 OTHER 128 a second node\n");
	every_port();
	write_ports("a load of other ports",
	    "netrom KZ2X-3 THIRD 236 the first name again\n"
	    "fourth KZ2X-8 FOURTH 236 the second callsign again\n"
	    "fifth KZ2X-5 FIFTH 236 a new name and callsign\n");
	every_port();
	write_ports("a load of no ports", "# nothing\n");
	every_port();
	write_ports("the first ports return",
	    "netrom KZ2X-2 KZNODE 236 NET/ROM on 144.390 MHz\n"
	    "other KZ2X-8 OTHER 128 a second node\n");
	every_port();
	remove_ports("a load of no file");
	every_port();
}

int main(int argc, char **argv)
{
	if (argc != 2)
		return 2;
	ports_file = argv[1];
	collect_messages();
	in_own_process(words);
	in_own_process(null_pointers);
	in_own_process(later_loads);
	return 0;
}
