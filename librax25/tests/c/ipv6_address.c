/* SPDX-License-Identifier: ISC */

#include <arpa/inet.h>
#include <net/if.h>
#include <netinet/in.h>
#include <linux/ipv6.h>
#include <sched.h>
#include <sys/ioctl.h>
#include <sys/mman.h>

#include "programs.h"

static struct in6_ifreq *before_unreadable_page(void)
{
	long page = sysconf(_SC_PAGESIZE);
	char *pages = mmap(NULL, 2 * page, PROT_READ | PROT_WRITE,
	    MAP_PRIVATE | MAP_ANONYMOUS, -1, 0);

	if (pages == MAP_FAILED || mprotect(pages + page, page, PROT_NONE) < 0)
		return NULL;
	return (struct in6_ifreq *)(pages + page) - 1;
}

static void show_addresses(void)
{
	FILE *addresses = fopen("/proc/self/net/if_inet6", "r");
	char address[33];
	char name[IF_NAMESIZE];
	unsigned prefix;

	if (addresses == NULL)
		return;
	while (fscanf(addresses, "%32s %*x %x %*x %*x %15s", address, &prefix, name) == 3)
		printf("  %s %s/%u\n", name, address, prefix);
	fclose(addresses);
}

int main(int argc, char **argv)
{
	struct in6_ifreq *request = before_unreadable_page();
	int in_a_namespace = argc == 2 && strcmp(argv[1], "in-a-namespace") == 0;
	int fd;

	if (request == NULL)
		return 2;
	if (in_a_namespace)
		CALL("unshare", unshare(CLONE_NEWUSER | CLONE_NEWNET));
	inet_pton(AF_INET6, "fd00::1", &request->ifr6_addr);
	request->ifr6_prefixlen = 64;
	request->ifr6_ifindex = 1;
	OPEN("socket(AF_INET6, SOCK_DGRAM, 0)", fd, socket(AF_INET6, SOCK_DGRAM, 0));
	CALL("ioctl(SIOCSIFADDR, fd00::1)", ioctl(fd, SIOCSIFADDR, request));
	if (in_a_namespace)
		show_addresses();
	return 0;
}
