/* SPDX-License-Identifier: ISC */

#include <stdlib.h>
#include <sys/wait.h>

#include "programs.h"

extern int daemon_start(int ignore_children);

static void daemon_process(int out, int ignore_children, pid_t session)
{
	struct sigaction children;
	char directory[64];
	char input[64] = "";
	int started = daemon_start(ignore_children);

	sigaction(SIGCHLD, NULL, &children);
	if (getcwd(directory, sizeof directory) == NULL)
		_exit(1);
	if (readlink("/proc/self/fd/0", input, sizeof input - 1) < 0)
		_exit(1);
	dprintf(out, "daemon_start(%d): %d\n", ignore_children, started);
	dprintf(out, "  session: %s\n", getsid(0) == session ? "the same" : "its own");
	dprintf(out, "  directory: %s\n", directory);
	dprintf(out, "  standard input: %s\n", input);
	dprintf(out, "  SIGCHLD: %s\n", children.sa_handler == SIG_IGN ? "ignored" : "default");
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
