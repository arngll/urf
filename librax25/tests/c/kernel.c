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
	int listening = 0;
	int window = 4;
	socklen_t length;
	struct sockaddr_un address = { .sun_family = AF_UNIX };
	struct sockaddr_un nowhere = { .sun_family = AF_UNIX, .sun_path = "/nonexistent/socket" };
	struct sockaddr_un name;

	snprintf(address.sun_path + 1, sizeof address.sun_path - 1, "rax25-kernel/%u",
	    (unsigned)getpid());
	OPEN("socket(AF_UNIX, SOCK_SEQPACKET, 0)", fd, socket(AF_UNIX, SOCK_SEQPACKET, 0));
	CALL("connect", connect(fd, (struct sockaddr *)&nowhere, sizeof nowhere));
	length = sizeof name;
	CALL("getpeername", getpeername(fd, (struct sockaddr *)&name, &length));
	CALL("bind", bind(fd, (struct sockaddr *)&address,
	    offsetof(struct sockaddr_un, sun_path) + 1 + strlen(address.sun_path + 1)));
	length = sizeof name;
	CALL("getsockname", getsockname(fd, (struct sockaddr *)&name, &length));
	printf("  %d\n", name.sun_family);
	CALL("listen", listen(fd, 5));
	length = sizeof listening;
	CALL("getsockopt(SOL_SOCKET, SO_ACCEPTCONN)",
	    getsockopt(fd, SOL_SOCKET, SO_ACCEPTCONN, &listening, &length));
	printf("  %u %d\n", (unsigned)length, listening);
	CALL("setsockopt(SOL_AX25, AX25_WINDOW)",
	    setsockopt(fd, 257, 1, &window, sizeof window));
	CALL("shutdown", shutdown(fd, SHUT_RDWR));
}

static void not_a_socket(void)
{
	struct sockaddr_un name;
	socklen_t length = sizeof name;

	CALL("getsockname(1)", getsockname(1, (struct sockaddr *)&name, &length));
	CALL("listen(1)", listen(1, 5));
	CALL("listen(-1)", listen(-1, 5));
}

int main(void)
{
	inet();
	unix_domain();
	not_a_socket();
	return 0;
}
