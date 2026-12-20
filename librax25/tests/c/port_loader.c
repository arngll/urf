/* SPDX-License-Identifier: ISC */

#include <net/if.h>
#include <net/if_arp.h>
#include <sys/ioctl.h>

#include "programs.h"

static void callsign(const unsigned char *address)
{
	int ssid = (address[6] >> 1) & 0x0f;

	for (int i = 0; i < 6 && address[i] != (' ' << 1); i++)
		putchar(address[i] >> 1);
	if (ssid != 0)
		printf("-%d", ssid);
}

static void port(int fd, const char *name)
{
	struct ifreq request;
	unsigned char address[7];

	memset(&request, 0, sizeof request);
	snprintf(request.ifr_name, sizeof request.ifr_name, "%s", name);
	if (ioctl(fd, SIOCGIFHWADDR, &request) < 0)
		return;
	if (request.ifr_hwaddr.sa_family != ARPHRD_AX25)
		return;
	memcpy(address, request.ifr_hwaddr.sa_data, sizeof address);
	if (ioctl(fd, SIOCGIFFLAGS, &request) < 0)
		return;
	printf("%s ", name);
	callsign(address);
	printf(" %s\n", (request.ifr_flags & IFF_UP) ? "up" : "down");
}

int main(void)
{
	FILE *dev = fopen("/proc/net/dev", "r");
	int fd = socket(PF_FILE, SOCK_DGRAM, 0);
	char line[512];

	if (dev == NULL || fd < 0) {
		printf("setup: %s\n", strerrorname_np(errno));
		return 1;
	}
	while (fgets(line, sizeof line, dev) != NULL) {
		char *colon = strchr(line, ':');

		if (colon == NULL)
			continue;
		*colon = '\0';
		port(fd, line + strspn(line, " "));
	}
	fclose(dev);
	return 0;
}
