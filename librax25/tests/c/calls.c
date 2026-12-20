/* SPDX-License-Identifier: ISC */

#include <net/if.h>
#include <netax25/ax25.h>
#include <poll.h>
#include <signal.h>
#include <sys/wait.h>

#include "programs.h"

#define OPTION(fd, option, value) option_of(fd, #option, option, value)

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

static int ax25_socket(void)
{
	int fd;

	OPEN("socket", fd, socket(AF_AX25, SOCK_SEQPACKET, 0));
	return fd;
}

static void bind_kz2x_7(int fd)
{
	struct full_sockaddr_ax25 local = path("KZ2X", 7, "KZ2X", 1);

	CALL("bind", bind(fd, (const struct sockaddr *)&local, sizeof local));
}

static void connect_n0call(int fd)
{
	struct full_sockaddr_ax25 remote = path("N0CALL", 0, "G4KLX", 0);

	CALL("connect", connect(fd, (const struct sockaddr *)&remote, sizeof remote));
}

static int bound(void)
{
	int fd = ax25_socket();

	bind_kz2x_7(fd);
	return fd;
}

static void converse(int fd)
{
	char line[64];
	ssize_t length = -1;

	CALL("write", write(fd, "hello\r", 6));
	CALL("read", length = read(fd, line, sizeof line - 1));
	if (length < 0)
		return;
	line[length] = '\0';
	printf("  | %.*s\n", (int)strcspn(line, "\r"), line);
}

static void writable(const char *call, int fd, int timeout)
{
	struct pollfd polled = { .fd = fd, .events = POLLOUT };

	CALL(call, poll(&polled, 1, timeout));
	printf("  revents:%s%s%s\n", polled.revents & POLLOUT ? " POLLOUT" : "",
	    polled.revents & POLLHUP ? " POLLHUP" : "",
	    polled.revents & POLLERR ? " POLLERR" : "");
}

static void error_of(int fd)
{
	int error = -1;
	socklen_t length = sizeof error;

	CALL("getsockopt(SOL_SOCKET, SO_ERROR)",
	    getsockopt(fd, SOL_SOCKET, SO_ERROR, &error, &length));
	printf("  error: %s\n", error == 0 ? "0" : strerrorname_np(error));
}

static void option_of(int fd, const char *name, int option, int value)
{
	char call[64];
	int read_back = -1;
	socklen_t length = sizeof read_back;

	snprintf(call, sizeof call, "setsockopt(SOL_AX25, %s, %d)", name, value);
	CALL(call, setsockopt(fd, SOL_AX25, option, &value, sizeof value));
	snprintf(call, sizeof call, "getsockopt(SOL_AX25, %s)", name);
	CALL(call, getsockopt(fd, SOL_AX25, option, &read_back, &length));
	printf("  %d\n", read_back);
}

static void device_of(int fd)
{
	char device[IFNAMSIZ] = "";
	socklen_t length = sizeof device;

	CALL("setsockopt(SOL_AX25, SO_BINDTODEVICE, ax0)",
	    setsockopt(fd, SOL_AX25, SO_BINDTODEVICE, "ax0", 4));
	CALL("getsockopt(SOL_AX25, SO_BINDTODEVICE)",
	    getsockopt(fd, SOL_AX25, SO_BINDTODEVICE, device, &length));
	printf("  %s\n", device);
}

static void path_of(const struct full_sockaddr_ax25 *address, socklen_t length)
{
	printf("  length: %u\n  ", (unsigned)length);
	callsign((const unsigned char *)address->fsa_ax25.sax25_call.ax25_call);
	for (int i = 0; i < address->fsa_ax25.sax25_ndigis && i < AX25_MAX_DIGIS; i++) {
		printf(" via ");
		callsign((const unsigned char *)address->fsa_digipeater[i].ax25_call);
	}
	printf("\n");
}

static void name_of(const char *call, int fd, int (*get)(int, struct sockaddr *, socklen_t *))
{
	struct full_sockaddr_ax25 address;
	socklen_t length = sizeof address;

	memset(&address, 0, sizeof address);
	CALL(call, get(fd, (struct sockaddr *)&address, &length));
	path_of(&address, length);
}

static void blocking(void)
{
	int fd = bound();

	connect_n0call(fd);
	converse(fd);
	CALL("close", close(fd));
}

static void nonblocking(void)
{
	int fd = bound();

	CALL("fcntl", fcntl(fd, F_SETFL, O_NONBLOCK));
	connect_n0call(fd);
	writable("poll(0)", fd, 0);
	writable("poll", fd, 10000);
	error_of(fd);
	CALL("fcntl", fcntl(fd, F_SETFL, 0));
	converse(fd);
	CALL("close", close(fd));
}

static void refused(void)
{
	int fd = bound();

	CALL("fcntl", fcntl(fd, F_SETFL, O_NONBLOCK));
	connect_n0call(fd);
	writable("poll", fd, 10000);
	error_of(fd);
	error_of(fd);
	CALL("close", close(fd));
}

static void options(void)
{
	int fd = ax25_socket();

	device_of(fd);
	OPTION(fd, AX25_WINDOW, 3);
	OPTION(fd, AX25_T1, 10);
	OPTION(fd, AX25_N2, 12);
	OPTION(fd, AX25_T3, 300);
	OPTION(fd, AX25_T2, 3);
	OPTION(fd, AX25_BACKOFF, 2);
	OPTION(fd, AX25_EXTSEQ, 1);
	OPTION(fd, AX25_PIDINCL, 1);
	OPTION(fd, AX25_IDLE, 20);
	OPTION(fd, AX25_PACLEN, 128);
	OPTION(fd, AX25_IAMDIGI, 1);
	bind_kz2x_7(fd);
	connect_n0call(fd);
	CALL("close", close(fd));
}

static void names(void)
{
	int fd = bound();

	connect_n0call(fd);
	name_of("getsockname", fd, getsockname);
	name_of("getpeername", fd, getpeername);
	CALL("close", close(fd));
}

static void peer(void)
{
	int fd = bound();
	struct full_sockaddr_ax25 address;
	socklen_t length = sizeof address;
	char line[64];
	ssize_t received = -1;

	connect_n0call(fd);
	memset(&address, 0, sizeof address);
	CALL("recvfrom", received = recvfrom(fd, line, sizeof line - 1, 0,
	    (struct sockaddr *)&address, &length));
	path_of(&address, length);
	if (received >= 0) {
		line[received] = '\0';
		printf("  | %.*s\n", (int)strcspn(line, "\r"), line);
	}
	CALL("close", close(fd));
}

static void handed_off(const char *copier)
{
	int fd = bound();
	int status = -1;
	pid_t child;

	connect_n0call(fd);
	child = fork();
	if (child == 0) {
		dup2(fd, 0);
		dup2(fd, 1);
		execl(copier, copier, (char *)NULL);
		_exit(127);
	}
	CALL("waitpid", waitpid(child, &status, 0) == child);
	printf("  exit: %d\n", WIFEXITED(status) ? WEXITSTATUS(status) : -1);
	CALL("close", close(fd));
}

static void far_end(void)
{
	int fd = bound();
	char line[64];

	signal(SIGPIPE, SIG_IGN);
	connect_n0call(fd);
	CALL("read", read(fd, line, sizeof line));
	CALL("write", write(fd, "late\r", 5));
	CALL("close", close(fd));
}

int main(int argc, char **argv)
{
	setvbuf(stdout, NULL, _IOLBF, 0);
	if (argc == 2 && strcmp(argv[1], "blocking") == 0)
		blocking();
	else if (argc == 2 && strcmp(argv[1], "nonblocking") == 0)
		nonblocking();
	else if (argc == 2 && strcmp(argv[1], "refused") == 0)
		refused();
	else if (argc == 2 && strcmp(argv[1], "options") == 0)
		options();
	else if (argc == 2 && strcmp(argv[1], "names") == 0)
		names();
	else if (argc == 2 && strcmp(argv[1], "peer") == 0)
		peer();
	else if (argc == 3 && strcmp(argv[1], "handed-off") == 0)
		handed_off(argv[2]);
	else if (argc == 2 && strcmp(argv[1], "far-end") == 0)
		far_end();
	else
		return 2;
	return 0;
}
