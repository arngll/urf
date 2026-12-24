/* SPDX-License-Identifier: ISC */

static inline long checked(const char *call, long result)
{
	if (result < 0) {
		perror(call);
		exit(1);
	}
	return result;
}

static inline void encode(ax25_address *address, const char *call, int ssid)
{
	size_t length = strlen(call);

	for (size_t i = 0; i < 6; i++)
		address->ax25_call[i] = (i < length ? call[i] : ' ') << 1;
	address->ax25_call[6] = ssid << 1;
}

static inline void callsign(const ax25_address *address)
{
	const unsigned char *octet = (const unsigned char *)address->ax25_call;
	int ssid = (octet[6] >> 1) & 0x0f;

	for (int i = 0; i < 6 && octet[i] != (' ' << 1); i++)
		putchar(octet[i] >> 1);
	if (ssid != 0)
		printf("-%d", ssid);
}

static inline void address_of(const char *label, const struct full_sockaddr_ax25 *address,
    socklen_t length)
{
	printf("%s: ", label);
	callsign(&address->fsa_ax25.sax25_call);
	for (int i = 0; i < address->fsa_ax25.sax25_ndigis && i < AX25_MAX_DIGIS; i++) {
		printf(" via ");
		callsign(&address->fsa_digipeater[i]);
	}
	printf(" (%u octets)\n", (unsigned)length);
}
