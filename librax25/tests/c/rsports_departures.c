/* SPDX-License-Identifier: ISC */

#include "programs.h"
#include "reported.h"
#include "ports.h"
#include "rsports.h"

static void words(void)
{
	write_ports("words that are no address",
	    "a 310012345 nine digits\n"
	    "b 31001234567 eleven digits\n"
	    "c 31001234AB letters\n"
	    "d 0000000000 zeros\n");
	every_port();
	show(NULL);
	addressed("0000000000", (rose_address){ { 0x00, 0x00, 0x00, 0x00, 0x00 } });
}

static void null_pointers(void)
{
	write_ports("null pointers", "rose 3100123456 ROSE\n");
	every_port();
	printf("rs_config_get_port(NULL)");
	if (child()) {
		printf(" = %s", text(rs_config_get_port(NULL)));
		leave();
	}
	printf("rs_config_get_name(NULL)");
	if (child()) {
		printf(" = %s", text(rs_config_get_name(NULL)));
		leave();
	}
}

static void later_loads(void)
{
	write_ports("a first load",
	    "rose 3100123456 ROSE on 144.390 MHz\n"
	    "other 3100999999 a second address\n");
	every_port();
	write_ports("a load of other ports",
	    "rose 3100333333 the first name again\n"
	    "fourth 3100999999 the second address again\n"
	    "fifth 3100555555 a new name and address\n");
	every_port();
	write_ports("a load of no ports", "# nothing\n");
	every_port();
	write_ports("the first ports return",
	    "rose 3100123456 ROSE on 144.390 MHz\n"
	    "other 3100999999 a second address\n");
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
