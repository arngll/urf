/* SPDX-License-Identifier: ISC */

#include <ctype.h>
#include <stdlib.h>
#include <sys/mman.h>
#include <sys/resource.h>
#include <sys/wait.h>

static int messages = -1;

static inline void collect_messages(void)
{
	messages = memfd_create("messages", MFD_CLOEXEC);
	if (messages < 0 || dup2(messages, STDERR_FILENO) < 0) {
		printf("collect_messages: %s\n", strerrorname_np(errno));
		exit(1);
	}
}

static inline const char *reported(void)
{
	off_t length = lseek(messages, 0, SEEK_END);

	if (ftruncate(messages, 0) < 0 || lseek(messages, 0, SEEK_SET) < 0)
		exit(1);
	return length > 0 ? " reported" : "";
}

static inline void quoted(const char *text)
{
	putchar('"');
	for (; *text != '\0'; text++) {
		unsigned char octet = *text;

		if (octet < 0x80 && isprint(octet))
			putchar(octet);
		else
			printf("\\x%02x", octet);
	}
	putchar('"');
}

static inline void hex(const void *buffer, size_t length)
{
	const unsigned char *octet = buffer;

	for (size_t i = 0; i < length; i++)
		printf(" %02x", octet[i]);
}

static inline int child(void)
{
	static const struct rlimit no_core = { 0, 0 };
	int status;
	pid_t pid;

	fflush(stdout);
	pid = fork();
	if (pid == 0) {
		setrlimit(RLIMIT_CORE, &no_core);
		return 1;
	}
	if (pid < 0 || waitpid(pid, &status, 0) != pid)
		exit(1);
	if (WIFSIGNALED(status))
		printf(" killed by SIG%s\n", sigabbrev_np(WTERMSIG(status)));
	else
		printf(" exit %d%s\n", WEXITSTATUS(status), reported());
	return 0;
}

static inline void leave(void)
{
	fflush(stdout);
	_exit(0);
}
