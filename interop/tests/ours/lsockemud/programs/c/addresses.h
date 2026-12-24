/* SPDX-License-Identifier: ISC */

static inline void encode(ax25_address *address, const char *call, int ssid)
{
	size_t length = strlen(call);

	for (size_t i = 0; i < 6; i++)
		address->ax25_call[i] = (i < length ? call[i] : ' ') << 1;
	address->ax25_call[6] = ssid << 1;
}

static inline struct full_sockaddr_ax25 path(const char *call, int ssid, const char *via,
    int via_ssid)
{
	struct full_sockaddr_ax25 address = {
		.fsa_ax25 = { .sax25_family = AF_AX25, .sax25_ndigis = 1 },
	};

	encode(&address.fsa_ax25.sax25_call, call, ssid);
	encode(&address.fsa_digipeater[0], via, via_ssid);
	return address;
}

static inline void path_of(const struct full_sockaddr_ax25 *address, socklen_t length)
{
	printf("  length: %u\n  ", (unsigned)length);
	callsign((const unsigned char *)address->fsa_ax25.sax25_call.ax25_call);
	for (int i = 0; i < address->fsa_ax25.sax25_ndigis && i < AX25_MAX_DIGIS; i++) {
		printf(" via ");
		callsign((const unsigned char *)address->fsa_digipeater[i].ax25_call);
	}
	printf("\n");
}
