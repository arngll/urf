/* SPDX-License-Identifier: ISC */

#include "programs.h"
#include "reported.h"
#include "ports.h"
#include "axports.h"

static void every_port(void)
{
	char *name = NULL;

	load();
	while ((name = ax25_config_get_next(name)) != NULL)
		show(name);
}

static void long_line(void)
{
	char line[400] = "vhf KZ2X-1 1200 255 2 ";
	size_t length = strlen(line);
	char *description;

	memset(line + length, 'x', 300);
	strcpy(line + length + 300, "\n");
	write_ports("a description of 300 characters", line);
	load();
	description = ax25_config_get_desc("vhf");
	printf("description: %zu characters\n", description == NULL ? 0 : strlen(description));
}

static void null_pointers(void)
{
	write_ports("null pointers", "vhf KZ2X-1 1200 255 2 VHF\n");
	load();
	printf("ax25_config_get_name(NULL)");
	if (child()) {
		printf(" = %s", text(ax25_config_get_name(NULL)));
		leave();
	}
	printf("ax25_config_get_port(NULL)");
	if (child()) {
		printf(" = %s", text(ax25_config_get_port(NULL)));
		leave();
	}
}

int main(int argc, char **argv)
{
	ax25_address zeros;

	if (argc != 2)
		return 2;
	ports_file = argv[1];
	collect_messages();
	write_ports("an SSID with a leading zero", "vhf KZ2X-07 1200 255 2 VHF\n");
	every_port();
	write_ports("words that are no callsign",
	    "a KZ_X 1200 255 2 a symbol\n"
	    "b KZ2X-16 1200 255 2 the SSID\n"
	    "c KZ2XABC 1200 255 2 the length\n"
	    "d * 1200 255 2 no callsign\n"
	    "e KZ2X-1 1200 255 2 a callsign\n");
	every_port();
	write_ports("a digipeater's mark", "vhf KZ2X-1* 1200 255 2 VHF\n");
	every_port();
	write_ports("a number too large for an int", "vhf KZ2X-1 1200 4294967297 2 VHF\n");
	every_port();
	long_line();
	memset(&zeros, 0, sizeof zeros);
	printf("ax25_config_get_port(zeros) = %s\n", text(ax25_config_get_port(&zeros)));
	null_pointers();
	return 0;
}
