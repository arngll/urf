/* SPDX-License-Identifier: ISC */

#include <linux/sockios.h>
#include <net/if.h>
#include <netax25/ax25.h>
#include <netrom/netrom.h>
#include <netrose/rose.h>
#include <poll.h>
#include <pthread.h>
#include <signal.h>
#include <stdlib.h>
#include <time.h>
#include <sys/ioctl.h>
#include <sys/syscall.h>
#include <sys/uio.h>
#include <sys/wait.h>

#include "programs.h"
#include "addresses.h"

#define OPTION(fd, option, value) option_of(fd, "SOL_AX25", SOL_AX25, #option, option, value)
#define NETROM_OPTION(fd, option, value) \
	option_of(fd, "SOL_NETROM", SOL_NETROM, #option, option, value)
#define ROSE_OPTION(fd, option, value) option_of(fd, "SOL_ROSE", SOL_ROSE, #option, option, value)
#define REPEATED 0x80
#define LINE 64

static volatile size_t room = LINE - 1;
static volatile size_t too_long = 2 * LINE;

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

static void marked_path_of(const struct full_sockaddr_ax25 *address, socklen_t length)
{
	printf("  length: %u\n  ", (unsigned)length);
	callsign((const unsigned char *)address->fsa_ax25.sax25_call.ax25_call);
	for (int i = 0; i < address->fsa_ax25.sax25_ndigis && i < AX25_MAX_DIGIS; i++) {
		printf(" via ");
		callsign((const unsigned char *)address->fsa_digipeater[i].ax25_call);
		if (address->fsa_digipeater[i].ax25_call[6] & REPEATED)
			putchar('*');
	}
	printf("\n");
}

static void marked_name_of(const char *call, int fd,
    int (*get)(int, struct sockaddr *, socklen_t *))
{
	struct full_sockaddr_ax25 address;
	socklen_t length = sizeof address;

	memset(&address, 0, sizeof address);
	CALL(call, get(fd, (struct sockaddr *)&address, &length));
	marked_path_of(&address, length);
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

static void ended(int fd)
{
	char line[LINE];
	size_t length = room;
	ssize_t received = -1;
	struct iovec data = { line, sizeof line };
	struct msghdr message = { .msg_iov = &data, .msg_iovlen = 1 };
	struct mmsghdr messages[1] = { { .msg_hdr = message } };

	alarm(10);
	CALL("read", received = read(fd, line, length));
	line_of(line, received);
	CALL("read", read(fd, line, length));
	CALL("recv", recv(fd, line, length, 0));
	CALL("recv(MSG_PEEK)", recv(fd, line, length, MSG_PEEK));
	CALL("readv", readv(fd, &data, 1));
	CALL("recvfrom", recvfrom(fd, line, sizeof line, 0, NULL, NULL));
	CALL("recvmsg", recvmsg(fd, &message, 0));
	CALL("recvmmsg", recvmmsg(fd, messages, 1, 0, NULL));
	CALL("read", read(fd, line, length));
	CALL("close", close(fd));
}

static void ax25_ended(void)
{
	int fd = bound();

	connect_n0call(fd);
	ended(fd);
}

static void read_until_ended(int rounds)
{
	long packets = 0, zeros = 0, ended = 0;
	char line[LINE];

	for (int round = 0; round < rounds; round++) {
		int fd = socket(AF_AX25, SOCK_SEQPACKET, 0);
		struct full_sockaddr_ax25 local = path("KZ2X", 7, "KZ2X", 1);
		struct full_sockaddr_ax25 remote = path("N0CALL", 0, "G4KLX", 0);
		ssize_t received;

		if (bind(fd, (const struct sockaddr *)&local, sizeof local) < 0 ||
		    connect(fd, (const struct sockaddr *)&remote, sizeof remote) < 0) {
			printf("round %d: %s\n", round, strerrorname_np(errno));
			return;
		}
		while ((received = read(fd, line, sizeof line)) >= 0) {
			if (received == 0)
				zeros++;
			else
				packets++;
		}
		if (errno == ENOTCONN)
			ended++;
		else
			printf("round %d: read: %s\n", round, strerrorname_np(errno));
		close(fd);
	}
	printf("packets: %ld zeros: %ld ENOTCONN: %ld\n", packets, zeros, ended);
}

static void *waiting_in_read(void *socket)
{
	char line[LINE];

	CALL("read (waiting)", read(*(int *)socket, line, sizeof line));
	return NULL;
}

static void read_while_waiting(int fd)
{
	pthread_t reader;
	char line[LINE];

	pthread_create(&reader, NULL, waiting_in_read, &fd);
	pthread_join(reader, NULL);
	CALL("read", read(fd, line, sizeof line));
	error_of(fd);
	CALL("close", close(fd));
}

static void read_once_readable(int fd)
{
	char line[LINE];

	ready("poll", fd, POLLIN, 10000);
	CALL("read", read(fd, line, sizeof line));
	error_of(fd);
	error_of(fd);
	CALL("close", close(fd));
}

static int ax25_connected(void)
{
	int fd = bound();

	connect_n0call(fd);
	return fd;
}

static volatile pid_t reader;

static void *blocked_in_read(void *socket)
{
	char line[LINE];

	reader = gettid();
	return read(*(int *)socket, line, sizeof line) < 0 ? NULL : socket;
}

static int in_read(pid_t thread)
{
	char path[64], syscall_line[64] = "";
	FILE *state;

	snprintf(path, sizeof path, "/proc/self/task/%d/syscall", (int)thread);
	state = fopen(path, "r");
	if (state == NULL)
		return 0;
	if (fgets(syscall_line, sizeof syscall_line, state) == NULL)
		syscall_line[0] = '\0';
	fclose(state);
	return atol(syscall_line) == SYS_read;
}

static void cancelled_in_read(int fd)
{
	pthread_t thread;
	void *result = NULL;
	const struct timespec pause = { 0, 1000000 };

	alarm(10);
	pthread_create(&thread, NULL, blocked_in_read, &fd);
	while (reader == 0 || !in_read(reader))
		nanosleep(&pause, NULL);
	pthread_cancel(thread);
	CALL("pthread_join", pthread_join(thread, &result));
	printf("  cancelled: %d\n", result == PTHREAD_CANCELED);
}

static void cancelled_on_a_pipe(void)
{
	int ends[2];

	if (pipe(ends) < 0)
		return;
	cancelled_in_read(ends[0]);
}

static void cancelled_on_a_socket(void)
{
	int fd = ax25_connected();

	cancelled_in_read(fd);
	CALL("close", close(fd));
}

static void answer_lost(void)
{
	int fd;
	char line[LINE];

	OPEN("socket", fd, socket(AF_AX25, SOCK_SEQPACKET, 0));
	CALL("read", read(fd, line, sizeof line));
}

static void lsockemud_stopped(void)
{
	int fd = bound();
	char line[LINE];

	connect_n0call(fd);
	CALL("read", read(fd, line, sizeof line));
	CALL("close", close(fd));
}

static void empty_packet(void)
{
	int fd = bound();
	char line[LINE];

	connect_n0call(fd);
	CALL("read", read(fd, line, room));
	CALL("write", write(fd, "got\r", 4));
	CALL("close", close(fd));
}

static void read_overflow(void)
{
	char line[LINE];

	CALL("read", read(0, line, too_long));
}

static void recv_overflow(void)
{
	char line[LINE];

	CALL("recv", recv(0, line, too_long, 0));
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

static void receive_on_listener(void)
{
	int fd = listening();
	char buffer[LINE];
	struct full_sockaddr_ax25 from;
	socklen_t length = sizeof from;
	struct iovec data = { .iov_base = buffer, .iov_len = sizeof buffer };
	struct msghdr message = { .msg_iov = &data, .msg_iovlen = 1 };
	struct mmsghdr messages[2] = { { .msg_hdr = message }, { .msg_hdr = message } };

	ready("poll", fd, POLLIN, 10000);
	CALL("recv", recv(fd, buffer, sizeof buffer, 0));
	CALL("recvfrom", recvfrom(fd, buffer, sizeof buffer, 0, (struct sockaddr *)&from, &length));
	CALL("recvmsg", recvmsg(fd, &message, 0));
	CALL("recvmmsg(MSG_WAITFORONE)", recvmmsg(fd, messages, 2, MSG_WAITFORONE, NULL));
	CALL("recv(MSG_PEEK)", recv(fd, buffer, sizeof buffer, MSG_PEEK));
	answered_on(fd);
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

static void digipeater_answer(void)
{
	int fd = ax25_socket();
	int call;
	struct full_sockaddr_ax25 caller;
	socklen_t length = sizeof caller;

	OPTION(fd, AX25_IAMDIGI, 1);
	bind_kz2x_7(fd);
	CALL("listen", listen(fd, 5));
	ready("poll", fd, POLLIN, 10000);
	memset(&caller, 0, sizeof caller);
	OPEN("accept", call, accept(fd, (struct sockaddr *)&caller, &length));
	marked_path_of(&caller, length);
	marked_name_of("getsockname", call, getsockname);
	marked_name_of("getpeername", call, getpeername);
	reply(call);
	CALL("close", close(call));
	CALL("close", close(fd));
}

static void digipeated_call(void)
{
	int fd = ax25_socket();
	struct full_sockaddr_ax25 remote = path("N0CALL", 0, "KZ2X", 2);

	OPTION(fd, AX25_IAMDIGI, 1);
	bind_kz2x_7(fd);
	remote.fsa_ax25.sax25_ndigis = 3;
	encode(&remote.fsa_digipeater[1], "KZ2X", 1);
	encode(&remote.fsa_digipeater[2], "G4KLX", 0);
	remote.fsa_digipeater[0].ax25_call[6] |= REPEATED;
	remote.fsa_digipeater[1].ax25_call[6] |= REPEATED;
	CALL("connect", connect(fd, (const struct sockaddr *)&remote, sizeof remote));
	marked_name_of("getsockname", fd, getsockname);
	marked_name_of("getpeername", fd, getpeername);
	converse(fd);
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

static const rose_address rose0 = { { 0x31, 0x00, 0x12, 0x34, 0x56 } };
static const rose_address far_switch = { { 0x31, 0x00, 0x76, 0x54, 0x32 } };

static int rose_socket(void)
{
	int fd;

	OPEN("socket", fd, socket(AF_ROSE, SOCK_SEQPACKET, 0));
	return fd;
}

static void bind_rose0(int fd)
{
	struct sockaddr_rose local = { .srose_family = AF_ROSE, .srose_addr = rose0 };

	encode(&local.srose_call, "KZ2X", 7);
	CALL("bind", bind(fd, (const struct sockaddr *)&local, sizeof local));
}

static void connect_far(int fd)
{
	struct full_sockaddr_rose remote = {
		.srose_family = AF_ROSE,
		.srose_addr = far_switch,
		.srose_ndigis = 1,
	};

	encode(&remote.srose_call, "G4KLX", 0);
	encode(&remote.srose_digis[0], "N0CALL", 0);
	CALL("connect", connect(fd, (const struct sockaddr *)&remote, sizeof remote));
}

static void rose_station(const rose_address *address, const ax25_address *call,
    const ax25_address *digis, unsigned ndigis)
{
	const unsigned char *digits = (const unsigned char *)address->rose_addr;

	for (int i = 0; i < 5; i++)
		printf("%x%x", digits[i] >> 4, digits[i] & 0x0f);
	putchar(' ');
	callsign((const unsigned char *)call->ax25_call);
	for (unsigned i = 0; i < ndigis && i < ROSE_MAX_DIGIS; i++) {
		printf(" via ");
		callsign((const unsigned char *)digis[i].ax25_call);
	}
	printf("\n");
}

static void rose_path_of(const struct full_sockaddr_rose *address, socklen_t length)
{
	printf("  length: %u\n  ", (unsigned)length);
	rose_station(&address->srose_addr, &address->srose_call, address->srose_digis,
	    address->srose_ndigis);
}

static void rose_name_of(const char *call, int fd,
    int (*get)(int, struct sockaddr *, socklen_t *))
{
	struct full_sockaddr_rose address;
	socklen_t length = sizeof address;

	memset(&address, 0, sizeof address);
	CALL(call, get(fd, (struct sockaddr *)&address, &length));
	rose_path_of(&address, length);
}

static void cause_of(int fd)
{
	struct rose_cause_struct cause = { 0xff, 0xff };

	CALL("ioctl(SIOCRSGCAUSE)", ioctl(fd, SIOCRSGCAUSE, &cause));
	printf("  cause: %02x diagnostic: %02x\n", cause.cause, cause.diagnostic);
}

static void facilities_of(int fd)
{
	struct rose_facilities_struct given;

	memset(&given, 0xff, sizeof given);
	CALL("ioctl(SIOCRSGFACILITIES)", ioctl(fd, SIOCRSGFACILITIES, &given));
	printf("  source: ");
	rose_station(&given.source_addr, &given.source_call, given.source_digis,
	    given.source_ndigis);
	printf("  dest: ");
	rose_station(&given.dest_addr, &given.dest_call, given.dest_digis, given.dest_ndigis);
	printf("  rand: %08x\n", given.rand);
	printf("  fail: ");
	rose_station(&given.fail_addr, &given.fail_call, NULL, 0);
}

static void l2call_of(int fd)
{
	ax25_address node;

	memset(&node, 0, sizeof node);
	CALL("ioctl(SIOCRSGL2CALL)", ioctl(fd, SIOCRSGL2CALL, &node));
	printf("  ");
	callsign((const unsigned char *)node.ax25_call);
	printf("\n");
}

static void qualified_received(int fd)
{
	struct full_sockaddr_rose address;
	socklen_t length = sizeof address;
	char line[64];
	ssize_t received = -1;

	memset(&address, 0, sizeof address);
	CALL("recvfrom", received = recvfrom(fd, line, sizeof line - 1, 0,
	    (struct sockaddr *)&address, &length));
	rose_path_of(&address, length);
	if (received < 1)
		return;
	printf("  qualified: %d\n", line[0]);
	line_of(line + 1, received - 1);
}

static void rose_client(void)
{
	int fd = rose_socket();

	ROSE_OPTION(fd, ROSE_T1, 30);
	ROSE_OPTION(fd, ROSE_T2, 60);
	ROSE_OPTION(fd, ROSE_T3, 90);
	ROSE_OPTION(fd, ROSE_IDLE, 10);
	ROSE_OPTION(fd, ROSE_HOLDBACK, 9);
	ROSE_OPTION(fd, ROSE_DEFER, 1);
	ROSE_OPTION(fd, ROSE_QBITINCL, 1);
	ROSE_OPTION(fd, 8, 1);
	l2call_of(fd);
	bind_rose0(fd);
	connect_far(fd);
	rose_name_of("getsockname", fd, getsockname);
	rose_name_of("getpeername", fd, getpeername);
	CALL("write", write(fd, "\0hello\r", 7));
	CALL("write", write(fd, "\1pad\r", 5));
	qualified_received(fd);
	qualified_received(fd);
	cause_of(fd);
	CALL("close", close(fd));
}

static void netrom_ended(void)
{
	int fd = netrom_socket();

	bind_nr0(fd);
	connect_node(fd);
	ended(fd);
}

static void rose_ended(void)
{
	int fd = rose_socket();

	bind_rose0(fd);
	connect_far(fd);
	ended(fd);
}

static int netrom_connected(void)
{
	int fd = netrom_socket();

	bind_nr0(fd);
	connect_node(fd);
	return fd;
}

static int rose_connected(void)
{
	int fd = rose_socket();

	bind_rose0(fd);
	connect_far(fd);
	return fd;
}

static void rose_refused(void)
{
	int fd = rose_socket();

	bind_rose0(fd);
	cause_of(fd);
	connect_far(fd);
	cause_of(fd);
	facilities_of(fd);
	rose_name_of("getsockname", fd, getsockname);
	CALL("close", close(fd));
}

static void rose_digipeated(void)
{
	int fd = rose_socket();
	struct full_sockaddr_rose local = {
		.srose_family = AF_ROSE,
		.srose_addr = rose0,
		.srose_ndigis = 2,
	};

	encode(&local.srose_call, "KZ2X", 7);
	encode(&local.srose_digis[0], "W7AAA", 0);
	encode(&local.srose_digis[1], "W7BBB", 0);
	CALL("bind", bind(fd, (const struct sockaddr *)&local, sizeof local));
	connect_far(fd);
	rose_name_of("getsockname", fd, getsockname);
	rose_name_of("getpeername", fd, getpeername);
	CALL("close", close(fd));
}

static int rose_listening(int defer)
{
	int fd = rose_socket();

	bind_rose0(fd);
	ROSE_OPTION(fd, ROSE_DEFER, defer);
	CALL("listen", listen(fd, 5));
	return fd;
}

static int rose_accepted(int fd)
{
	int call;
	struct full_sockaddr_rose caller;
	socklen_t length = sizeof caller;

	ready("poll", fd, POLLIN, 10000);
	memset(&caller, 0, sizeof caller);
	OPEN("accept", call, accept(fd, (struct sockaddr *)&caller, &length));
	if (call < 0)
		return call;
	rose_path_of(&caller, length);
	rose_name_of("getsockname", call, getsockname);
	rose_name_of("getpeername", call, getpeername);
	return call;
}

static void rose_server(void)
{
	int fd = rose_listening(0);
	int call = rose_accepted(fd);

	reply(call);
	CALL("close", close(call));
	CALL("close", close(fd));
}

static void rose_deferred(void)
{
	int fd = rose_listening(1);
	int call = rose_accepted(fd);

	CALL("ioctl(SIOCRSACCEPT)", ioctl(call, SIOCRSACCEPT));
	reply(call);
	CALL("close", close(call));
	CALL("close", close(fd));
}

static void interrupted_by_signals(void)
{
	struct sigaction restarting = { .sa_handler = report_signal, .sa_flags = SA_RESTART };

	sigemptyset(&restarting.sa_mask);
	sigaction(SIGUSR1, &restarting, NULL);
	report_signals(SIGUSR2);
}

static void connect_interrupted(int fd, void (*connect_to)(int))
{
	interrupted_by_signals();
	connect_to(fd);
	connect_to(fd);
	ready("poll", fd, POLLOUT, 0);
	printf("  waiting\n");
	ready("poll", fd, POLLOUT, -1);
	connect_to(fd);
	CALL("write", write(fd, "hello\r", 6));
	CALL("close", close(fd));
}

static int bound_to_nr0(void)
{
	int fd = netrom_socket();

	bind_nr0(fd);
	return fd;
}

static int bound_to_rose0(void)
{
	int fd = rose_socket();

	bind_rose0(fd);
	return fd;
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

static int stream_socket(int family)
{
	int fd, type = -1;
	socklen_t length = sizeof type;

	OPEN("socket", fd, socket(family, SOCK_STREAM, 0));
	CALL("getsockopt(SOL_SOCKET, SO_TYPE)",
	    getsockopt(fd, SOL_SOCKET, SO_TYPE, &type, &length));
	printf("  %s\n", type == SOCK_STREAM ? "SOCK_STREAM" : "another type");
	return fd;
}

static void streamed(int fd)
{
	char line[LINE];
	ssize_t received = -1;

	CALL("write", write(fd, "hello\r", 6));
	CALL("recv(MSG_WAITALL)", received = recv(fd, line, 3, MSG_WAITALL));
	line_of(line, received);
	received = -1;
	CALL("recv(MSG_WAITALL)", received = recv(fd, line, 5, MSG_WAITALL));
	line_of(line, received);
	ready("poll", fd, POLLIN, 10000);
	CALL("read", read(fd, line, sizeof line - 1));
	CALL("close", close(fd));
}

static void stream(void)
{
	int fd = stream_socket(AF_AX25);

	device_of(fd);
	OPTION(fd, AX25_PIDINCL, 1);
	OPTION(fd, AX25_PACLEN, 128);
	bind_kz2x_7(fd);
	connect_n0call(fd);
	streamed(fd);
}

static void netrom_stream(void)
{
	int fd = stream_socket(AF_NETROM);

	bind_nr0(fd);
	connect_node(fd);
	streamed(fd);
}

static void rose_stream(void)
{
	int fd = stream_socket(AF_ROSE);

	ROSE_OPTION(fd, ROSE_QBITINCL, 1);
	bind_rose0(fd);
	connect_far(fd);
	streamed(fd);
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
	else if (argc == 2 && strcmp(argv[1], "ended") == 0)
		ax25_ended();
	else if (argc == 3 && strcmp(argv[1], "read-until-ended") == 0)
		read_until_ended(atoi(argv[2]));
	else if (argc == 2 && strcmp(argv[1], "answer-lost") == 0)
		answer_lost();
	else if (argc == 2 && strcmp(argv[1], "lsockemud-stopped") == 0)
		lsockemud_stopped();
	else if (argc == 2 && strcmp(argv[1], "cancelled-on-a-pipe") == 0)
		cancelled_on_a_pipe();
	else if (argc == 2 && strcmp(argv[1], "cancelled-on-a-socket") == 0)
		cancelled_on_a_socket();
	else if (argc == 2 && strcmp(argv[1], "waiting") == 0)
		read_while_waiting(ax25_connected());
	else if (argc == 2 && strcmp(argv[1], "readable") == 0)
		read_once_readable(ax25_connected());
	else if (argc == 2 && strcmp(argv[1], "netrom-waiting") == 0)
		read_while_waiting(netrom_connected());
	else if (argc == 2 && strcmp(argv[1], "netrom-readable") == 0)
		read_once_readable(netrom_connected());
	else if (argc == 2 && strcmp(argv[1], "rose-waiting") == 0)
		read_while_waiting(rose_connected());
	else if (argc == 2 && strcmp(argv[1], "rose-readable") == 0)
		read_once_readable(rose_connected());
	else if (argc == 2 && strcmp(argv[1], "empty-packet") == 0)
		empty_packet();
	else if (argc == 2 && strcmp(argv[1], "read-overflow") == 0)
		read_overflow();
	else if (argc == 2 && strcmp(argv[1], "recv-overflow") == 0)
		recv_overflow();
	else if (argc == 2 && strcmp(argv[1], "netrom-ended") == 0)
		netrom_ended();
	else if (argc == 2 && strcmp(argv[1], "rose-ended") == 0)
		rose_ended();
	else if (argc == 2 && strcmp(argv[1], "answer") == 0)
		answer();
	else if (argc == 2 && strcmp(argv[1], "answer4") == 0)
		answer4();
	else if (argc == 2 && strcmp(argv[1], "listener-receive") == 0)
		receive_on_listener();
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
	else if (argc == 2 && strcmp(argv[1], "digipeater-answer") == 0)
		digipeater_answer();
	else if (argc == 2 && strcmp(argv[1], "digipeated-call") == 0)
		digipeated_call();
	else if (argc == 2 && strcmp(argv[1], "netrom-client") == 0)
		netrom_client();
	else if (argc == 2 && strcmp(argv[1], "netrom-server") == 0)
		netrom_server();
	else if (argc == 2 && strcmp(argv[1], "rose-client") == 0)
		rose_client();
	else if (argc == 2 && strcmp(argv[1], "rose-refused") == 0)
		rose_refused();
	else if (argc == 2 && strcmp(argv[1], "rose-digipeated") == 0)
		rose_digipeated();
	else if (argc == 2 && strcmp(argv[1], "rose-server") == 0)
		rose_server();
	else if (argc == 2 && strcmp(argv[1], "rose-deferred") == 0)
		rose_deferred();
	else if (argc == 2 && strcmp(argv[1], "stream") == 0)
		stream();
	else if (argc == 2 && strcmp(argv[1], "netrom-stream") == 0)
		netrom_stream();
	else if (argc == 2 && strcmp(argv[1], "rose-stream") == 0)
		rose_stream();
	else if (argc == 2 && strcmp(argv[1], "interrupted") == 0)
		connect_interrupted(bound(), connect_n0call);
	else if (argc == 2 && strcmp(argv[1], "netrom-interrupted") == 0)
		connect_interrupted(bound_to_nr0(), connect_node);
	else if (argc == 2 && strcmp(argv[1], "rose-interrupted") == 0)
		connect_interrupted(bound_to_rose0(), connect_far);
	else
		return 2;
	return 0;
}
