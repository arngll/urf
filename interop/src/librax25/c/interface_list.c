/* SPDX-License-Identifier: ISC */

#include <arpa/inet.h>
#include <net/if.h>
#include <netinet/in.h>
#include <sys/ioctl.h>
#include <sys/syscall.h>

#include "programs.h"

#define ENTRIES 64
#define UNTOUCHED 0xaa

static struct ifreq listed[ENTRIES];

static int entries(int octets)
{
	return octets / (int)sizeof(struct ifreq);
}

static int kernels(int fd)
{
	struct ifconf list = { .ifc_len = 0, .ifc_buf = NULL };

	if (syscall(SYS_ioctl, fd, SIOCGIFCONF, &list) < 0)
		_exit(1);
	return entries(list.ifc_len);
}

static void length_needed(int fd, int kernel)
{
	struct ifconf list = { .ifc_len = 0, .ifc_buf = NULL };

	CALL("ioctl(SIOCGIFCONF, NULL)", ioctl(fd, SIOCGIFCONF, &list));
	printf("  after the kernel's: %d\n", entries(list.ifc_len) - kernel);
}

static void entry(const struct ifreq *interface)
{
	const struct sockaddr_in *address = (const struct sockaddr_in *)&interface->ifr_addr;
	char dotted[INET_ADDRSTRLEN];

	inet_ntop(AF_INET, &address->sin_addr, dotted, sizeof dotted);
	printf("  %s family: %u address: %s\n", interface->ifr_name,
	    (unsigned)address->sin_family, dotted);
}

static void list_with_room_for(int fd, int kernel, int more, int octets)
{
	struct ifconf list = {
		.ifc_len = (kernel + more) * (int)sizeof listed[0] + octets,
		.ifc_req = listed,
	};
	const unsigned char *after;

	memset(listed, UNTOUCHED, sizeof listed);
	CALL("ioctl(SIOCGIFCONF)", ioctl(fd, SIOCGIFCONF, &list));
	printf("  after the kernel's: %d and %d octets\n", entries(list.ifc_len) - kernel,
	    list.ifc_len % (int)sizeof listed[0]);
	printf("  first: %s\n", listed[0].ifr_name);
	for (int i = kernel; i < entries(list.ifc_len); i++)
		entry(&listed[i]);
	after = (const unsigned char *)listed + list.ifc_len;
	printf("  past the end: %02x\n", *after);
}

int main(int argc, char **argv)
{
	int fd = socket(AF_INET, SOCK_DGRAM, 0);
	int kernel = kernels(fd);

	if (argc == 2 && strcmp(argv[1], "signaled") == 0) {
		report_signals(SIGUSR2);
		list_with_room_for(fd, kernel, 1, 0);
		return 0;
	}
	length_needed(fd, kernel);
	list_with_room_for(fd, kernel, 3, 0);
	list_with_room_for(fd, kernel, 1, 39);
	list_with_room_for(fd, kernel, 0, 0);
	CALL("ioctl(SIOCGIFCONF, no argument)", ioctl(fd, SIOCGIFCONF, NULL));
	return 0;
}
