/* SPDX-License-Identifier: ISC */

struct axmon {
	int fd[3];
	int framed[3];
	int kind[3];
	unsigned char mask;
	int nfd;
};

int axmon_framed(int fd);
int axmon_open(int protocol, const char *port, struct axmon *monitor);
int axmon_open_mask(int protocol, const char *port, unsigned char payloads,
    struct axmon *monitor);
int axmon_poll(struct axmon *monitor, int timeout, unsigned *ready);
int axmon_alive(const struct axmon *monitor);
const char *axmon_source_name(const struct axmon *monitor, int index);
int axmon_retire(struct axmon *monitor, int index);
void axmon_close(struct axmon *monitor);
ssize_t axmon_read(int fd, int framed, void *buffer, size_t room, struct sockaddr *address,
    socklen_t *length);

static inline void monitor_is(const struct axmon *monitor)
{
	printf("  nfd %d mask %#x alive %d\n", monitor->nfd, monitor->mask, axmon_alive(monitor));
	for (int i = 0; i < 3; i++)
		printf("  %d: %s framed %d kind %d\n", i, monitor->fd[i] < 0 ? "closed" : "open",
		    monitor->framed[i], monitor->kind[i]);
}

static inline void polled(struct axmon *monitor, int timeout)
{
	unsigned ready = 0x55;

	CALL("axmon_poll", axmon_poll(monitor, timeout, &ready));
	printf("  ready %#x\n", ready);
}
