/* SPDX-License-Identifier: ISC */

#include "programs.h"
#include "reported.h"
#include "ports.h"
#include "axports.h"

static void inform(const char *name)
{
	struct ax25_port_info info;
	int number;
	int result;

	errno = EDOM;
	number = ax25_port_number(name);
	printf("  ax25_port_number(%s) = %d %s\n", text(name), number, strerrorname_np(errno));
	memset(&info, 0x55, sizeof info);
	result = ax25_port_info(name, &info);
	printf("  ax25_port_info(%s) = %d", text(name), result);
	if (result == 0) {
		printf(" backend %d call \"%s\" dev \"%s\" baud %d window %d paclen %d", info.backend,
		    info.call, info.dev, info.baud, info.window, info.paclen);
		printf(" port %d channel %d upstream \"%s\" node \"%s\" desc ", info.port,
		    info.channel, info.upstream, info.node);
		quoted(info.desc);
	}
	putchar('\n');
}

static void every_port(void)
{
	char *name = NULL;

	load();
	printf("ax25_config_kernel_ports = %d\n", ax25_config_kernel_ports());
	while ((name = ax25_config_get_next(name)) != NULL) {
		show(name);
		printf("  ax25_config_port_is_kernel = %d\n", ax25_config_port_is_kernel(name));
	}
}

static void named(char *device)
{
	printf("ax25_config_get_name(%s) = %s\n", device, text(ax25_config_get_name(device)));
}

static void after(char *name)
{
	printf("ax25_config_get_next(%s) = %s\n", name, text(ax25_config_get_next(name)));
}

static void before_a_load(void)
{
	printf("== before a load\n");
	printf("sizeof(struct ax25_port_info) = %zu\n", sizeof(struct ax25_port_info));
	printf("ax25_config_ports_file names the file: %d\n",
	    strcmp(ax25_config_ports_file(), ports_file) == 0);
	printf("ax25_config_get_next(NULL) = %s\n", text(ax25_config_get_next(NULL)));
	printf("ax25_config_kernel_ports = %d\n", ax25_config_kernel_ports());
	named("ax0");
	show("vhf");
	show(NULL);
	inform("vhf");
	addressed("", 0x00);
	addressed("KZ2X", 0x02);
}

static void found(void)
{
	named("ax0");
	named("AX0");
	named("ax2");
	named("vhf");
	named("hf");
	named("HF");
	named("zz");
	addressed("KZ2X", 0x02);
	addressed("KZ2X", 0xe2);
	addressed("KZ2X", 0x0a);
	addressed("KZ2X", 0x00);
	addressed("KZ2Y", 0x02);
	addressed("", 0x00);
	addressed("", 0x60);
	addressed("", 0x02);
	after("vhf");
	after("VHF");
	after("hf");
	after("wampes:hfb");
	after("zz");
	show("VHF");
	show("zz");
	show(NULL);
	inform("vhf");
	inform("HF");
	inform("zz");
	inform("");
	inform(NULL);
	printf("ax25_port_info(vhf, NULL) = %d\n", ax25_port_info("vhf", NULL));
}

static void lines(void)
{
	write_ports("white space",
	    "tabs\tKZ2X-1\t1200\t255\t2\tVHF\there\n"
	    "  leading   KZ2X-5   300   128   1   HF  port\n"
	    " # KZ2X-7 300 128 1 an indented comment\n"
	    "unended KZ2X-8 300 128 1 HF");
	every_port();
	write_ports("lines that end in CR and LF",
	    "\r\n"
	    "vhf KZ2X-1 1200 255 2 VHF\r\n"
	    "hf KZ2X-5 300 128 1 \r\n");
	every_port();
	write_ports("fields missing",
	    "a\n"
	    "b KZ2X-1\n"
	    "c KZ2X-2 1200\n"
	    "d KZ2X-4 1200 255\n"
	    "e KZ2X-5 1200 255 2\n"
	    "f KZ2X-6 1200 255 2 \n"
	    "g KZ2X-7 1200 255 2 x\n");
	every_port();
	write_ports("repeated names and callsigns",
	    "vhf KZ2X-1 1200 255 2 first\n"
	    "hf KZ2X-1 300 128 1 the callsign again\n"
	    "vhf KZ2X-2 300 128 1 the name again\n"
	    "VHF KZ2X-4 300 128 1 the name in capitals\n"
	    "uhf KZ2X 9600 255 7 no SSID\n"
	    "shf kz2x-0 9600 255 7 an SSID of zero\n");
	every_port();
	write_ports("numbers",
	    "a KZ2X-1 0 1 1 the least\n"
	    "b KZ2X-2 -1 255 2 speed\n"
	    "c KZ2X-4 1200 0 2 paclen\n"
	    "d KZ2X-5 1200 -1 2 paclen\n"
	    "e KZ2X-6 1200 x 2 paclen\n"
	    "f KZ2X-7 1200 255 0 window\n"
	    "g KZ2X-8 1200 255 -1 window\n"
	    "h KZ2X-9 1200 255 x window\n"
	    "i KZ2X-10 9600bps 256k 7th suffixes\n"
	    "j KZ2X-11 +1200 0255 2.5 signs and zeros\n"
	    "k KZ2X-12 fast 255 2 a word\n"
	    "l KZ2X-13 2147483647 100000 1000 large\n");
	every_port();
}

int main(int argc, char **argv)
{
	if (argc != 2)
		return 2;
	ports_file = argv[1];
	collect_messages();
	before_a_load();
	write_ports("the manual page's form",
	    "# name callsign speed paclen window description\n"
	    "\n"
	    "vhf KZ2X-1 1200 255 2 VHF, 144.390 MHz\n"
	    "hf kz2x-5 300 128 1 HF\n"
	    "loop KZ2X-9 0 256 7 the loop port\n"
	    "wampes:hfb KZ2X-10 9600 256 7 a port of a node\n");
	every_port();
	found();
	lines();
	write_ports("no ports", "# nothing\n");
	every_port();
	addressed("KZ2X", 0x02);
	addressed("", 0x00);
	write_ports("the port returns", "vhf KZ2X-1 1200 255 2 VHF\n");
	every_port();
	remove_ports("no file");
	every_port();
	show("vhf");
	show(NULL);
	return 0;
}
