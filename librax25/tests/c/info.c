/* SPDX-License-Identifier: ISC */

#include <sys/ioctl.h>

#ifdef KERNEL_HEADER
#include <linux/ax25.h>
#else
#include <netax25/ax25.h>
#endif

#include "programs.h"

static void encode(ax25_address *address, const char *call, int ssid)
{
	size_t length = strlen(call);

	for (size_t i = 0; i < 6; i++)
		address->ax25_call[i] = (i < length ? call[i] : ' ') << 1;
	address->ax25_call[6] = ssid << 1;
}

static struct full_sockaddr_ax25 path(const char *call, int ssid, const char *via, int via_ssid)
{
	struct full_sockaddr_ax25 address = {
		.fsa_ax25 = { .sax25_family = AF_AX25, .sax25_ndigis = 1 },
	};

	encode(&address.fsa_ax25.sax25_call, call, ssid);
	encode(&address.fsa_digipeater[0], via, via_ssid);
	return address;
}

static void info(int fd)
{
	struct ax25_info_struct info;

	memset(&info, 0xee, sizeof info);
	CALL("ioctl(SIOCAX25GETINFO)", ioctl(fd, SIOCAX25GETINFO, &info));
	printf("  n2 %u n2count %u\n", info.n2, info.n2count);
	printf("  t1 %u t1timer %u\n", info.t1, info.t1timer);
	printf("  t2 %u t2timer %u\n", info.t2, info.t2timer);
	printf("  t3 %u t3timer %u\n", info.t3, info.t3timer);
	printf("  idle %u idletimer %u\n", info.idle, info.idletimer);
	printf("  state %u\n", info.state);
	printf("  rcv_q %u snd_q %u\n", info.rcv_q, info.snd_q);
#ifdef KERNEL_HEADER
	printf("  vs %u vr %u va %u vs_max %u\n", info.vs, info.vr, info.va, info.vs_max);
	printf("  paclen %u\n", info.paclen);
	printf("  window %u\n", info.window);
#endif
}

int main(void)
{
	struct full_sockaddr_ax25 local = path("KZ2X", 7, "KZ2X", 1);
	struct full_sockaddr_ax25 remote = path("N0CALL", 0, "G4KLX", 0);
	int fd;

	setvbuf(stdout, NULL, _IOLBF, 0);
	OPEN("socket", fd, socket(AF_AX25, SOCK_SEQPACKET, 0));
	CALL("bind", bind(fd, (const struct sockaddr *)&local, sizeof local));
	info(fd);
	CALL("connect", connect(fd, (const struct sockaddr *)&remote, sizeof remote));
	info(fd);
	CALL("close", close(fd));
	return 0;
}
