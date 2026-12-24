/* SPDX-License-Identifier: ISC */
#include <errno.h>
#include <poll.h>
#include <signal.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/socket.h>
#include <time.h>
#include <unistd.h>
#include <netax25/ax25.h>
#include <netax25/axlib.h>
#include <netrom/netrom.h>
#include <netrose/rose.h>

static volatile sig_atomic_t alarms;

static void on_alarm(int sig)
{
	(void)sig;
	alarms++;
}

static double now(void)
{
	struct timespec ts;

	clock_gettime(CLOCK_MONOTONIC, &ts);
	return ts.tv_sec + ts.tv_nsec / 1e9;
}

static void report(const char *what, int result, double since)
{
	printf("%s = %d errno %d (%s) after %.1fs alarms %d\n", what, result,
	       result < 0 ? errno : 0, result < 0 ? strerror(errno) : "-",
	       now() - since, (int)alarms);
}

int main(int argc, char **argv)
{
	struct full_sockaddr_ax25 ax_local, ax_remote;
	struct sockaddr_rose rs_local, rs_remote;
	struct sockaddr *local, *remote;
	socklen_t local_len, remote_len;
	struct sigaction action;
	struct pollfd poll_fd;
	int fd, result, error;
	socklen_t error_len = sizeof(error);
	double start;

	if (argc != 3) {
		fprintf(stderr, "usage: connsig ax25|netrom|rose restart|norestart\n");
		return 2;
	}
	memset(&ax_local, 0, sizeof(ax_local));
	memset(&ax_remote, 0, sizeof(ax_remote));
	memset(&rs_local, 0, sizeof(rs_local));
	memset(&rs_remote, 0, sizeof(rs_remote));
	if (strcmp(argv[1], "ax25") == 0) {
		fd = socket(AF_AX25, SOCK_SEQPACKET, 0);
		ax_local.fsa_ax25.sax25_family = AF_AX25;
		ax_local.fsa_ax25.sax25_ndigis = 1;
		ax25_aton_entry("KZ2X-7", ax_local.fsa_ax25.sax25_call.ax25_call);
		ax25_aton_entry("KZ2X-1", ax_local.fsa_digipeater[0].ax25_call);
		ax_remote.fsa_ax25.sax25_family = AF_AX25;
		ax25_aton_entry("N0NE-1", ax_remote.fsa_ax25.sax25_call.ax25_call);
		local = (struct sockaddr *)&ax_local;
		local_len = sizeof(ax_local);
		remote = (struct sockaddr *)&ax_remote;
		remote_len = sizeof(struct sockaddr_ax25);
	} else if (strcmp(argv[1], "netrom") == 0) {
		fd = socket(AF_NETROM, SOCK_SEQPACKET, 0);
		ax_local.fsa_ax25.sax25_family = AF_NETROM;
		ax_local.fsa_ax25.sax25_ndigis = 1;
		ax25_aton_entry("KZ2X-2", ax_local.fsa_ax25.sax25_call.ax25_call);
		ax25_aton_entry("KZ2X-7", ax_local.fsa_digipeater[0].ax25_call);
		ax_remote.fsa_ax25.sax25_family = AF_NETROM;
		ax25_aton_entry("N0DE-1", ax_remote.fsa_ax25.sax25_call.ax25_call);
		local = (struct sockaddr *)&ax_local;
		local_len = sizeof(ax_local);
		remote = (struct sockaddr *)&ax_remote;
		remote_len = sizeof(struct sockaddr_ax25);
	} else {
		fd = socket(AF_ROSE, SOCK_SEQPACKET, 0);
		rs_local.srose_family = AF_ROSE;
		rose_aton("3100123456", rs_local.srose_addr.rose_addr);
		ax25_aton_entry("KZ2X-7", rs_local.srose_call.ax25_call);
		rs_remote.srose_family = AF_ROSE;
		rose_aton("3100765432", rs_remote.srose_addr.rose_addr);
		ax25_aton_entry("N0NE-1", rs_remote.srose_call.ax25_call);
		local = (struct sockaddr *)&rs_local;
		local_len = sizeof(rs_local);
		remote = (struct sockaddr *)&rs_remote;
		remote_len = sizeof(rs_remote);
	}
	if (fd < 0) {
		perror("socket");
		return 1;
	}
	if (bind(fd, local, local_len) < 0) {
		perror("bind");
		return 1;
	}
	if (strcmp(argv[2], "restart") == 0) {
		signal(SIGALRM, on_alarm);
	} else {
		memset(&action, 0, sizeof(action));
		action.sa_handler = on_alarm;
		sigaction(SIGALRM, &action, NULL);
	}
	sigaction(SIGALRM, NULL, &action);
	printf("%s %s: SA_RESTART %s\n", argv[1], argv[2],
	       (action.sa_flags & SA_RESTART) ? "set" : "clear");
	start = now();
	alarm(2);
	result = connect(fd, remote, remote_len);
	report("connect", result, start);
	result = connect(fd, remote, remote_len);
	report("connect again", result, start);
	poll_fd.fd = fd;
	poll_fd.events = POLLIN | POLLOUT;
	result = poll(&poll_fd, 1, 0);
	printf("poll = %d revents 0x%x\n", result, (unsigned)poll_fd.revents);
	result = getsockopt(fd, SOL_SOCKET, SO_ERROR, &error, &error_len);
	printf("SO_ERROR = %d (%s)\n", error, strerror(error));
	result = send(fd, "x", 1, MSG_DONTWAIT);
	report("send", result, start);
	alarm(3);
	result = connect(fd, remote, remote_len);
	report("connect third", result, start);
	close(fd);
	return 0;
}
