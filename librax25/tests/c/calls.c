/* SPDX-License-Identifier: ISC */

#include <net/if.h>
#include <netax25/ax25.h>
#include <netrom/netrom.h>
#include <poll.h>
#include <signal.h>
#include <stdlib.h>
#include <sys/wait.h>

#include "programs.h"
#include "addresses.h"

#define OPTION(fd, option, value) option_of(fd, "SOL_AX25", SOL_AX25, #option, option, value)
#define NETROM_OPTION(fd, option, value) \
	option_of(fd, "SOL_NETROM", SOL_NETROM, #option, option, value)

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

static int listening(void)
{
	int fd = bound();

	CALL("listen", listen(fd, 5));
	return fd;
}

static void line_of(char *line, ssize_t length)
{
	if (length < 0)
		return;
	line[length] = '\0';
	printf("  | %.*s\n", (int)strcspn(line, "\r"), line);
}

static void converse(int fd)
{
	char line[64];
	ssize_t length = -1;

	CALL("write", write(fd, "hello\r", 6));
	CALL("read", length = read(fd, line, sizeof line - 1));
	line_of(line, length);
}

static void reply(int fd)
{
	char line[64];
	ssize_t length = -1;

	CALL("read", length = read(fd, line, sizeof line - 1));
	line_of(line, length);
	CALL("write", write(fd, "welcome\r", 8));
}

static void ready(const char *call, int fd, short events, int timeout)
{
	struct pollfd polled = { .fd = fd, .events = events };

	CALL(call, poll(&polled, 1, timeout));
	printf("  revents:%s%s%s%s\n", polled.revents & POLLIN ? " POLLIN" : "",
	    polled.revents & POLLOUT ? " POLLOUT" : "",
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

static void option_of(int fd, const char *level_name, int level, const char *name, int option,
    int value)
{
	char call[64];
	int read_back = -1;
	socklen_t length = sizeof read_back;

	snprintf(call, sizeof call, "setsockopt(%s, %s, %d)", level_name, name, value);
	CALL(call, setsockopt(fd, level, option, &value, sizeof value));
	snprintf(call, sizeof call, "getsockopt(%s, %s)", level_name, name);
	CALL(call, getsockopt(fd, level, option, &read_back, &length));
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
	ready("poll(0)", fd, POLLOUT, 0);
	ready("poll", fd, POLLOUT, 10000);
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
	ready("poll", fd, POLLOUT, 10000);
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

static void received_from(int fd)
{
	struct full_sockaddr_ax25 address;
	socklen_t length = sizeof address;
	char line[64];
	ssize_t received = -1;

	memset(&address, 0, sizeof address);
	CALL("recvfrom", received = recvfrom(fd, line, sizeof line - 1, 0,
	    (struct sockaddr *)&address, &length));
	path_of(&address, length);
	line_of(line, received);
}

static void peer(void)
{
	int fd = bound();

	connect_n0call(fd);
	received_from(fd);
	CALL("close", close(fd));
}

static pid_t started(const char *copier, int fd)
{
	pid_t child = fork();

	if (child == 0) {
		dup2(fd, 0);
		dup2(fd, 1);
		execl(copier, copier, (char *)NULL);
		_exit(127);
	}
	return child;
}

static void waited(pid_t child)
{
	int status = -1;

	CALL("waitpid", waitpid(child, &status, 0) == child);
	printf("  exit: %d\n", WIFEXITED(status) ? WEXITSTATUS(status) : -1);
}

static void handed_off(const char *copier)
{
	int fd = bound();
	pid_t child;

	connect_n0call(fd);
	child = started(copier, fd);
	waited(child);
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

static void answered(int fd, const struct full_sockaddr_ax25 *caller, socklen_t length)
{
	if (fd < 0)
		return;
	path_of(caller, length);
	cloexec_of(fd);
	nonblocking_of(fd);
	name_of("getpeername", fd, getpeername);
}

static void answered_on(int fd)
{
	int call;
	struct full_sockaddr_ax25 caller;
	socklen_t length = sizeof caller;

	ready("poll", fd, POLLIN, 10000);
	memset(&caller, 0, sizeof caller);
	OPEN("accept", call, accept(fd, (struct sockaddr *)&caller, &length));
	answered(call, &caller, length);
	reply(call);
	CALL("close", close(call));
}

static void answer(void)
{
	int fd = listening();

	answered_on(fd);
	CALL("close", close(fd));
}

static void answer4(void)
{
	int fd = listening();
	int call;
	struct full_sockaddr_ax25 caller;
	socklen_t length = sizeof caller;

	ready("poll", fd, POLLIN, 10000);
	memset(&caller, 0, sizeof caller);
	OPEN("accept4(SOCK_NONBLOCK | SOCK_CLOEXEC)", call,
	    accept4(fd, (struct sockaddr *)&caller, &length, SOCK_NONBLOCK | SOCK_CLOEXEC));
	answered(call, &caller, length);
	ready("poll", call, POLLIN, 10000);
	reply(call);
	CALL("close", close(call));
	CALL("close", close(fd));
}

static void no_call(void)
{
	int fd = listening();

	CALL("fcntl", fcntl(fd, F_SETFL, O_NONBLOCK));
	CALL("accept", accept(fd, NULL, NULL));
	CALL("close", close(fd));
}

static void flags(void)
{
	int fd = listening();
	int call;

	ready("poll", fd, POLLIN, 10000);
	CALL("accept4(SOCK_CLOEXEC | 1)", accept4(fd, NULL, NULL, SOCK_CLOEXEC | 1));
	OPEN("accept", call, accept(fd, NULL, NULL));
	CALL("close", close(call));
	CALL("close", close(fd));
}

static void not_listening(void)
{
	int fd = ax25_socket();

	CALL("accept", accept(fd, NULL, NULL));
	bind_kz2x_7(fd);
	CALL("accept", accept(fd, NULL, NULL));
	connect_n0call(fd);
	ready("poll", fd, POLLIN, 10000);
	CALL("accept", accept(fd, NULL, NULL));
	CALL("accept4(SOCK_NONBLOCK)", accept4(fd, NULL, NULL, SOCK_NONBLOCK));
	converse(fd);
	CALL("close", close(fd));
}

static void answer_handed_off(const char *copier)
{
	int fd = listening();
	int call;
	pid_t child;

	ready("poll", fd, POLLIN, 10000);
	OPEN("accept", call, accept(fd, NULL, NULL));
	child = started(copier, call);
	CALL("close", close(call));
	waited(child);
	CALL("close", close(fd));
}

static int netrom_socket(void)
{
	int fd;

	OPEN("socket", fd, socket(AF_NETROM, SOCK_SEQPACKET, 0));
	return fd;
}

static void bind_nr0(int fd)
{
	struct sockaddr_ax25 local = { .sax25_family = AF_NETROM };

	encode(&local.sax25_call, "KZ2X", 2);
	CALL("bind", bind(fd, (const struct sockaddr *)&local, sizeof local));
}

static void connect_node(int fd)
{
	struct sockaddr_ax25 node = { .sax25_family = AF_NETROM };

	encode(&node.sax25_call, "N0CALL", 0);
	CALL("connect", connect(fd, (const struct sockaddr *)&node, sizeof node));
}

static void netrom_client(void)
{
	int fd = netrom_socket();

	NETROM_OPTION(fd, NETROM_T1, 30);
	NETROM_OPTION(fd, NETROM_T2, 3);
	NETROM_OPTION(fd, NETROM_N2, 5);
	NETROM_OPTION(fd, NETROM_T4, 60);
	NETROM_OPTION(fd, NETROM_IDLE, 10);
	NETROM_OPTION(fd, NETROM_PACLEN, 128);
	bind_nr0(fd);
	connect_node(fd);
	name_of("getsockname", fd, getsockname);
	name_of("getpeername", fd, getpeername);
	CALL("write", write(fd, "hello\r", 6));
	received_from(fd);
	CALL("close", close(fd));
}

static void netrom_server(void)
{
	int fd = netrom_socket();

	bind_nr0(fd);
	CALL("listen", listen(fd, 5));
	answered_on(fd);
	CALL("close", close(fd));
}

static void answer_forked(void)
{
	int fd = listening();
	pid_t child = fork();

	if (child == 0) {
		answered_on(fd);
		exit(0);
	}
	waited(child);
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
	else if (argc == 2 && strcmp(argv[1], "answer") == 0)
		answer();
	else if (argc == 2 && strcmp(argv[1], "answer4") == 0)
		answer4();
	else if (argc == 2 && strcmp(argv[1], "no-call") == 0)
		no_call();
	else if (argc == 2 && strcmp(argv[1], "flags") == 0)
		flags();
	else if (argc == 2 && strcmp(argv[1], "not-listening") == 0)
		not_listening();
	else if (argc == 3 && strcmp(argv[1], "answer-handed-off") == 0)
		answer_handed_off(argv[2]);
	else if (argc == 2 && strcmp(argv[1], "answer-forked") == 0)
		answer_forked();
	else if (argc == 2 && strcmp(argv[1], "netrom-client") == 0)
		netrom_client();
	else if (argc == 2 && strcmp(argv[1], "netrom-server") == 0)
		netrom_server();
	else
		return 2;
	return 0;
}
