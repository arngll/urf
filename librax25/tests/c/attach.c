/* SPDX-License-Identifier: ISC */

#include <net/if.h>
#include <net/if_arp.h>
#include <netinet/in.h>
#include <sys/ioctl.h>

#include "programs.h"

static void hardware(int fd, const char *name, unsigned short family, const char *address,
    size_t length)
{
	struct ifreq request;
	char call[48];

	memset(&request, 0, sizeof request);
	snprintf(request.ifr_name, sizeof request.ifr_name, "%s", name);
	request.ifr_hwaddr.sa_family = family;
	memcpy(request.ifr_hwaddr.sa_data, address, length);
	snprintf(call, sizeof call, "ioctl(SIOCSIFHWADDR, %s)", name);
	CALL(call, ioctl(fd, SIOCSIFHWADDR, &request));
}

static void mtu(int fd, const char *name, int value)
{
	struct ifreq request;
	char call[48];

	memset(&request, 0, sizeof request);
	snprintf(request.ifr_name, sizeof request.ifr_name, "%s", name);
	request.ifr_mtu = value;
	snprintf(call, sizeof call, "ioctl(SIOCSIFMTU, %s)", name);
	CALL(call, ioctl(fd, SIOCSIFMTU, &request));
}

static void flags(int fd, const char *name, short value)
{
	struct ifreq request;
	char call[48];

	memset(&request, 0, sizeof request);
	snprintf(request.ifr_name, sizeof request.ifr_name, "%s", name);
	request.ifr_flags = value;
	snprintf(call, sizeof call, "ioctl(SIOCSIFFLAGS, %s)", name);
	CALL(call, ioctl(fd, SIOCSIFFLAGS, &request));
}

static void address(int fd, const char *name)
{
	struct ifreq request;
	struct sockaddr_in *given = (struct sockaddr_in *)&request.ifr_addr;
	char call[48];

	memset(&request, 0, sizeof request);
	snprintf(request.ifr_name, sizeof request.ifr_name, "%s", name);
	given->sin_family = AF_INET;
	given->sin_addr.s_addr = htonl(0x2c000001);
	snprintf(call, sizeof call, "ioctl(SIOCSIFADDR, %s)", name);
	CALL(call, ioctl(fd, SIOCSIFADDR, &request));
}

int main(void)
{
	int fd;

	OPEN("socket(AF_INET, SOCK_DGRAM, 0)", fd, socket(AF_INET, SOCK_DGRAM, 0));
	hardware(fd, "rose0", ARPHRD_ROSE, "\x31\x00\x12\x34\x56", 5);
	mtu(fd, "rose0", 251);
	flags(fd, "rose0", IFF_UP | IFF_RUNNING | IFF_NOARP);
	address(fd, "rose0");
	address(fd, "lo");
	flags(fd, "lo", IFF_UP | IFF_LOOPBACK | IFF_RUNNING);
	mtu(fd, "ax9", 256);
	return 0;
}
