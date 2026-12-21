/* SPDX-License-Identifier: ISC */

#include <netax25/ax25.h>
#include <sys/ioctl.h>

#include "programs.h"
#include "addresses.h"

static void route(int fd, unsigned long request, const char *name, const char *port, int ssid)
{
	struct ax25_routes_struct given;
	char label[64];

	memset(&given, 0, sizeof given);
	encode(&given.port_addr, port, ssid);
	encode(&given.dest_addr, "N0CALL", 0);
	given.digi_count = 1;
	encode(&given.digi_addr[0], "G4KLX", 0);
	snprintf(label, sizeof label, "ioctl(%s, %s-%d)", name, port, ssid);
	CALL(label, ioctl(fd, request, &given));
}

int main(void)
{
	int fd;

	OPEN("socket(AF_AX25, SOCK_SEQPACKET, 0)", fd, socket(AF_AX25, SOCK_SEQPACKET, 0));
	route(fd, SIOCADDRT, "SIOCADDRT", "KZ2X", 1);
	route(fd, SIOCDELRT, "SIOCDELRT", "KZ2X", 1);
	route(fd, SIOCADDRT, "SIOCADDRT", "KZ2X", 9);
	return 0;
}
