/* SPDX-License-Identifier: ISC */

#include <net/if.h>
#include <sys/ioctl.h>

#include "programs.h"

static void index_of(const char *name)
{
	unsigned index;
	int error;

	errno = EDOM;
	index = if_nametoindex(name);
	error = errno;
	printf("if_nametoindex(%s): %#x %s\n", name, index, strerrorname_np(error));
}

static void name_of(unsigned index)
{
	char name[IF_NAMESIZE];
	char *found;
	int error;

	memset(name, 0, sizeof name);
	errno = EDOM;
	found = if_indextoname(index, name);
	error = errno;
	printf("if_indextoname(%#x): %s %s\n", index,
	    found == NULL ? "NULL" : found == name ? name : "elsewhere", strerrorname_np(error));
}

static void hardware(const char *name)
{
	int fd = socket(AF_UNIX, SOCK_DGRAM, 0);
	struct ifreq request;
	char call[48];

	memset(&request, 0, sizeof request);
	snprintf(request.ifr_name, sizeof request.ifr_name, "%s", name);
	snprintf(call, sizeof call, "ioctl(SIOCGIFHWADDR, %s)", name);
	CALL(call, ioctl(fd, SIOCGIFHWADDR, &request));
	printf("  family: %u\n", request.ifr_hwaddr.sa_family);
	octets("address", request.ifr_hwaddr.sa_data, 7);
	close(fd);
}

int main(void)
{
	index_of("lo");
	index_of("ax0");
	index_of("ax9");
	name_of(1);
	name_of(0x41580002);
	name_of(0x41580009);
	hardware("ax0");
	return 0;
}
