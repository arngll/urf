/* SPDX-License-Identifier: ISC */

#include "programs.h"
#include "reported.h"
#include "ports.h"
#include "rsports.h"

int main(int argc, char **argv)
{
	if (argc != 2)
		return 2;
	ports_file = argv[1];
	collect_messages();
	write_ports("words that are no address",
	    "a 310012345 nine digits\n"
	    "b 31001234567 eleven digits\n"
	    "c 31001234AB letters\n"
	    "d 0000000000 zeros\n");
	every_port();
	show(NULL);
	addressed("0000000000", (rose_address){ { 0x00, 0x00, 0x00, 0x00, 0x00 } });
	printf("rs_config_get_port(NULL) = %s\n", text(rs_config_get_port(NULL)));
	printf("rs_config_get_name(NULL) = %s\n", text(rs_config_get_name(NULL)));
	return 0;
}
