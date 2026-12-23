/* SPDX-License-Identifier: ISC */

#include <netax25/ax25.h>

#include "programs.h"
#include "addresses.h"

#define PID_TEXT 0xf0
#define ROOM 512

static void bind_as(int fd, const char *call, int ssid)
{
	struct full_sockaddr_ax25 local = path(call, ssid, "KZ2X", 1);

	CALL("bind", bind(fd, (const struct sockaddr *)&local, sizeof local));
}

static void send_to(const char *call, int fd, const struct full_sockaddr_ax25 *to,
    socklen_t length, const char *text)
{
	CALL(call, sendto(fd, text, strlen(text), 0, (const struct sockaddr *)to, length));
}

static void heard(int fd)
{
	unsigned char data[ROOM];
	struct full_sockaddr_ax25 address;
	socklen_t length = sizeof address;
	ssize_t received = -1;

	memset(&address, 0xee, sizeof address);
	CALL("recvfrom", received = recvfrom(fd, data, sizeof data, 0,
	    (struct sockaddr *)&address, &length));
	path_of(&address, length);
	if (received > 0)
		octets("data", data, received);
}

static void read_alone(int fd)
{
	unsigned char data[ROOM];
	ssize_t received = -1;

	CALL("read", received = read(fd, data, sizeof data));
	if (received > 0)
		octets("data", data, received);
}

static void beacon(void)
{
	struct full_sockaddr_ax25 to = path("BEACON", 0, "WIDE1", 1);
	int fd;

	OPEN("socket", fd, socket(AF_AX25, SOCK_DGRAM, 0));
	send_to("sendto(unbound)", fd, &to, sizeof to, "early");
	bind_as(fd, "KZ2X", 7);
	send_to("sendto(15 octets)", fd, &to, 15, "short");
	send_to("sendto", fd, &to, sizeof to, "hello");
	CALL("close", close(fd));
}

static void raw_receiver(void)
{
	int fd;

	OPEN("socket", fd, socket(AF_AX25, SOCK_RAW, PID_TEXT));
	bind_as(fd, "KZ2X", 1);
	heard(fd);
	read_alone(fd);
	CALL("close", close(fd));
}

static void connected(void)
{
	struct full_sockaddr_ax25 peer = path("N0CALL", 0, "G4KLX", 0);
	struct full_sockaddr_ax25 named;
	socklen_t length = sizeof named;
	int fd;

	OPEN("socket", fd, socket(AF_AX25, SOCK_DGRAM, 0));
	bind_as(fd, "KZ2X", 1);
	CALL("connect", connect(fd, (const struct sockaddr *)&peer, sizeof peer));
	CALL("write", write(fd, "hello", 5));
	heard(fd);
	memset(&named, 0, sizeof named);
	CALL("getpeername", getpeername(fd, (struct sockaddr *)&named, &length));
	path_of(&named, length);
	CALL("close", close(fd));
}

static void seqpacket(void)
{
	struct full_sockaddr_ax25 peer = path("N0CALL", 0, "G4KLX", 0);
	struct full_sockaddr_ax25 other = path("G4KLX", 0, "N0CALL", 0);
	int fd;

	OPEN("socket", fd, socket(AF_AX25, SOCK_SEQPACKET, 0));
	bind_as(fd, "KZ2X", 7);
	CALL("connect", connect(fd, (const struct sockaddr *)&peer, sizeof peer));
	send_to("sendto(peer)", fd, &peer, sizeof peer, "hello\r");
	send_to("sendto(another)", fd, &other, sizeof other, "lost\r");
	CALL("close", close(fd));
}

int main(int argc, char **argv)
{
	setvbuf(stdout, NULL, _IOLBF, 0);
	if (argc == 2 && strcmp(argv[1], "beacon") == 0)
		beacon();
	else if (argc == 2 && strcmp(argv[1], "raw") == 0)
		raw_receiver();
	else if (argc == 2 && strcmp(argv[1], "connected") == 0)
		connected();
	else if (argc == 2 && strcmp(argv[1], "seqpacket") == 0)
		seqpacket();
	else
		return 2;
	return 0;
}
