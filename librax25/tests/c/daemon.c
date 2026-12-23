/* SPDX-License-Identifier: ISC */

#include <stdlib.h>
#include <sys/stat.h>
#include <sys/wait.h>

#include "programs.h"

#define DESCRIPTORS 3

extern int daemon_start(int ignore_children);

static void files_named(char names[DESCRIPTORS][64])
{
	char link[32];

	memset(names, 0, DESCRIPTORS * sizeof names[0]);
	for (int fd = 0; fd < DESCRIPTORS; fd++) {
		snprintf(link, sizeof link, "/proc/self/fd/%d", fd);
		if (readlink(link, names[fd], sizeof names[fd] - 1) < 0)
			_exit(1);
	}
}

static const char *disposition(int signal)
{
	struct sigaction action;

	sigaction(signal, NULL, &action);
	return action.sa_handler == SIG_IGN ? "ignored" : "default";
}

static void daemon_process(int out, int ignore_children, pid_t session)
{
	char before[DESCRIPTORS][64];
	char after[DESCRIPTORS][64];
	char directory[64];
	int started;

	files_named(before);
	umask(027);
	started = daemon_start(ignore_children);
	files_named(after);
	if (getcwd(directory, sizeof directory) == NULL)
		_exit(1);
	dprintf(out, "daemon_start(%d): %d\n", ignore_children, started);
	dprintf(out, "  session: %s\n", getsid(0) == session ? "the same" : "its own");
	dprintf(out, "  directory: %s\n", directory);
	dprintf(out, "  mask: %03o\n", (unsigned)umask(0));
	for (int fd = 0; fd < DESCRIPTORS; fd++)
		dprintf(out, "  descriptor %d: %s\n", fd,
		    strcmp(before[fd], after[fd]) == 0 ? "the same file" : "another file");
	dprintf(out, "  SIGTTOU: %s\n", disposition(SIGTTOU));
	dprintf(out, "  SIGTTIN: %s\n", disposition(SIGTTIN));
	dprintf(out, "  SIGTSTP: %s\n", disposition(SIGTSTP));
	dprintf(out, "  SIGCHLD: %s\n", disposition(SIGCHLD));
	_exit(0);
}

static void daemon_started(int ignore_children)
{
	char text[512];
	size_t length = 0;
	ssize_t got;
	int ends[2];
	int status;
	pid_t child;

	if (pipe(ends) < 0)
		exit(1);
	fflush(stdout);
	child = fork();
	if (child == 0)
		daemon_process(ends[1], ignore_children, getsid(0));
	close(ends[1]);
	if (child < 0 || waitpid(child, &status, 0) != child)
		exit(1);
	printf("the program that called it: exit status %d\n", WEXITSTATUS(status));
	while ((got = read(ends[0], text + length, sizeof text - length)) > 0)
		length += got;
	printf("%.*s", (int)length, text);
	close(ends[0]);
}

int main(void)
{
	signal(SIGCHLD, SIG_DFL);
	daemon_started(0);
	daemon_started(1);
	return 0;
}
