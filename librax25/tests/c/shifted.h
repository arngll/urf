/* SPDX-License-Identifier: ISC */

#include <netax25/ax25.h>
#include <netrose/rose.h>

static inline ax25_address shifted(const char *call, unsigned char ssid)
{
	ax25_address address;
	size_t length = strlen(call);

	for (size_t i = 0; i < 6; i++)
		address.ax25_call[i] = (i < length ? call[i] : ' ') << 1;
	address.ax25_call[6] = ssid;
	return address;
}
