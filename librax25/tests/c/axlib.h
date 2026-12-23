/* SPDX-License-Identifier: ISC */

#include <netax25/ax25.h>
#include <netrose/rose.h>

int ax25_aton_entry(const char *text, char *address);
int ax25_aton(const char *text, struct full_sockaddr_ax25 *path);
int ax25_aton_arglist(const char **words, struct full_sockaddr_ax25 *path);
void ax25_aton_entry_or_exit(const char *text, char *address);
void ax25_aton_or_exit(const char *text, struct full_sockaddr_ax25 *path);
void ax25_aton_arglist_or_exit(const char **words, struct full_sockaddr_ax25 *path);
char *ax25_ntoa(const ax25_address *address);
int ax25_cmp(const ax25_address *one, const ax25_address *other);
int ax25_validate(const char *address);
int rose_aton(const char *text, char *address);
char *rose_ntoa(const rose_address *address);
int rose_cmp(const rose_address *one, const rose_address *other);
char *strupr(char *text);
char *strlwr(char *text);
extern ax25_address null_ax25_address;

#define UNTOUCHED 0x55

static inline ax25_address shifted(const char *call, unsigned char ssid)
{
	ax25_address address;
	size_t length = strlen(call);

	for (size_t i = 0; i < 6; i++)
		address.ax25_call[i] = (i < length ? call[i] : ' ') << 1;
	address.ax25_call[6] = ssid;
	return address;
}

static inline void path_or_error(int result, const struct full_sockaddr_ax25 *path)
{
	int count = path->fsa_ax25.sax25_ndigis;

	printf(" = %d", result);
	if (result < 0) {
		printf(" %s%s\n", strerrorname_np(errno), reported());
		return;
	}
	printf("%s family %d digipeaters %d\n ", reported(), path->fsa_ax25.sax25_family, count);
	hex(&path->fsa_ax25.sax25_call, sizeof path->fsa_ax25.sax25_call);
	for (int i = 0; i < count && i < AX25_MAX_DIGIS; i++) {
		printf(" |");
		hex(&path->fsa_digipeater[i], sizeof path->fsa_digipeater[i]);
	}
	putchar('\n');
}
