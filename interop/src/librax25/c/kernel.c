/* SPDX-License-Identifier: ISC */

#include <arpa/inet.h>
#include <netinet/in.h>

#include "programs.h"

static void inet(void)
{
	int fd;
	int on = 1;
	int type = 0;
	socklen_t length;
	struct sockaddr_in local = { .sin_family = AF_INET };
	struct sockaddr_in remote = { .sin_family = AF_INET, .sin_port = htons(9) };
	struct sockaddr_in name;
	char text[INET_ADDRSTRLEN];

	local.sin_addr.s_addr = htonl(INADDR_LOOPBACK);
	remote.sin_addr.s_addr = htonl(INADDR_LOOPBACK);
	OPEN("socket(AF_INET, SOCK_DGRAM, 0)", fd, socket(AF_INET, SOCK_DGRAM, 0));
	CALL("bind", bind(fd, (struct sockaddr *)&local, sizeof local));
	length = sizeof name;
	CALL("getsockname", getsockname(fd, (struct sockaddr *)&name, &length));
	printf("  %u %s\n", (unsigned)length,
	    inet_ntop(AF_INET, &name.sin_addr, text, sizeof text));
	CALL("connect", connect(fd, (struct sockaddr *)&remote, sizeof remote));
	length = sizeof name;
	CALL("getpeername", getpeername(fd, (struct sockaddr *)&name, &length));
	printf("  %u %s %u\n", (unsigned)length,
	    inet_ntop(AF_INET, &name.sin_addr, text, sizeof text), ntohs(name.sin_port));
	CALL("listen", listen(fd, 5));
	CALL("setsockopt(SOL_SOCKET, SO_REUSEADDR)",
	    setsockopt(fd, SOL_SOCKET, SO_REUSEADDR, &on, sizeof on));
	length = sizeof type;
	CALL("getsockopt(SOL_SOCKET, SO_TYPE)",
	    getsockopt(fd, SOL_SOCKET, SO_TYPE, &type, &length));
	printf("  %u %d\n", (unsigned)length, type);
	CALL("shutdown", shutdown(fd, SHUT_RDWR));
}

static void unix_domain(void)
{
	int fd;
	int client;
	int accepted;
	int listening = 0;
	int window = 4;
	socklen_t length;
	socklen_t address_length;
	struct sockaddr_un address = { .sun_family = AF_UNIX };
	struct sockaddr_un nowhere = { .sun_family = AF_UNIX, .sun_path = "/nonexistent/socket" };
	struct sockaddr_un name;

	snprintf(address.sun_path + 1, sizeof address.sun_path - 1, "rax25-kernel/%u",
	    (unsigned)getpid());
	address_length = offsetof(struct sockaddr_un, sun_path) + 1 + strlen(address.sun_path + 1);
	OPEN("socket(AF_UNIX, SOCK_SEQPACKET, 0)", fd, socket(AF_UNIX, SOCK_SEQPACKET, 0));
	CALL("connect", connect(fd, (struct sockaddr *)&nowhere, sizeof nowhere));
	length = sizeof name;
	CALL("getpeername", getpeername(fd, (struct sockaddr *)&name, &length));
	CALL("bind", bind(fd, (struct sockaddr *)&address, address_length));
	length = sizeof name;
	CALL("getsockname", getsockname(fd, (struct sockaddr *)&name, &length));
	printf("  %d\n", name.sun_family);
	CALL("listen", listen(fd, 5));
	length = sizeof listening;
	CALL("getsockopt(SOL_SOCKET, SO_ACCEPTCONN)",
	    getsockopt(fd, SOL_SOCKET, SO_ACCEPTCONN, &listening, &length));
	printf("  %u %d\n", (unsigned)length, listening);
	OPEN("socket(AF_UNIX, SOCK_SEQPACKET, 0)", client, socket(AF_UNIX, SOCK_SEQPACKET, 0));
	CALL("connect", connect(client, (struct sockaddr *)&address, address_length));
	length = sizeof name;
	OPEN("accept4(SOCK_CLOEXEC)", accepted,
	    accept4(fd, (struct sockaddr *)&name, &length, SOCK_CLOEXEC));
	printf("  %u %d\n", (unsigned)length, name.sun_family);
	cloexec_of(accepted);
	CALL("setsockopt(SOL_AX25, AX25_WINDOW)",
	    setsockopt(fd, 257, 1, &window, sizeof window));
	CALL("shutdown", shutdown(fd, SHUT_RDWR));
}

static void received_from(int fd)
{
	char data[8] = "";
	struct sockaddr_in from = { 0 };
	socklen_t length = sizeof from;
	char text[INET_ADDRSTRLEN];
	ssize_t received = -1;

	CALL("recvfrom", received = recvfrom(fd, data, sizeof data, 0, (struct sockaddr *)&from,
	    &length));
	printf("  %u %s %.*s\n", (unsigned)length,
	    inet_ntop(AF_INET, &from.sin_addr, text, sizeof text), (int)received, data);
}

static void received_with_recvmsg(int fd)
{
	char data[8] = "";
	struct sockaddr_in from = { 0 };
	struct iovec into = { .iov_base = data, .iov_len = sizeof data };
	struct msghdr message = {
		.msg_name = &from,
		.msg_namelen = sizeof from,
		.msg_iov = &into,
		.msg_iovlen = 1,
	};
	char text[INET_ADDRSTRLEN];
	ssize_t received = -1;

	CALL("recvmsg", received = recvmsg(fd, &message, 0));
	printf("  %u %s %.*s\n", (unsigned)message.msg_namelen,
	    inet_ntop(AF_INET, &from.sin_addr, text, sizeof text), (int)received, data);
}

static void received_many(int fd)
{
	char data[2][8];
	struct iovec into[2] = {
		{ .iov_base = data[0], .iov_len = sizeof data[0] },
		{ .iov_base = data[1], .iov_len = sizeof data[1] },
	};
	struct mmsghdr messages[2] = {
		{ .msg_hdr = { .msg_iov = &into[0], .msg_iovlen = 1 } },
		{ .msg_hdr = { .msg_iov = &into[1], .msg_iovlen = 1 } },
	};

	CALL("recvmmsg", recvmmsg(fd, messages, 2, MSG_DONTWAIT, NULL));
	printf("  %.*s %.*s\n", (int)messages[0].msg_len, data[0], (int)messages[1].msg_len,
	    data[1]);
}

static void datagrams(void)
{
	int fd;
	struct sockaddr_in local = { .sin_family = AF_INET };
	socklen_t length = sizeof local;
	struct iovec pong = { .iov_base = "pong", .iov_len = 4 };
	struct iovec twice[2] = { { .iov_base = "one", .iov_len = 3 },
		{ .iov_base = "two", .iov_len = 3 } };
	struct msghdr message = {
		.msg_name = &local,
		.msg_namelen = sizeof local,
		.msg_iov = &pong,
		.msg_iovlen = 1,
	};
	struct mmsghdr messages[2] = {
		{ .msg_hdr = { .msg_name = &local, .msg_namelen = sizeof local,
		    .msg_iov = &twice[0], .msg_iovlen = 1 } },
		{ .msg_hdr = { .msg_name = &local, .msg_namelen = sizeof local,
		    .msg_iov = &twice[1], .msg_iovlen = 1 } },
	};

	local.sin_addr.s_addr = htonl(INADDR_LOOPBACK);
	OPEN("socket(AF_INET, SOCK_DGRAM, 0)", fd, socket(AF_INET, SOCK_DGRAM, 0));
	CALL("bind", bind(fd, (struct sockaddr *)&local, sizeof local));
	CALL("getsockname", getsockname(fd, (struct sockaddr *)&local, &length));
	CALL("sendto", sendto(fd, "ping", 4, 0, (struct sockaddr *)&local, sizeof local));
	received_from(fd);
	CALL("sendmsg", sendmsg(fd, &message, 0));
	received_with_recvmsg(fd);
	CALL("sendmmsg", sendmmsg(fd, messages, 2, 0));
	received_many(fd);
}

static void rights(void)
{
	int pair[2];
	int passed = 1;
	char data = 0;
	union {
		struct cmsghdr header;
		char space[CMSG_SPACE(sizeof(int))];
	} sent, received;
	struct iovec one = { .iov_base = "x", .iov_len = 1 };
	struct iovec into = { .iov_base = &data, .iov_len = 1 };
	struct msghdr message = {
		.msg_iov = &one,
		.msg_iovlen = 1,
		.msg_control = sent.space,
		.msg_controllen = sizeof sent.space,
	};
	struct msghdr reply = {
		.msg_iov = &into,
		.msg_iovlen = 1,
		.msg_control = received.space,
		.msg_controllen = sizeof received.space,
	};
	struct cmsghdr *header = CMSG_FIRSTHDR(&message);

	header->cmsg_level = SOL_SOCKET;
	header->cmsg_type = SCM_RIGHTS;
	header->cmsg_len = CMSG_LEN(sizeof passed);
	memcpy(CMSG_DATA(header), &passed, sizeof passed);
	CALL("socketpair", socketpair(AF_UNIX, SOCK_SEQPACKET, 0, pair));
	CALL("sendmsg(SCM_RIGHTS)", sendmsg(pair[0], &message, 0));
	CALL("recvmsg", recvmsg(pair[1], &reply, 0));
	header = CMSG_FIRSTHDR(&reply);
	printf("  controllen: %zu rights: %d\n", (size_t)reply.msg_controllen,
	    header != NULL && header->cmsg_type == SCM_RIGHTS);
}

static void not_a_socket(void)
{
	struct sockaddr_un name;
	socklen_t length = sizeof name;
	char data[8];

	CALL("getsockname(1)", getsockname(1, (struct sockaddr *)&name, &length));
	CALL("listen(1)", listen(1, 5));
	CALL("listen(-1)", listen(-1, 5));
	CALL("accept(1)", accept(1, NULL, NULL));
	CALL("accept4(-1)", accept4(-1, NULL, NULL, 0));
	CALL("recvfrom(1)", recvfrom(1, data, sizeof data, 0, NULL, NULL));
	CALL("sendto(-1)", sendto(-1, "x", 1, 0, (struct sockaddr *)&name, sizeof name));
}

int main(void)
{
	inet();
	unix_domain();
	datagrams();
	rights();
	not_a_socket();
	return 0;
}
