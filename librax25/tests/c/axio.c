/* SPDX-License-Identifier: ISC */

#include <stdlib.h>

#include "programs.h"

#define TEXT 0
#define BINARY 1
#define GATEWAY 2
#define END_OF_LINE 021271

#define SEND(fd, literal) send_octets(fd, literal, sizeof literal - 1)

struct ax25io {
	int ifd;
	int ofd;
	char eol[4];
	int eolmode;
	int telnetmode;
	int tn_echo;
	int tn_linemode;
	int size;
	int paclen;
	unsigned char ibuf[4096];
	unsigned char obuf[4096];
	unsigned char gbuf[4096];
	int gbuf_usage;
	int iptr;
	int optr;
	void *zptr;
	struct ax25io *next;
};

struct ax25io *axio_init(int in, int out, int paclen, char *eol);
void axio_end(struct ax25io *io);
void axio_end_all(void);
int axio_compr(struct ax25io *io, int on);
int axio_paclen(struct ax25io *io, int paclen);
int axio_eolmode(struct ax25io *io, int mode);
int axio_cmpeol(struct ax25io *one, struct ax25io *other);
int axio_tnmode(struct ax25io *io, int on);
int axio_flush(struct ax25io *io);
int axio_getc(struct ax25io *io);
int axio_putc(int character, struct ax25io *io);
char *axio_getline(struct ax25io *io);
int axio_gets(char *buffer, int room, struct ax25io *io);
int axio_puts(const char *text, struct ax25io *io);
int axio_printf(struct ax25io *io, const char *format, ...);
int axio_tn_do_linemode(struct ax25io *io);
int axio_tn_will_echo(struct ax25io *io);
int axio_tn_wont_echo(struct ax25io *io);

static void send_octets(int fd, const char *data, size_t length)
{
	if (send(fd, data, length, 0) != (ssize_t)length)
		exit(1);
}

static void arrived(int fd)
{
	char packet[512];
	ssize_t length = recv(fd, packet, sizeof packet, MSG_DONTWAIT);

	if (length < 0)
		printf("  far: %s\n", strerrorname_np(errno));
	else if (length > 32)
		printf("  far: %zd octets\n", length);
	else
		octets("far", packet, length);
}

static void got_string(struct ax25io *io, int room)
{
	char text[64];

	memset(text, 0x55, sizeof text);
	CALL("axio_gets", axio_gets(text, room, io));
	octets("text", text, strlen(text));
}

static void got_line(struct ax25io *io)
{
	char *line;

	errno = EDOM;
	line = axio_getline(io);
	printf("axio_getline: %s %s\n", line == NULL ? "(null)" : line, strerrorname_np(errno));
}

static struct ax25io *connected(int *far, int paclen, char *eol)
{
	struct ax25io *io;
	int pair[2];

	if (socketpair(AF_UNIX, SOCK_SEQPACKET, 0, pair) < 0)
		exit(1);
	*far = pair[1];
	io = axio_init(pair[0], pair[0], paclen, eol);
	if (io == NULL)
		exit(1);
	return io;
}

static void refused(const char *what, int paclen, char *eol)
{
	errno = EDOM;
	printf("%s: %s", what, axio_init(0, 1, paclen, eol) == NULL ? "(null)" : "a stream");
	printf(" %s\n", strerrorname_np(errno));
}

static void output(void)
{
	struct ax25io *closed = axio_init(-1, -1, 256, "\r");
	int far;
	struct ax25io *io = connected(&far, 256, "\r");

	printf("== output\n");
	CALL("axio_puts", axio_puts("one\ntwo\n", io));
	arrived(far);
	CALL("axio_flush", axio_flush(io));
	arrived(far);
	CALL("axio_flush", axio_flush(io));
	CALL("axio_putc", axio_putc('x', io));
	CALL("axio_putc", axio_putc(END_OF_LINE, io));
	CALL("axio_printf", axio_printf(io, "%s=%d\n", "n", 42));
	CALL("axio_flush", axio_flush(io));
	arrived(far);
	CALL("axio_paclen", axio_paclen(io, 128));
	CALL("axio_paclen", axio_paclen(io, 0));
	CALL("axio_paclen", axio_paclen(io, 4097));
	CALL("axio_printf", axio_printf(io, "%300d", 1));
	arrived(far);
	arrived(far);
	arrived(far);
	CALL("axio_flush", axio_flush(io));
	arrived(far);
	CALL("axio_puts", axio_puts("x", closed));
	CALL("axio_flush", axio_flush(closed));
}

static void modes(void)
{
	int far;
	struct ax25io *io = connected(&far, 256, "\r");

	printf("== modes\n");
	CALL("axio_eolmode", axio_eolmode(io, BINARY));
	SEND(far, "\r\n");
	CALL("axio_getc", axio_getc(io));
	CALL("axio_getc", axio_getc(io));
	axio_puts("a\n", io);
	CALL("axio_flush", axio_flush(io));
	arrived(far);
	CALL("axio_eolmode", axio_eolmode(io, GATEWAY));
	SEND(far, "\r\n");
	CALL("axio_getc", axio_getc(io));
	CALL("axio_getc", axio_getc(io));
	axio_putc('\n', io);
	axio_putc(END_OF_LINE, io);
	CALL("axio_flush", axio_flush(io));
	arrived(far);
	CALL("axio_eolmode", axio_eolmode(io, 3));
	CALL("axio_eolmode", axio_eolmode(io, TEXT));
}

static void input(void)
{
	int far;
	struct ax25io *io = connected(&far, 256, "\r");

	printf("== input\n");
	SEND(far, "hello\rlongline\r\r");
	got_string(io, 64);
	got_string(io, 5);
	got_string(io, 64);
	got_string(io, 64);
	fcntl(io->ifd, F_SETFL, O_NONBLOCK);
	SEND(far, "par");
	got_line(io);
	SEND(far, "tial\rnext\r");
	got_line(io);
	got_line(io);
	SEND(far, "tail");
	close(far);
	got_line(io);
	got_line(io);
	got_string(io, 64);
	CALL("axio_getc", axio_getc(io));
}

static void telnet(void)
{
	int plain_far;
	int far;
	struct ax25io *plain = connected(&plain_far, 256, "\r");
	struct ax25io *io = connected(&far, 256, "\r\n");

	printf("== telnet\n");
	printf("axio_cmpeol: %s %s\n", axio_cmpeol(io, io) == 0 ? "the same" : "different",
	    axio_cmpeol(io, plain) == 0 ? "the same" : "different");
	SEND(far, "a\r");
	SEND(far, "\nb\rc\r\n");
	got_string(io, 64);
	got_string(io, 64);
	CALL("axio_tnmode", axio_tnmode(io, 1));
	CALL("axio_tnmode", axio_tnmode(io, 1));
	SEND(far, "\xff\xfd\x03x\xff\xff\r\0");
	got_string(io, 64);
	arrived(far);
	CALL("axio_tn_will_echo", axio_tn_will_echo(io));
	CALL("axio_putc", axio_putc(0xff, io));
	CALL("axio_flush", axio_flush(io));
	arrived(far);
	SEND(far, "\xff\xfd\x01y\r\n");
	got_string(io, 64);
	arrived(far);
	CALL("axio_tn_wont_echo", axio_tn_wont_echo(io));
	CALL("axio_tn_do_linemode", axio_tn_do_linemode(io));
	CALL("axio_flush", axio_flush(io));
	arrived(far);
	SEND(far, "\xff\xfb\x22z\r\n");
	got_string(io, 64);
	arrived(far);
	CALL("axio_tn_will_echo without telnet", axio_tn_will_echo(plain));
	CALL("axio_flush", axio_flush(plain));
}

static void compressing(const struct ax25io *io)
{
	printf("  zptr is %s\n", io->zptr == NULL ? "null" : "set");
}

static void flushed(struct ax25io *io)
{
	int length;

	errno = EDOM;
	length = axio_flush(io);
	printf("axio_flush: %s %s\n", length > 0 ? "some octets" : "nothing",
	    strerrorname_np(errno));
}

static void got_characters(struct ax25io *io, int count)
{
	printf("axio_getc:");
	for (int i = 0; i < count; i++)
		printf(" %d", axio_getc(io));
	printf("\n");
}

static void compression(void)
{
	int fd;
	struct ax25io *one = connected(&fd, 256, "\r");
	struct ax25io *other = axio_init(fd, fd, 256, "\r");

	if (other == NULL)
		exit(1);
	printf("== compression\n");
	CALL("axio_compr", axio_compr(one, 0));
	compressing(one);
	CALL("axio_compr", axio_compr(one, 1));
	compressing(one);
	CALL("axio_compr", axio_compr(one, 0));
	compressing(one);
	CALL("axio_compr", axio_compr(other, 1));
	CALL("axio_puts", axio_puts("hello\nagain\n", one));
	flushed(one);
	flushed(one);
	got_string(other, 64);
	got_string(other, 64);
	CALL("axio_compr", axio_compr(one, 1));
	CALL("axio_puts", axio_puts("hello\n", one));
	flushed(one);
	got_string(other, 64);
	CALL("axio_puts", axio_puts("answer\n", other));
	flushed(other);
	got_string(one, 64);
	CALL("axio_eolmode", axio_eolmode(other, BINARY));
	axio_puts("a\nb\n", one);
	flushed(one);
	got_characters(other, 4);
	CALL("axio_eolmode", axio_eolmode(other, TEXT));
	CALL("axio_paclen", axio_paclen(one, 16));
	axio_puts("0123456789ABCDEFGHIJKLMNOPQRSTUVWXYZ\n", one);
	flushed(one);
	printf("the first packet: %zd octets\n",
	    recv(fd, NULL, 0, MSG_PEEK | MSG_TRUNC | MSG_DONTWAIT));
	got_string(other, 64);
}

static void failed(const char *call, int result)
{
	printf("%s: %d errno %d\n", call, result, errno);
}

static void corruption(void)
{
	int far;
	struct ax25io *io = connected(&far, 256, "\r");

	printf("== corruption\n");
	CALL("axio_compr", axio_compr(io, 1));
	SEND(far, "plain text\r");
	failed("axio_getc", axio_getc(io));
	SEND(far, "more text\r");
	errno = EDOM;
	failed("axio_getc", axio_getc(io));
	errno = EDOM;
	failed("axio_flush", axio_flush(io));
	errno = EDOM;
	failed("axio_puts", axio_puts("x", io));
	errno = EDOM;
	printf("axio_getline: %s", axio_getline(io) == NULL ? "(null)" : "a line");
	printf(" errno %d\n", errno);
	arrived(far);
}

static void ended(void)
{
	int far[2];
	struct ax25io *one = connected(&far[0], 256, "\r");
	struct ax25io *other = connected(&far[1], 256, "\r");
	int fd = one->ofd;

	printf("== end\n");
	axio_puts("bye\n", one);
	axio_puts("all\n", other);
	axio_end(one);
	arrived(far[0]);
	arrived(far[1]);
	printf("the descriptor is %s\n", fcntl(fd, F_GETFD) < 0 ? "closed" : "open");
	axio_end_all();
	arrived(far[1]);
	axio_end_all();
	axio_end(NULL);
}

int main(void)
{
	signal(SIGPIPE, SIG_IGN);
	printf("sizeof %zu\n", sizeof(struct ax25io));
	refused("a length of 0", 0, "\r");
	refused("a length of 4097", 4097, "\r");
	refused("no end of line", 256, NULL);
	refused("an empty end of line", 256, "");
	refused("four characters", 256, "\r\n\r\n");
	output();
	modes();
	input();
	telnet();
	compression();
	corruption();
	ended();
	return 0;
}
