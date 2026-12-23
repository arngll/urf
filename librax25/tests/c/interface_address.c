/* SPDX-License-Identifier: ISC */

#include <net/if.h>
#include <sys/ioctl.h>

#include "programs.h"

#define REFUSED(fd, request) CALL("  ioctl(" #request ")", ioctl(fd, request, &interface))

static void requests(const char *call, int family)
{
	struct ifreq interface;
	int fd;

	memset(&interface, 0, sizeof interface);
	snprintf(interface.ifr_name, sizeof interface.ifr_name, "lo");
	OPEN(call, fd, socket(family, SOCK_SEQPACKET, 0));
	REFUSED(fd, SIOCGIFADDR);
	REFUSED(fd, SIOCSIFADDR);
	REFUSED(fd, SIOCGIFDSTADDR);
	REFUSED(fd, SIOCSIFDSTADDR);
	REFUSED(fd, SIOCGIFBRDADDR);
	REFUSED(fd, SIOCSIFBRDADDR);
	REFUSED(fd, SIOCGIFNETMASK);
	REFUSED(fd, SIOCSIFNETMASK);
	REFUSED(fd, SIOCGIFMETRIC);
	REFUSED(fd, SIOCSIFMETRIC);
}

int main(void)
{
	requests("socket(AF_AX25, SOCK_SEQPACKET, 0)", AF_AX25);
	requests("socket(AF_NETROM, SOCK_SEQPACKET, 0)", AF_NETROM);
	requests("socket(AF_ROSE, SOCK_SEQPACKET, 0)", AF_ROSE);
	return 0;
}
