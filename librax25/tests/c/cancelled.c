/* SPDX-License-Identifier: ISC */

#include <pthread.h>
#include <stdlib.h>
#include <sys/stat.h>
#include <sys/syscall.h>
#include <time.h>

#include "programs.h"

struct blocking {
	const char *name;
	void (*call)(void);
	long number;
};

static const char *fifo;
static struct sockaddr_un listener;
static int pipe_ends[2];
static volatile int read_only = O_RDONLY;
static volatile pid_t blocked;
static int cleanups;

static void open_fifo(void)
{
	open(fifo, read_only);
}

static void open64_fifo(void)
{
	open64(fifo, read_only);
}

static void fopen_fifo(void)
{
	if (fopen(fifo, "r") == NULL)
		perror(fifo);
}

static void fopen64_fifo(void)
{
	if (fopen64(fifo, "r") == NULL)
		perror(fifo);
}

static void read_pipe(void)
{
	char data[64];
	volatile size_t length = sizeof data;

	if (read(pipe_ends[0], data, length) < 0)
		perror("read");
}

static void connect_until_full(void)
{
	for (;;) {
		int fd = socket(AF_UNIX, SOCK_STREAM, 0);

		if (connect(fd, (struct sockaddr *)&listener, sizeof listener) < 0) {
			perror("connect");
			return;
		}
	}
}

static const struct blocking calls[] = {
	{ "open", open_fifo, SYS_openat },
	{ "open64", open64_fifo, SYS_openat },
	{ "fopen", fopen_fifo, SYS_openat },
	{ "fopen64", fopen64_fifo, SYS_openat },
	{ "read", read_pipe, SYS_read },
	{ "connect", connect_until_full, SYS_connect },
};

static void clean_up(void *argument)
{
	(void)argument;
	cleanups++;
}

static void *block(void *argument)
{
	const struct blocking *blocking = argument;

	pthread_cleanup_push(clean_up, NULL);
	blocked = gettid();
	blocking->call();
	pthread_cleanup_pop(0);
	return NULL;
}

static int asleep_in(pid_t thread, long number)
{
	char path[64];
	char line[256] = "";
	FILE *file;
	int asleep;

	snprintf(path, sizeof path, "/proc/self/task/%d/stat", (int)thread);
	file = fopen(path, "r");
	if (file == NULL)
		return 0;
	asleep = fgets(line, sizeof line, file) != NULL && strstr(line, ") S ") != NULL;
	fclose(file);
	if (!asleep)
		return 0;
	snprintf(path, sizeof path, "/proc/self/task/%d/syscall", (int)thread);
	file = fopen(path, "r");
	if (file == NULL)
		return 0;
	asleep = fgets(line, sizeof line, file) != NULL && atol(line) == number;
	fclose(file);
	return asleep;
}

static void cancel(const struct blocking *blocking)
{
	const struct timespec pause = { 0, 1000000 };
	pthread_t thread;
	void *result = NULL;

	pthread_create(&thread, NULL, block, (void *)blocking);
	while (blocked == 0 || !asleep_in(blocked, blocking->number))
		nanosleep(&pause, NULL);
	pthread_cancel(thread);
	CALL("pthread_join", pthread_join(thread, &result));
	printf("  cancelled: %d\n", result == PTHREAD_CANCELED);
	printf("  cleanup handlers run: %d\n", cleanups);
}

static int listen_with_no_backlog(const char *path)
{
	int fd = socket(AF_UNIX, SOCK_STREAM, 0);

	listener.sun_family = AF_UNIX;
	snprintf(listener.sun_path, sizeof listener.sun_path, "%s", path);
	if (bind(fd, (struct sockaddr *)&listener, sizeof listener) < 0)
		return -1;
	return listen(fd, 0);
}

int main(int argc, char **argv)
{
	if (argc != 4)
		return 2;
	fifo = argv[2];
	if (mkfifo(fifo, 0600) < 0 || pipe(pipe_ends) < 0 || listen_with_no_backlog(argv[3]) < 0)
		return 2;
	alarm(10);
	for (size_t i = 0; i < sizeof calls / sizeof calls[0]; i++) {
		if (strcmp(calls[i].name, argv[1]) == 0) {
			cancel(&calls[i]);
			return 0;
		}
	}
	return 2;
}
