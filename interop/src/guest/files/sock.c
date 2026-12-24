/* SPDX-License-Identifier: ISC */

#define _GNU_SOURCE

#include <ctype.h>
#include <errno.h>
#include <netax25/ax25.h>
#include <netrom/netrom.h>
#include <netrose/rose.h>
#include <signal.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/ioctl.h>
#include <sys/socket.h>
#include <unistd.h>

#define PATTERN "0123456789"

static void usage(void)
{
	fprintf(stderr,
	    "usage: sock ax25 listen CALL PORT [ACTION...]\n"
	    "       sock ax25 call LOCAL PORT REMOTE [ACTION...]\n"
	    "       sock ax25 datagram CALL PORT [ACTION...]\n"
	    "       sock netrom listen NODE [ACTION...]\n"
	    "       sock netrom call NODE USER REMOTE [ACTION...]\n"
	    "       sock rose listen|defer ADDRESS CALL [ACTION...]\n"
	    "       sock rose call ADDRESS CALL [via DIGI]... REMOTE-ADDRESS REMOTE-CALL\n"
	    "           [via DIGI]... [ACTION...]\n"
	    "       sock rose socket [ACTION...]\n"
	    "actions: write TEXT, fill LENGTH, read, drain, recv, connect CALL, pidincl,\n"
	    "         cause, facilities\n");
	exit(2);
}

static void failed(const char *what)
{
	printf("%s: %s\n", what, strerrorname_np(errno));
	exit(1);
}

static unsigned long number(const char *text, unsigned long most)
{
	char *end;
	unsigned long value;

	if (!isdigit((unsigned char)text[0]))
		usage();
	errno = 0;
	value = strtoul(text, &end, 10);
	if (errno != 0 || *end != '\0' || value > most)
		usage();
	return value;
}

static void encode(ax25_address *address, const char *text)
{
	size_t length = strcspn(text, "-");
	unsigned long ssid = text[length] == '-' ? number(text + length + 1, 15) : 0;

	if (length == 0 || length > 6)
		usage();
	for (size_t i = 0; i < 6; i++) {
		unsigned char octet = i < length ? text[i] : ' ';

		if (i < length && !isalnum(octet))
			usage();
		address->ax25_call[i] = toupper(octet) << 1;
	}
	address->ax25_call[6] = ssid << 1;
}

static void print_call(const ax25_address *address)
{
	const unsigned char *octet = (const unsigned char *)address->ax25_call;
	int ssid = (octet[6] >> 1) & 0x0f;

	for (int i = 0; i < 6 && octet[i] != (' ' << 1); i++)
		putchar(octet[i] >> 1);
	if (ssid != 0)
		printf("-%d", ssid);
}

static void encode_rose(rose_address *address, const char *digits)
{
	if (strlen(digits) != 10 || strspn(digits, PATTERN) != 10)
		usage();
	memset(address, 0, sizeof *address);
	for (int i = 0; i < 10; i++) {
		unsigned char digit = digits[i] - '0';

		address->rose_addr[i / 2] |= i % 2 == 0 ? digit << 4 : digit;
	}
}

static void print_rose(const rose_address *address)
{
	for (int i = 0; i < 5; i++)
		printf("%02x", (unsigned char)address->rose_addr[i]);
}

static void print_data(const char *data, ssize_t length)
{
	putchar('"');
	for (ssize_t i = 0; i < length; i++) {
		unsigned char c = data[i];

		if (c == '\r')
			fputs("\\r", stdout);
		else if (c == '\n')
			fputs("\\n", stdout);
		else if (c == '"' || c == '\\')
			printf("\\%c", c);
		else if (c >= 0x20 && c < 0x7f)
			putchar(c);
		else
			printf("\\x%02x", c);
	}
	putchar('"');
}

static size_t unescape(char *out, const char *text)
{
	size_t length = 0;

	for (; *text != '\0'; text++) {
		if (*text == '\\' && text[1] == 'r') {
			out[length++] = '\r';
			text++;
		} else if (*text == '\\' && text[1] == 'n') {
			out[length++] = '\n';
			text++;
		} else if (*text == '\\' && text[1] == '\\') {
			out[length++] = '\\';
			text++;
		} else {
			out[length++] = *text;
		}
	}
	return length;
}

static void print_peer(int family, const void *address)
{
	if (family == AF_ROSE) {
		const struct full_sockaddr_rose *rose = address;

		print_call(&rose->srose_call);
		printf(" at ");
		print_rose(&rose->srose_addr);
		for (unsigned int i = 0; i < rose->srose_ndigis && i < ROSE_MAX_DIGIS; i++) {
			printf(" via ");
			print_call(&rose->srose_digis[i]);
		}
		return;
	}
	const struct full_sockaddr_ax25 *ax25 = address;

	print_call(&ax25->fsa_ax25.sax25_call);
	for (int i = 0; i < ax25->fsa_ax25.sax25_ndigis && i < AX25_MAX_DIGIS; i++) {
		printf(" via ");
		print_call(&ax25->fsa_digipeater[i]);
	}
}

static int listening(int family, const void *local, socklen_t length, int defer)
{
	union {
		struct full_sockaddr_ax25 ax25;
		struct full_sockaddr_rose rose;
	} peer;
	socklen_t peer_length = sizeof peer;
	int listener = socket(family, SOCK_SEQPACKET, 0);
	int fd;

	if (listener < 0)
		failed("socket");
	if (bind(listener, local, length) < 0)
		failed("bind");
	if (defer && setsockopt(listener, SOL_ROSE, ROSE_DEFER, &defer, sizeof defer) < 0)
		failed("ROSE_DEFER");
	if (listen(listener, 1) < 0)
		failed("listen");
	printf("listening\n");
	memset(&peer, 0, sizeof peer);
	fd = accept(listener, (struct sockaddr *)&peer, &peer_length);
	if (fd < 0)
		failed("accept");
	printf("accepted from ");
	print_peer(family, &peer);
	printf("\n");
	close(listener);
	return fd;
}

static int calling(int family, const void *local, socklen_t local_length, const void *remote,
    socklen_t remote_length)
{
	int fd = socket(family, SOCK_SEQPACKET, 0);

	if (fd < 0)
		failed("socket");
	if (bind(fd, local, local_length) < 0)
		failed("bind");
	if (connect(fd, remote, remote_length) < 0)
		failed("connect");
	printf("connected\n");
	return fd;
}

static int ax25_socket(int argc, char **argv, int *used)
{
	struct full_sockaddr_ax25 local = { .fsa_ax25 = { .sax25_family = AF_AX25 } };
	struct full_sockaddr_ax25 remote = { .fsa_ax25 = { .sax25_family = AF_AX25 } };
	int fd;

	if (argc >= 3) {
		encode(&local.fsa_ax25.sax25_call, argv[1]);
		local.fsa_ax25.sax25_ndigis = 1;
		encode(&local.fsa_digipeater[0], argv[2]);
	}
	if (argc >= 3 && strcmp(argv[0], "listen") == 0) {
		*used = 3;
		return listening(AF_AX25, &local, sizeof local, 0);
	}
	if (argc >= 3 && strcmp(argv[0], "datagram") == 0) {
		*used = 3;
		fd = socket(AF_AX25, SOCK_DGRAM, 0);
		if (fd < 0)
			failed("socket");
		if (bind(fd, (struct sockaddr *)&local, sizeof local) < 0)
			failed("bind");
		printf("bound\n");
		return fd;
	}
	if (argc >= 4 && strcmp(argv[0], "call") == 0) {
		encode(&remote.fsa_ax25.sax25_call, argv[3]);
		*used = 4;
		return calling(AF_AX25, &local, sizeof local, &remote, sizeof(struct sockaddr_ax25));
	}
	usage();
	return -1;
}

static int netrom_socket(int argc, char **argv, int *used)
{
	struct full_sockaddr_ax25 local = { .fsa_ax25 = { .sax25_family = AF_NETROM } };
	struct full_sockaddr_ax25 remote = { .fsa_ax25 = { .sax25_family = AF_NETROM } };

	if (argc >= 2 && strcmp(argv[0], "listen") == 0) {
		encode(&local.fsa_ax25.sax25_call, argv[1]);
		*used = 2;
		return listening(AF_NETROM, &local, sizeof(struct sockaddr_ax25), 0);
	}
	if (argc >= 4 && strcmp(argv[0], "call") == 0) {
		encode(&local.fsa_ax25.sax25_call, argv[1]);
		local.fsa_ax25.sax25_ndigis = 1;
		encode(&local.fsa_digipeater[0], argv[2]);
		encode(&remote.fsa_ax25.sax25_call, argv[3]);
		*used = 4;
		return calling(AF_NETROM, &local, sizeof local, &remote, sizeof(struct sockaddr_ax25));
	}
	usage();
	return -1;
}

static void rose_party(struct full_sockaddr_rose *party, int argc, char **argv, int *used)
{
	if (*used + 1 >= argc)
		usage();
	encode_rose(&party->srose_addr, argv[*used]);
	encode(&party->srose_call, argv[*used + 1]);
	*used += 2;
	while (*used + 1 < argc && strcmp(argv[*used], "via") == 0) {
		if (party->srose_ndigis == ROSE_MAX_DIGIS)
			usage();
		encode(&party->srose_digis[party->srose_ndigis++], argv[*used + 1]);
		*used += 2;
	}
}

static int rose_socket(int argc, char **argv, int *used)
{
	struct full_sockaddr_rose local = { .srose_family = AF_ROSE };
	struct full_sockaddr_rose remote = { .srose_family = AF_ROSE };
	int defer = argc >= 3 && strcmp(argv[0], "defer") == 0;
	int fd;

	if (defer || (argc >= 3 && strcmp(argv[0], "listen") == 0)) {
		encode_rose(&local.srose_addr, argv[1]);
		encode(&local.srose_call, argv[2]);
		*used = 3;
		return listening(AF_ROSE, &local, sizeof(struct sockaddr_rose), defer);
	}
	if (argc >= 5 && strcmp(argv[0], "call") == 0) {
		*used = 1;
		rose_party(&local, argc, argv, used);
		rose_party(&remote, argc, argv, used);
		return calling(AF_ROSE, &local, sizeof local, &remote, sizeof remote);
	}
	if (argc >= 1 && strcmp(argv[0], "socket") == 0) {
		*used = 1;
		fd = socket(AF_ROSE, SOCK_SEQPACKET, 0);
		if (fd < 0)
			failed("socket");
		return fd;
	}
	usage();
	return -1;
}

static int one_read(int fd)
{
	static char data[65536];
	ssize_t got = read(fd, data, sizeof data);

	if (got < 0) {
		printf("read: %s\n", strerrorname_np(errno));
		return 0;
	}
	if (got == 0) {
		printf("end of file\n");
		return 0;
	}
	printf("read %zd ", got);
	print_data(data, got);
	printf("\n");
	return 1;
}

static void one_recv(int fd)
{
	static char data[65536];
	struct full_sockaddr_ax25 from;
	socklen_t length = sizeof from;
	ssize_t got;

	memset(&from, 0, sizeof from);
	got = recvfrom(fd, data, sizeof data, 0, (struct sockaddr *)&from, &length);
	if (got < 0) {
		printf("recvfrom: %s\n", strerrorname_np(errno));
		return;
	}
	printf("recvfrom %zd ", got);
	print_data(data, got);
	printf(" from ");
	print_peer(AF_AX25, &from);
	printf("\n");
}

static void one_write(int fd, const char *data, size_t length)
{
	ssize_t wrote = write(fd, data, length);

	if (wrote < 0)
		printf("write: %s\n", strerrorname_np(errno));
	else
		printf("wrote %zd\n", wrote);
}

static void act(int fd, int argc, char **argv)
{
	for (int i = 0; i < argc; i++) {
		if (strcmp(argv[i], "write") == 0 && i + 1 < argc) {
			char *text = malloc(strlen(argv[i + 1]) + 1);

			one_write(fd, text, unescape(text, argv[++i]));
			free(text);
		} else if (strcmp(argv[i], "fill") == 0 && i + 1 < argc) {
			size_t length = number(argv[++i], 65536);
			char *data = malloc(length);

			for (size_t j = 0; j < length; j++)
				data[j] = PATTERN[j % (sizeof PATTERN - 1)];
			one_write(fd, data, length);
			free(data);
		} else if (strcmp(argv[i], "read") == 0) {
			one_read(fd);
		} else if (strcmp(argv[i], "drain") == 0) {
			while (one_read(fd))
				;
		} else if (strcmp(argv[i], "recv") == 0) {
			one_recv(fd);
		} else if (strcmp(argv[i], "connect") == 0 && i + 1 < argc) {
			struct full_sockaddr_ax25 remote = { .fsa_ax25 = { .sax25_family = AF_AX25 } };

			encode(&remote.fsa_ax25.sax25_call, argv[++i]);
			if (connect(fd, (struct sockaddr *)&remote, sizeof(struct sockaddr_ax25)) < 0)
				printf("connect: %s\n", strerrorname_np(errno));
			else
				printf("connected\n");
		} else if (strcmp(argv[i], "pidincl") == 0) {
			int on = 1;

			if (setsockopt(fd, SOL_AX25, AX25_PIDINCL, &on, sizeof on) < 0)
				printf("AX25_PIDINCL: %s\n", strerrorname_np(errno));
			else
				printf("AX25_PIDINCL set\n");
		} else if (strcmp(argv[i], "cause") == 0) {
			struct rose_cause_struct cause;

			if (ioctl(fd, SIOCRSGCAUSE, &cause) < 0)
				printf("SIOCRSGCAUSE: %s\n", strerrorname_np(errno));
			else
				printf("cause %02x diagnostic %02x\n", cause.cause, cause.diagnostic);
		} else if (strcmp(argv[i], "facilities") == 0) {
			struct rose_facilities_struct facilities;

			if (ioctl(fd, SIOCRSGFACILITIES, &facilities) < 0)
				printf("SIOCRSGFACILITIES: %s\n", strerrorname_np(errno));
			else
				printf("SIOCRSGFACILITIES: done\n");
		} else {
			usage();
		}
	}
}

int main(int argc, char **argv)
{
	int used = 0;
	int fd;

	setvbuf(stdout, NULL, _IOLBF, 0);
	signal(SIGPIPE, SIG_IGN);
	if (argc < 3)
		usage();
	if (strcmp(argv[1], "ax25") == 0)
		fd = ax25_socket(argc - 2, argv + 2, &used);
	else if (strcmp(argv[1], "netrom") == 0)
		fd = netrom_socket(argc - 2, argv + 2, &used);
	else if (strcmp(argv[1], "rose") == 0)
		fd = rose_socket(argc - 2, argv + 2, &used);
	else
		usage();
	act(fd, argc - 2 - used, argv + 2 + used);
	close(fd);
	printf("closed\n");
	return 0;
}
