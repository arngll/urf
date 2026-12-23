/* SPDX-License-Identifier: ISC */

#include <setjmp.h>
#include <stdlib.h>
#include <sys/ioctl.h>
#include <sys/mman.h>
#include <sys/uio.h>

#include "programs.h"

#define SOL_AX25 257
#define AX25_WINDOW 1
#define SIOCAX25GETINFO 0x89ed
#define PIECES 20
#define DESCRIPTORS 64

static const unsigned char kz2x_1[16] = {
	0x03, 0x00, 0x96, 0xb4, 0x64, 0xb0, 0x40, 0x40,
	0x62, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
};

static int allocations;
static int held;
static sigjmp_buf out;

void *__libc_malloc(size_t size);
void *__libc_calloc(size_t count, size_t size);
void *__libc_realloc(void *memory, size_t size);
void __libc_free(void *memory);

void *malloc(size_t size)
{
	allocations++;
	held++;
	return __libc_malloc(size);
}

void *calloc(size_t count, size_t size)
{
	allocations++;
	held++;
	return __libc_calloc(count, size);
}

void *realloc(void *memory, size_t size)
{
	allocations++;
	if (memory == NULL)
		held++;
	return __libc_realloc(memory, size);
}

void free(void *memory)
{
	if (memory != NULL)
		held--;
	__libc_free(memory);
}

#define COUNTED(call, expression) \
	do { \
		allocations = 0; \
		errno = EDOM; \
		long result_ = (expression); \
		int error_ = errno; \
		int allocations_ = allocations; \
		printf("%s: %s %s, %d allocations\n", call, result_ < 0 ? "-1" : "done", \
		    strerrorname_np(error_), allocations_); \
	} while (0)

static int count_open(void)
{
	int count = 0;

	for (int fd = 0; fd < DESCRIPTORS; fd++)
		if (fcntl(fd, F_GETFD) >= 0)
			count++;
	return count;
}

static void names_and_options(int fd)
{
	unsigned char name[16];
	socklen_t length = sizeof name;
	int window = 4;
	unsigned char info[76];

	COUNTED("bind", bind(fd, (const struct sockaddr *)kz2x_1, sizeof kz2x_1));
	COUNTED("listen", listen(fd, 5));
	COUNTED("getsockname", getsockname(fd, (struct sockaddr *)name, &length));
	length = sizeof name;
	COUNTED("getpeername", getpeername(fd, (struct sockaddr *)name, &length));
	COUNTED("setsockopt", setsockopt(fd, SOL_AX25, AX25_WINDOW, &window, sizeof window));
	length = sizeof window;
	COUNTED("getsockopt", getsockopt(fd, SOL_AX25, AX25_WINDOW, &window, &length));
	COUNTED("ioctl", ioctl(fd, SIOCAX25GETINFO, info));
	COUNTED("connect", connect(fd, (const struct sockaddr *)kz2x_1, sizeof kz2x_1));
	COUNTED("fcntl", fcntl(fd, F_SETFL, O_NONBLOCK));
	COUNTED("connect", connect(fd, (const struct sockaddr *)kz2x_1, sizeof kz2x_1));
	COUNTED("fcntl", fcntl(fd, F_SETFL, 0));
	COUNTED("accept", accept(fd, (struct sockaddr *)name, &length));
	COUNTED("open", open("/proc/net/ax25", O_RDONLY));
}

static void send_pieces(int fd, int count)
{
	static const char text[PIECES + 1] = "abcdefghijklmnopqrst";
	unsigned char to[16];
	struct iovec pieces[PIECES];
	struct msghdr message = {
		.msg_name = to,
		.msg_namelen = sizeof to,
		.msg_iov = pieces,
		.msg_iovlen = count,
	};
	struct mmsghdr several[1] = { { .msg_hdr = message } };

	memcpy(to, kz2x_1, sizeof to);
	for (int i = 0; i < PIECES; i++)
		pieces[i] = (struct iovec){ .iov_base = (char *)text + i, .iov_len = 1 };
	COUNTED("sendmsg", sendmsg(fd, &message, 0));
	COUNTED("sendmmsg", sendmmsg(fd, several, 1, 0));
	printf("  length: %u\n", several[0].msg_len);
}

static void data(int fd)
{
	char buffers[2][8];
	unsigned char names[2][16];
	socklen_t length = sizeof names[0];
	struct iovec pieces[2];
	struct mmsghdr messages[2];
	struct timespec wait = { .tv_sec = 0 };

	memset(messages, 0, sizeof messages);
	for (int i = 0; i < 2; i++) {
		pieces[i] = (struct iovec){ .iov_base = buffers[i], .iov_len = sizeof buffers[i] };
		messages[i].msg_hdr.msg_name = names[i];
		messages[i].msg_hdr.msg_namelen = sizeof names[i];
		messages[i].msg_hdr.msg_iov = &pieces[i];
		messages[i].msg_hdr.msg_iovlen = 1;
	}
	COUNTED("sendto", sendto(fd, "hi", 2, 0, (const struct sockaddr *)kz2x_1, sizeof kz2x_1));
	send_pieces(fd, 3);
	send_pieces(fd, PIECES);
	COUNTED("read", read(fd, buffers[0], sizeof buffers[0]));
	COUNTED("recv", recv(fd, buffers[0], sizeof buffers[0], 0));
	COUNTED("recvfrom", recvfrom(fd, buffers[0], sizeof buffers[0], 0,
	    (struct sockaddr *)names[0], &length));
	COUNTED("recvmsg", recvmsg(fd, &messages[0].msg_hdr, 0));
	COUNTED("recvmmsg", recvmmsg(fd, messages, 2, 0, NULL));
	printf("  lengths: %u %u\n", messages[0].msg_len, messages[1].msg_len);
	CALL("recvmmsg(no wait)", recvmmsg(fd, messages, 2, 0, &wait));
	wait = (struct timespec){ .tv_nsec = -1 };
	CALL("recvmmsg(-1 ns)", recvmmsg(fd, messages, 2, 0, &wait));
	CALL("recvmmsg(MSG_WAITFORONE)", recvmmsg(fd, messages, 2, MSG_WAITFORONE, NULL));
	COUNTED("shutdown", shutdown(fd, SHUT_WR));
}

static void leave(int signal)
{
	(void)signal;
	siglongjmp(out, 1);
}

static void accept_call(int fd)
{
	unsigned char name[16];
	socklen_t length = sizeof name;

	accept(fd, (struct sockaddr *)name, &length);
}

static void receive_message(int fd)
{
	char buffer[8];
	struct iovec piece = { .iov_base = buffer, .iov_len = sizeof buffer };
	struct mmsghdr message = { .msg_hdr = { .msg_iov = &piece, .msg_iovlen = 1 } };

	recvmmsg(fd, &message, 1, 0, NULL);
}

static void bind_name(int fd)
{
	bind(fd, (const struct sockaddr *)kz2x_1, sizeof kz2x_1);
}

static void jumped_from(const char *call, void (*waits)(int), int fd)
{
	int held_before;
	int open_before = count_open();

	printf("%s\n", call);
	held_before = held;
	if (sigsetjmp(out, 1) == 0) {
		waits(fd);
		printf("  returned\n");
		return;
	}
	printf("  left with %d allocations held, %d descriptors gained\n", held - held_before,
	    count_open() - open_before);
}

static void jumps(int fd)
{
	struct sigaction action = { .sa_handler = leave };

	sigemptyset(&action.sa_mask);
	sigaction(SIGUSR1, &action, NULL);
	jumped_from("accept", accept_call, fd);
	jumped_from("recvmmsg", receive_message, fd);
	jumped_from("bind", bind_name, fd);
	CALL("listen", listen(fd, 5));
}

static void unreadable(int fd)
{
	socklen_t length = 16;
	void *page = mmap(NULL, 4096, PROT_NONE, MAP_PRIVATE | MAP_ANONYMOUS, -1, 0);
	struct iovec piece = { .iov_base = page, .iov_len = 4 };
	struct msghdr message = {
		.msg_name = (void *)kz2x_1,
		.msg_namelen = sizeof kz2x_1,
		.msg_iov = &piece,
		.msg_iovlen = 1,
	};

	CALL("getsockname", getsockname(fd, page, &length));
	CALL("bind", bind(fd, page, 16));
	CALL("setsockopt", setsockopt(fd, SOL_AX25, AX25_WINDOW, page, 4));
	CALL("sendto", sendto(fd, page, 4, 0, (const struct sockaddr *)kz2x_1, sizeof kz2x_1));
	CALL("sendmsg", sendmsg(fd, &message, 0));
}

int main(int argc, char **argv)
{
	int fd;

	setvbuf(stdout, NULL, _IOLBF, 0);
	OPEN("socket", fd, socket(AF_AX25, SOCK_SEQPACKET, 0));
	if (argc == 2 && strcmp(argv[1], "names") == 0)
		names_and_options(fd);
	else if (argc == 2 && strcmp(argv[1], "data") == 0)
		data(fd);
	else if (argc == 2 && strcmp(argv[1], "jumps") == 0)
		jumps(fd);
	else if (argc == 2 && strcmp(argv[1], "unreadable") == 0)
		unreadable(fd);
	else
		return 2;
	return 0;
}
