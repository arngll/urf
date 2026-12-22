/* SPDX-License-Identifier: ISC */

#include <signal.h>

#include "programs.h"

static const unsigned char kz2x_2[16] = {
	0x03, 0x00, 0x96, 0xb4, 0x64, 0xb0, 0x40, 0x40,
	0x64, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
};

int main(void)
{
	int fd;

	OPEN("socket", fd, socket(AF_AX25, SOCK_SEQPACKET, 0));
	CALL("fcntl", fcntl(fd, F_SETFL, O_NONBLOCK));
	report_signals(SIGUSR2);
	fflush(stdout);
	CALL("connect", connect(fd, (const struct sockaddr *)kz2x_2, sizeof kz2x_2));
	return 0;
}
