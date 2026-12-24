/* SPDX-License-Identifier: ISC */

#include "programs.h"
#include "reported.h"
#include "axlib.h"

static void entry(const char *text)
{
	ax25_address address;
	int result;

	memset(&address, UNTOUCHED, sizeof address);
	result = ax25_aton_entry(text, address.ax25_call);
	printf("ax25_aton_entry(");
	quoted(text);
	printf(") = %d%s", result, reported());
	hex(&address, sizeof address);
	putchar('\n');
}

static void line(const char *text)
{
	struct full_sockaddr_ax25 path;
	int result;

	result = ax25_aton(text, &path);
	printf("ax25_aton(");
	quoted(text);
	printf(")");
	path_or_error(result, &path);
}

static void failed_line(const char *text)
{
	struct full_sockaddr_ax25 path;
	int result;

	memset(&path, UNTOUCHED, sizeof path);
	result = ax25_aton(text, &path);
	printf("ax25_aton(");
	quoted(text);
	printf(") = %d%s", result, reported());
	hex(&path, sizeof path.fsa_ax25 + sizeof path.fsa_digipeater[0]);
	putchar('\n');
}

static void no_arguments(void)
{
	const char *none[] = { NULL };
	struct full_sockaddr_ax25 path;
	int result;

	memset(&path, UNTOUCHED, sizeof path);
	result = ax25_aton_arglist(none, &path);
	printf("ax25_aton_arglist() = %d%s", result, reported());
	hex(&path, sizeof path.fsa_ax25);
	putchar('\n');
}

static void null_pointers(void)
{
	struct full_sockaddr_ax25 path;
	ax25_address address = shifted("KZ2Y", 0);
	rose_address rose = { { 0x31, 0x00, 0x12, 0x34, 0x56 } };

	printf("ax25_aton_entry(NULL)");
	if (child()) {
		printf(" = %d", ax25_aton_entry(NULL, address.ax25_call));
		leave();
	}
	printf("ax25_aton(NULL)");
	if (child()) {
		printf(" = %d", ax25_aton(NULL, &path));
		leave();
	}
	printf("ax25_aton_arglist(NULL)");
	if (child()) {
		printf(" = %d", ax25_aton_arglist(NULL, &path));
		leave();
	}
	printf("ax25_ntoa(NULL)");
	if (child()) {
		printf(" = ");
		quoted(ax25_ntoa(NULL));
		leave();
	}
	printf("ax25_cmp(KZ2Y, NULL)");
	if (child()) {
		printf(" = %d", ax25_cmp(&address, NULL));
		leave();
	}
	printf("ax25_validate(NULL)");
	if (child()) {
		printf(" = %d", ax25_validate(NULL));
		leave();
	}
	printf("rose_aton(NULL)");
	if (child()) {
		printf(" = %d", rose_aton(NULL, rose.rose_addr));
		leave();
	}
	printf("rose_ntoa(NULL)");
	if (child()) {
		printf(" = ");
		quoted(rose_ntoa(NULL));
		leave();
	}
	printf("rose_cmp(3100123456, NULL)");
	if (child()) {
		printf(" = %d", rose_cmp(&rose, NULL));
		leave();
	}
	printf("strupr(NULL)");
	if (child()) {
		printf(" returns NULL: %d", strupr(NULL) == NULL);
		leave();
	}
	printf("strlwr(NULL)");
	if (child()) {
		printf(" returns NULL: %d", strlwr(NULL) == NULL);
		leave();
	}
}

int main(void)
{
	collect_messages();
	entry("KZ2Y-16");
	entry("KZ2YABC");
	entry("KZ/2Y");
	entry("KZ2Y-4294967297");
	failed_line("KZ2Y VIA RELAY-16");
	line("KZ2Y VIA RELAY  ");
	line("KZ2Y VIA RELAY\r\n");
	line("  KZ2Y  ");
	no_arguments();
	null_pointers();
	return 0;
}
