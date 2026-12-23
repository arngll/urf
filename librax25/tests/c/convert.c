/* SPDX-License-Identifier: ISC */

#include "programs.h"
#include "reported.h"
#include "axlib.h"

static void entry(const char *text)
{
	ax25_address address;
	int result;

	memset(&address, UNTOUCHED, sizeof address);
	errno = EDOM;
	result = ax25_aton_entry(text, address.ax25_call);
	printf("ax25_aton_entry(");
	quoted(text);
	printf(") = %d", result);
	if (result < 0) {
		printf(" %s%s\n", strerrorname_np(errno), reported());
		return;
	}
	printf("%s", reported());
	hex(&address, sizeof address);
	printf(" %s\n", ax25_ntoa(&address));
}

static void entries(void)
{
	static const char *const texts[] = {
		"KZ2Y", "kz2y", "K", "KZ2YAB", "123456", "KZ2YABC", "KZ2YABC-1",
		"KZ2Y-0", "KZ2Y-1", "KZ2Y-9", "KZ2Y-10", "KZ2Y-15", "KZ2Y-16", "KZ2Y-007",
		"KZ2YAB-15", "KZ2Y-", "KZ2Y--1", "KZ2Y-+1", "KZ2Y- 1", "KZ2Y-x", "KZ2Y-1x",
		"KZ2Y-1-2", "KZ2Y-99999999999", "KZ2Y*", "KZ2Y-7*", "KZ2Y-15*", "KZ2Y-7* ",
		"KZ2Y**", "KZ2Y*-7", "KZ2Y-*", "KZ2Y-7 *", "", " ", "*", "-", "-1",
		"KZ2Y ", "KZ2Y-1\t", "KZ2Y\r\n", "KZ2Y\v\f", " KZ2Y", "KZ 2Y", "KZ2Y -1",
		"KZ2Y-1 X", "KZ/2Y", "KZ_Y", "KZ2Y,", "KZ2Y.", "\303\204B", "KZ2Y\177",
	};

	for (size_t i = 0; i < sizeof texts / sizeof texts[0]; i++)
		entry(texts[i]);
}

static void line(const char *text)
{
	struct full_sockaddr_ax25 path;
	int result;

	errno = EDOM;
	result = ax25_aton(text, &path);
	printf("ax25_aton(");
	quoted(text);
	printf(")");
	path_or_error(result, &path);
}

static void lines(void)
{
	static const char *const texts[] = {
		"KZ2Y-7", "kz2y-7 via relay wide2-1", "KZ2Y V RELAY", "KZ2Y v RELAY",
		"KZ2Y Via RELAY", "KZ2Y RELAY", "KZ2Y RELAY WIDE", "KZ2Y VIA", "KZ2Y V",
		"KZ2Y VIA VIA RELAY", "KZ2Y VIA RELAY VIA WIDE", "KZ2Y VIA RELAY RELAY",
		"KZ2Y VIA RELAY* WIDE", "KZ2Y* VIA RELAY", "KZ2Y VIA-1", "KZ2Y VIAX",
		"VIA RELAY", "KZ2Y\tVIA\tRELAY", "KZ2Y   VIA   RELAY", "  KZ2Y RELAY",
		"KZ2Y VIA RELAY\n", "", "KZ2Y A B C D E F G H", "KZ2Y VIA A B C D E F G H I",
		"KZ2YAB-15 VIA ABCDEF-15* ABCDEF-14* ABCDEF-13* ABCDEF-12* ABCDEF-11* "
		"ABCDEF-10* ABCDEF-9* ABCDEF-8*",
		"KZ2Y-16", "KZ2Y VIA RELAY-16", "KZ2Y VIA TOOLONG", "KZ2Y,RELAY",
		"KZ2Y VIA RELAY, WIDE", "KZ2Y VIA A B C D E F G TOOLONG",
	};

	for (size_t i = 0; i < sizeof texts / sizeof texts[0]; i++)
		line(texts[i]);
}

static void arguments(const char *first, const char *second, const char *third,
    const char *fourth)
{
	const char *words[] = { first, second, third, fourth, NULL };
	struct full_sockaddr_ax25 path;
	int result;

	errno = EDOM;
	result = ax25_aton_arglist(words, &path);
	printf("ax25_aton_arglist(");
	for (int i = 0; words[i] != NULL; i++) {
		if (i > 0)
			printf(", ");
		quoted(words[i]);
	}
	printf(")");
	path_or_error(result, &path);
}

static void argument_lists(void)
{
	const char *nine[] = { "KZ2Y", "VIA", "A", "B", "C", "D", "E", "F", "G", "H", "I", NULL };
	struct full_sockaddr_ax25 path;

	arguments("KZ2Y-7", NULL, NULL, NULL);
	arguments("KZ2Y-7", "VIA", "RELAY", NULL);
	arguments("KZ2Y-7", "v", "RELAY", "WIDE2-1");
	arguments("KZ2Y-7", "RELAY*", "WIDE", NULL);
	arguments("KZ2Y-7", "VIA", NULL, NULL);
	arguments("KZ2Y-7", "RELAY", "VIA", "WIDE");
	arguments("KZ2Y-7 ", NULL, NULL, NULL);
	arguments("KZ2Y RELAY", NULL, NULL, NULL);
	arguments("KZ2Y", "RELAY WIDE", NULL, NULL);
	arguments("KZ2Y", "A,B", NULL, NULL);
	arguments("KZ2Y", "RELAY", "TOOLONG", NULL);
	arguments("KZ2Y-16", "RELAY", NULL, NULL);
	printf("ax25_aton_arglist(nine digipeaters)");
	errno = EDOM;
	path_or_error(ax25_aton_arglist(nine, &path), &path);
}

static void untouched(void)
{
	struct full_sockaddr_ax25 path;

	memset(&path, UNTOUCHED, sizeof path);
	printf("ax25_aton(\"KZ2Y VIA RELAY\") = %d writes\n ", ax25_aton("KZ2Y VIA RELAY", &path));
	hex(&path, sizeof path);
	putchar('\n');
}

static void or_exit(void)
{
	const char *good[] = { "KZ2Y-1", "RELAY", NULL };
	const char *bad[] = { "KZ2Y-16", NULL };
	struct full_sockaddr_ax25 path;
	ax25_address address;

	printf("ax25_aton_entry_or_exit(\"KZ2Y-1\")");
	if (child()) {
		ax25_aton_entry_or_exit("KZ2Y-1", address.ax25_call);
		printf(" %s", ax25_ntoa(&address));
		leave();
	}
	printf("ax25_aton_entry_or_exit(\"KZ2Y-16\")");
	if (child()) {
		ax25_aton_entry_or_exit("KZ2Y-16", address.ax25_call);
		leave();
	}
	printf("ax25_aton_or_exit(\"KZ2Y-1 VIA RELAY\")");
	if (child()) {
		ax25_aton_or_exit("KZ2Y-1 VIA RELAY", &path);
		printf(" %s", ax25_ntoa(&path.fsa_digipeater[0]));
		leave();
	}
	printf("ax25_aton_or_exit(\"KZ2Y-1 VIA RELAY-16\")");
	if (child()) {
		ax25_aton_or_exit("KZ2Y-1 VIA RELAY-16", &path);
		leave();
	}
	printf("ax25_aton_arglist_or_exit(\"KZ2Y-1\", \"RELAY\")");
	if (child()) {
		ax25_aton_arglist_or_exit(good, &path);
		printf(" %s", ax25_ntoa(&path.fsa_digipeater[0]));
		leave();
	}
	printf("ax25_aton_arglist_or_exit(\"KZ2Y-16\")");
	if (child()) {
		ax25_aton_arglist_or_exit(bad, &path);
		leave();
	}
}

static void address(const char *call, unsigned char ssid)
{
	ax25_address address = shifted(call, ssid);

	printf("(");
	quoted(call);
	printf(", %02x): ax25_validate = %d ax25_ntoa = ", ssid, ax25_validate(address.ax25_call));
	quoted(ax25_ntoa(&address));
	putchar('\n');
}

static void compared(const char *call, unsigned char ssid, const char *other_call,
    unsigned char other_ssid)
{
	ax25_address one = shifted(call, ssid);
	ax25_address other = shifted(other_call, other_ssid);

	printf("ax25_cmp((%s, %02x), (%s, %02x)) = %d\n", call, ssid, other_call, other_ssid,
	    ax25_cmp(&one, &other));
}

static void valid_octets(int position)
{
	ax25_address address = shifted("KZ2YAB", 0);

	printf("ax25_validate accepts in octet %d:", position);
	for (int octet = 0; octet < 256; octet++) {
		address.ax25_call[position] = octet;
		if (ax25_validate(address.ax25_call))
			printf(" %02x", octet);
	}
	putchar('\n');
}

static void addresses(void)
{
	static const ax25_address zeros;
	ax25_address ones;

	memset(&ones, 0xff, sizeof ones);
	printf("null_ax25_address:");
	hex(&null_ax25_address, sizeof null_ax25_address);
	putchar('\n');
	address("KZ2Y", 0x00);
	address("KZ2Y", 0x02);
	address("KZ2Y", 0x1e);
	address("KZ2Y", 0x60);
	address("KZ2Y", 0xe2);
	address("KZ2Y", 0xff);
	address("KZ2YAB", 0x7e);
	address("K", 0x60);
	address("", 0x60);
	address("", 0x02);
	address("kz2y", 0x60);
	address("KZ Y", 0x60);
	address(" KZ2Y", 0x60);
	address("KZ-Y", 0x60);
	address("KZ2Y*", 0x60);
	printf("zeros: ax25_validate = %d ax25_ntoa = ", ax25_validate(zeros.ax25_call));
	quoted(ax25_ntoa(&zeros));
	printf("\nones: ax25_validate = %d ax25_ntoa = ", ax25_validate(ones.ax25_call));
	quoted(ax25_ntoa(&ones));
	putchar('\n');
	valid_octets(0);
	valid_octets(5);
	compared("KZ2Y", 0x00, "KZ2Y", 0x00);
	compared("KZ2Y", 0x00, "KZ2Y", 0x02);
	compared("KZ2Y", 0x00, "KZ2Y", 0x61);
	compared("KZ2Y", 0x82, "KZ2Y", 0x02);
	compared("KZ2Y", 0x1e, "KZ2Y", 0x1c);
	compared("KZ2Y", 0x00, "KZ2X", 0x00);
	compared("KZ2Y", 0x00, "KZ2X", 0x02);
	compared("KZ2Y", 0x00, "kz2y", 0x00);
	compared("KZ2Y", 0x00, "KZ2YA", 0x00);
}

static void one_buffer(void)
{
	ax25_address one = shifted("KZ2Y", 0x02);
	rose_address rose = { { 0x31, 0x00, 0x12, 0x34, 0x56 } };
	char *first = ax25_ntoa(&one);
	char *address = rose_ntoa(&rose);

	printf("ax25_ntoa after rose_ntoa: %s %s\n", first, address);
	printf("ax25_ntoa returns one buffer: %d\n", ax25_ntoa(&null_ax25_address) == first);
	printf("rose_ntoa returns one buffer: %d\n", rose_ntoa(&rose) == address);
}

static void rose(const char *text)
{
	rose_address address;
	int result;

	memset(&address, UNTOUCHED, sizeof address);
	errno = EDOM;
	result = rose_aton(text, address.rose_addr);
	printf("rose_aton(");
	quoted(text);
	printf(") = %d", result);
	if (result < 0)
		printf(" %s", strerrorname_np(errno));
	printf("%s", reported());
	hex(&address, sizeof address);
	putchar('\n');
}

static void rose_addresses(void)
{
	static const char *const texts[] = {
		"3100123456", "0000000000", "9999999999", "310012345", "31001234567", "",
		"310012345x", "abcdefabcd", "3100,12345", "3100,123456", "3100 12345",
		" 310012345", "3100123456\n",
	};
	rose_address letters = { { 0x31, 0x00, 0xab, 0xcd, 0xef } };
	rose_address near = { { 0x31, 0x00, 0xab, 0xcd, 0xee } };
	rose_address zeros = { { 0 } };

	for (size_t i = 0; i < sizeof texts / sizeof texts[0]; i++)
		rose(texts[i]);
	printf("rose_ntoa = %s\n", rose_ntoa(&letters));
	printf("rose_ntoa = %s\n", rose_ntoa(&zeros));
	printf("rose_cmp = %d\n", rose_cmp(&letters, &letters));
	printf("rose_cmp = %d\n", rose_cmp(&letters, &near));
}

static void cases(void)
{
	char upper[] = "aZ09-\344x";
	char lower[] = "Az09-\304X";
	char empty[] = "";

	printf("strupr returns its argument: %d ", strupr(upper) == upper);
	quoted(upper);
	printf("\nstrlwr returns its argument: %d ", strlwr(lower) == lower);
	quoted(lower);
	printf("\nstrupr of the empty string: %d ", strupr(empty) == empty);
	quoted(empty);
	putchar('\n');
}

int main(void)
{
	collect_messages();
	entries();
	lines();
	argument_lists();
	untouched();
	or_exit();
	addresses();
	one_buffer();
	rose_addresses();
	cases();
	return 0;
}
