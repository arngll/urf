/* SPDX-License-Identifier: ISC */

#include "programs.h"
#include "reported.h"
#include "ports.h"
#include "nrports.h"

int main(int argc, char **argv)
{
	ax25_address zeros;

	if (argc != 2)
		return 2;
	ports_file = argv[1];
	collect_messages();
	write_ports("words that are no callsign, alias or length",
	    "a KZ_X KZNODE 236 the callsign\n"
	    "b KZ2X-3 KZNODE7 236 an alias of seven characters\n"
	    "c KZ2X-4 KZNODE 0 the length\n"
	    "d KZ2X-2 kznode 236 an alias in small letters\n");
	every_port();
	show(NULL);
	memset(&zeros, 0, sizeof zeros);
	printf("nr_config_get_port(zeros) = %s\n", text(nr_config_get_port(&zeros)));
	addressed("", 0x00);
	printf("nr_config_get_port(NULL) = %s\n", text(nr_config_get_port(NULL)));
	printf("nr_config_get_name(NULL) = %s\n", text(nr_config_get_name(NULL)));
	return 0;
}
