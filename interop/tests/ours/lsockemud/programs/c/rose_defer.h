/* SPDX-License-Identifier: ISC */

static inline struct sockaddr_rose near_station(void)
{
	struct sockaddr_rose station = {
		.srose_family = AF_ROSE,
		.srose_addr = { { 0x31, 0x00, 0x12, 0x34, 0x56 } },
	};

	encode(&station.srose_call, "KZ2X", 7);
	return station;
}

static inline struct sockaddr_rose far_station(void)
{
	struct sockaddr_rose station = {
		.srose_family = AF_ROSE,
		.srose_addr = { { 0x31, 0x00, 0x76, 0x54, 0x32 } },
	};

	encode(&station.srose_call, "KZ2Y", 9);
	return station;
}

static inline int bound_to(struct sockaddr_rose local)
{
	int fd;

	OPEN("socket", fd, socket(AF_ROSE, SOCK_SEQPACKET, 0));
	CALL("bind", bind(fd, (const struct sockaddr *)&local, sizeof local));
	return fd;
}

static inline void read_line(int fd)
{
	char line[64];
	ssize_t length = -1;

	CALL("read", length = read(fd, line, sizeof line - 1));
	if (length < 0)
		return;
	line[length] = '\0';
	printf("  | %.*s\n", (int)strcspn(line, "\r"), line);
}

static inline void receive_without_waiting(int fd)
{
	char line[64];

	CALL("recv(MSG_DONTWAIT)", recv(fd, line, sizeof line, MSG_DONTWAIT));
}
