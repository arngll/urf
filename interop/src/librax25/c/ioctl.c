/* SPDX-License-Identifier: ISC */

#include <net/if.h>
#include <sys/ioctl.h>
#include <sys/socket.h>

#include "programs.h"

#define SIOCAX25GETINFO (SIOCPROTOPRIVATE + 13)

struct ax25_info {
	unsigned int n2, n2count, t1, t1timer, t2, t2timer, t3, t3timer;
	unsigned int idle, idletimer, state, rcv_q, snd_q, vs, vr, va, vs_max;
	unsigned int paclen, window;
};

static void hardware(int fd, const char *name)
{
	struct ifreq request;
	char call[48];

	memset(&request, 0, sizeof request);
	snprintf(request.ifr_name, sizeof request.ifr_name, "%s", name);
	snprintf(call, sizeof call, "ioctl(SIOCGIFHWADDR, %s)", name);
	CALL(call, ioctl(fd, SIOCGIFHWADDR, &request));
	printf("  family: %u\n", request.ifr_hwaddr.sa_family);
	octets("address", request.ifr_hwaddr.sa_data, 7);
}

static void flags(int fd, const char *name)
{
	struct ifreq request;
	char call[48];

	memset(&request, 0, sizeof request);
	snprintf(request.ifr_name, sizeof request.ifr_name, "%s", name);
	snprintf(call, sizeof call, "ioctl(SIOCGIFFLAGS, %s)", name);
	CALL(call, ioctl(fd, SIOCGIFFLAGS, &request));
	printf("  flags: %#x\n", (unsigned)(unsigned short)request.ifr_flags);
}

int main(void)
{
	int fd;
	int inet;
	struct ax25_info info;
	struct winsize size;

	OPEN("socket(AF_AX25, SOCK_SEQPACKET, 0)", fd, socket(AF_AX25, SOCK_SEQPACKET, 0));
	memset(&info, 0, sizeof info);
	CALL("ioctl(SIOCAX25GETINFO)", ioctl(fd, SIOCAX25GETINFO, &info));
	printf("  n2 %u %u t1 %u %u t2 %u %u t3 %u %u idle %u %u state %u queues %u %u\n",
	    info.n2, info.n2count, info.t1, info.t1timer, info.t2, info.t2timer, info.t3,
	    info.t3timer, info.idle, info.idletimer, info.state, info.rcv_q, info.snd_q);
	printf("  vs %u vr %u va %u vs_max %u paclen %u window %u\n", info.vs, info.vr,
	    info.va, info.vs_max, info.paclen, info.window);
	CALL("ioctl(TIOCGWINSZ)", ioctl(fd, TIOCGWINSZ, &size));
	flags(fd, "ax0");
	OPEN("socket(AF_INET, SOCK_DGRAM, 0)", inet, socket(AF_INET, SOCK_DGRAM, 0));
	hardware(inet, "lo");
	hardware(inet, "ax0");
	hardware(inet, "ax9");
	return 0;
}
