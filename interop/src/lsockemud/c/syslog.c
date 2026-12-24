/* SPDX-License-Identifier: ISC */

#include <stdarg.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <syslog.h>

static char ident[64];

void openlog(const char *name, int option, int facility)
{
	(void)option;
	(void)facility;
	snprintf(ident, sizeof ident, "%s", name == NULL ? "" : name);
}

void closelog(void)
{
}

void vsyslog(int priority, const char *format, va_list arguments)
{
	char message[1024];
	const char *path = getenv("SYSLOG_FILE");
	FILE *log = path == NULL ? stderr : fopen(path, "a");

	if (log == NULL)
		return;
	vsnprintf(message, sizeof message, format, arguments);
	message[strcspn(message, "\n")] = '\0';
	fprintf(log, "syslog %s <%d>: %s\n", ident, LOG_PRI(priority), message);
	if (log != stderr)
		fclose(log);
}

void syslog(int priority, const char *format, ...)
{
	va_list arguments;

	va_start(arguments, format);
	vsyslog(priority, format, arguments);
	va_end(arguments);
}

void __vsyslog_chk(int priority, int flag, const char *format, va_list arguments)
{
	(void)flag;
	vsyslog(priority, format, arguments);
}

void __syslog_chk(int priority, int flag, const char *format, ...)
{
	va_list arguments;

	(void)flag;
	va_start(arguments, format);
	vsyslog(priority, format, arguments);
	va_end(arguments);
}
