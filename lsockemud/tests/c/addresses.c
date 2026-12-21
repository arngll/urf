/* SPDX-License-Identifier: ISC */

#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/socket.h>
#include <netax25/ax25.h>
#include <netrose/rose.h>
#include <netax25/axlib.h>

#include "programs.h"

static void digits(const char *label, const rose_address *address)
{
	printf("%s=", label);
	for (int i = 0; i < 5; i++)
		printf("%02x", (unsigned char)address->rose_addr[i]);
	putchar('\n');
}

static void full(const char *label, int length, const struct full_sockaddr_ax25 *address)
{
	printf("%s=%d\n", label, length);
	printf("%s call=", label);
	callsign(&address->fsa_ax25.sax25_call);
	printf("\n%s ndigis=%d\n", label, address->fsa_ax25.sax25_ndigis);
	for (int i = 0; i < address->fsa_ax25.sax25_ndigis && i < AX25_MAX_DIGIS; i++) {
		printf("%s digipeater %d=", label, i);
		callsign(&address->fsa_digipeater[i]);
		putchar('\n');
	}
}

int main(void)
{
	struct full_sockaddr_ax25 address;
	const char *arguments[] = { "KZ2Y-7", "VIA", "RELAY", NULL };
	ax25_address entry;
	ax25_address other;
	rose_address rose;
	rose_address far = { { 0x31, 0x00, 0x76, 0x54, 0x32 } };
	char upper[] = "kz2y-7";
	char lower[] = "KZ2Y-7";

	memset(&address, 0, sizeof address);
	full("ax25_aton", ax25_aton("KZ2Y-7 VIA RELAY WIDE2-1", &address), &address);
	memset(&address, 0, sizeof address);
	full("ax25_aton_arglist", ax25_aton_arglist(arguments, &address), &address);
	printf("ax25_aton_entry=%d\n", ax25_aton_entry("KZ2Y-15", entry.ax25_call));
	printf("ax25_aton_entry call=");
	callsign(&entry);
	putchar('\n');
	encode(&entry, "KZ2Y", 7);
	encode(&other, "KZ2Y", 8);
	printf("ax25_ntoa=%s\n", ax25_ntoa(&entry));
	printf("ax25_cmp=%d\n", ax25_cmp(&entry, &other));
	printf("ax25_validate=%d\n", ax25_validate(entry.ax25_call));
	printf("rose_aton=%d\n", rose_aton("3100123456", rose.rose_addr));
	digits("rose_aton address", &rose);
	printf("rose_ntoa=%s\n", rose_ntoa(&far));
	printf("rose_cmp=%d\n", rose_cmp(&rose, &far));
	printf("strupr=%s\n", strupr(upper));
	printf("strlwr=%s\n", strlwr(lower));
	return 0;
}
