/* SPDX-License-Identifier: ISC */

#include <net/if.h>
#include <sys/ioctl.h>

#include "programs.h"

int main(void)
{
	int fd = socket(AF_INET, SOCK_DGRAM, 0);
	struct ifreq request = { .ifr_name = "ax0" };

	report_signals(SIGUSR2);
	CALL("ioctl(SIOCGIFHWADDR, ax0)", ioctl(fd, SIOCGIFHWADDR, &request));
	printf("  family: %u\n", request.ifr_hwaddr.sa_family);
	octets("address", request.ifr_hwaddr.sa_data, 7);
	close(fd);
	return 0;
}
